//! The network of the PC: the shared [`Stack`] on the e1000 adapter.

mod qemu_diagnostics;

use core::fmt::Write;

pub(crate) use mantos_core::net::{checksum, frame};
use mantos_core::net::stack::{Config, Link, NetworkConfig, Stack};
use mantos_core::{settings, Ethernet};

use crate::drivers::{e1000, timer};
use crate::process::Pc;

// QEMU's DHCP server uses these addresses; the fixed values are only a fallback.
const MY_IP: u32 = 0x0a00_020f; // 10.0.2.15 fallback
const GATEWAY_IP: u32 = 0x0a00_0202; // 10.0.2.2
const DNS_IP: u32 = 0x0a00_0203; // 10.0.2.3
const NETMASK: u32 = 0xffff_ff00;

static mut STACK: Stack = Stack::new();
static mut OUTGOING: [u8; mantos_core::net::stack::MAX_FRAME] =
    [0; mantos_core::net::stack::MAX_FRAME];
static mut INITIALIZED: bool = false;

/// Lets a program or the driver use the stack, then sends what it has queued.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let flags = crate::sched::interrupt_save();
    let stack = unsafe { &mut *core::ptr::addr_of_mut!(STACK) };
    if mantos_core::net::module_kernel::take_lost() {
        stack.module_lost();
        mantos_core::net::module_kernel::restore_listeners_into(stack);
    }
    stack.set_random_source(crate::random::random_word);
    stack.set_time(timer::ticks());
    stack.set_clock_us(timer::clock_us());
    let result = operation(stack);
    finish(stack);
    crate::sched::interrupt_restore(flags);
    result
}

fn send_resets() {
    let outgoing = unsafe { &mut *core::ptr::addr_of_mut!(OUTGOING) };
    while let Some(length) = mantos_core::net::module_kernel::peek_reset(outgoing) {
        if e1000::adapter().transmit_frame(&outgoing[..length]).is_err() {
            break;
        }
        mantos_core::net::module_kernel::reset_sent();
    }
}

/// The part of [`with_stack`] that is the same for all operations.
#[inline(never)]
fn finish(stack: &mut Stack) {
    send_resets();
    if mantos_core::net::module_kernel::active() {
        return;
    }
    report_address(stack);
    // What the adapter cannot take now follows at the next tick.
    while stack
        .frame_to_send()
        .is_some_and(|frame| e1000::adapter().transmit_frame(frame).is_ok())
    {
        stack.frame_sent();
    }
    if stack.take_event() {
        crate::sched::notify(mantos_core::sched::EVENT_NETWORK);
    }
}

/// Writes a new address and where it comes from to the serial port.
fn report_address(stack: &Stack) {
    static mut REPORTED: (u32, bool) = (0, false);
    let current = (stack.config().ip, stack.has_dhcp_lease());
    if current.0 == 0 || current == unsafe { REPORTED } {
        return;
    }
    unsafe { REPORTED = current };
    let source = if current.1 { "lease acquired" } else { "fallback address" };
    let [a, b, c, d] = current.0.to_be_bytes();
    let _ = write!(Serial, "DHCP: {source}\nDHCP: address {a}.{b}.{c}.{d}\n");
}

pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        crate::drivers::serial::write_str(text);
        Ok(())
    }
}
/// Called by the driver for every frame.
pub fn receive_frame(frame: &[u8]) {
    if mantos_core::net::module_kernel::active() {
        let _ = mantos_core::net::module_kernel::receive::<Pc>(frame);
        return;
    }
    let diagnostic_address = with_stack(|stack| stack.config().ip == MY_IP);
    if diagnostic_address && qemu_diagnostics::receive_frame(frame) {
        crate::sched::notify(mantos_core::sched::EVENT_NETWORK);
    } else {
        with_stack(|stack| stack.receive_frame(frame));
    }
}

pub fn init() -> bool {
    let flags = crate::sched::interrupt_save();
    let ready = e1000::init();
    unsafe { INITIALIZED = ready };
    let date = crate::drivers::cmos::read();
    with_stack(|stack| {
        if let Some(seconds) = date {
            stack.set_date(seconds, timer::clock_us());
        }
        if ready {
            let mac = e1000::mac_address();
            let fallback = Config { mac, ip: MY_IP, netmask: NETMASK, gateway: GATEWAY_IP };
            let settings = NetworkConfig::automatic(mac, Some(fallback))
                .with_dns(DNS_IP)
                .with_default_time();
            stack.configure_network(settings);
            stack.set_link(Link::Up);
        }
    });
    if ready {
        qemu_diagnostics::init();
    }
    crate::sched::interrupt_restore(flags);
    ready
}

/// Uses the settings on the disk instead of the ones above, if there are any.
///
/// # Safety
/// Call once, before programs run.
pub unsafe fn configure_from_disk() {
    if !initialized() {
        return;
    }
    let mac = e1000::mac_address();
    let read = |text| NetworkConfig::parse(text, mac).map(NetworkConfig::with_default_time);
    if let Some(config) = settings::load::<Pc, _>(settings::NETWORK, &mut Serial, read) {
        with_stack(|stack| {
            stack.configure_network(config);
            stack.set_link(Link::Up);
        });
    }
}

pub fn initialized() -> bool {
    unsafe { INITIALIZED }
}

pub fn on_irq() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::on_irq();
    }
    crate::sched::interrupt_restore(flags);
}

/// Hands waiting frames to the network module, and sends those that it has queued.
pub fn exchange_frames() {
    let flags = crate::sched::interrupt_save();
    send_resets();
    mantos_core::net::module_kernel::pump::<Pc>();
    if mantos_core::net::module_kernel::take_event() {
        crate::sched::notify(mantos_core::sched::EVENT_NETWORK);
    }
    let outgoing = unsafe { &mut *core::ptr::addr_of_mut!(OUTGOING) };
    while let Some(length) = mantos_core::net::module_kernel::peek_frame(outgoing) {
        if e1000::adapter().transmit_frame(&outgoing[..length]).is_err() {
            break;
        }
        mantos_core::net::module_kernel::frame_sent::<Pc>();
    }
    crate::sched::interrupt_restore(flags);
}

/// Called for every tick.
pub fn poll() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::poll();
        if mantos_core::net::module_kernel::active() {
            exchange_frames();
        } else {
            with_stack(|stack| {
                stack.poll();
                if stack.config().ip == MY_IP {
                    qemu_diagnostics::poll();
                }
            });
        }
    }
    crate::sched::interrupt_restore(flags);
}
