//! The network of the PC: the shared [`Stack`] on the e1000 adapter.

mod qemu_diagnostics;

use core::fmt::Write;

pub(crate) use mantos_core::net::{checksum, frame};
use mantos_core::net::stack::{Config, Link, NetworkConfig, Stack};
use mantos_core::Ethernet;

use crate::drivers::{e1000, timer};

// QEMU's DHCP server uses these addresses; the fixed values are only a fallback.
const MY_IP: u32 = 0x0a00_020f; // 10.0.2.15 fallback
const GATEWAY_IP: u32 = 0x0a00_0202; // 10.0.2.2
const DNS_IP: u32 = 0x0a00_0203; // 10.0.2.3
const NETMASK: u32 = 0xffff_ff00;

static mut STACK: Stack = Stack::new();
static mut INITIALIZED: bool = false;

/// Lets a program or the driver use the stack, then sends what it has queued.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let flags = crate::sched::interrupt_save();
    let stack = unsafe { &mut *core::ptr::addr_of_mut!(STACK) };
    stack.set_time(timer::ticks());
    let result = operation(stack);
    finish(stack);
    crate::sched::interrupt_restore(flags);
    result
}

/// The part of [`with_stack`] that is the same for all operations.
#[inline(never)]
fn finish(stack: &mut Stack) {
    report_address(stack);
    // What the adapter cannot take now follows at the next tick.
    while stack
        .frame_to_send()
        .is_some_and(|frame| e1000::adapter().transmit_frame(frame).is_ok())
    {
        stack.frame_sent();
    }
    if stack.take_event() {
        crate::sched::notify();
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

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        crate::drivers::serial::write_str(text);
        Ok(())
    }
}
/// Called by the driver for every frame.
pub fn receive_frame(frame: &[u8]) {
    let diagnostic_address = with_stack(|stack| stack.config().ip == MY_IP);
    if diagnostic_address && qemu_diagnostics::receive_frame(frame) {
        crate::sched::notify();
    } else {
        with_stack(|stack| stack.receive_frame(frame));
    }
}

fn default_settings(mac: [u8; 6]) -> NetworkConfig {
    let fallback = Config { mac, ip: MY_IP, netmask: NETMASK, gateway: GATEWAY_IP };
    NetworkConfig::automatic(mac, Some(fallback)).with_dns(DNS_IP)
}

/// Applies disk settings after ATA has been mounted. A missing file keeps the
/// defaults used by `init`; an invalid file reports one serial line.
pub fn configure_from_disk() {
    let Some(mut files) = crate::fs::file_system() else { return };
    if !files.file_exists("/MantOS/conf/network.yml") {
        return;
    }
    let mut bytes = [0; 4096];
    let Some(length) = files.read_file("/MantOS/conf/network.yml", &mut bytes) else {
        crate::drivers::serial::write_str("network.yml: line 0; using defaults\n");
        return;
    };
    let mac = e1000::mac_address();
    let parsed = match core::str::from_utf8(&bytes[..length]) {
        Ok(text) => NetworkConfig::parse_yaml(text, mac),
        Err(_) => Err(0),
    };
    let settings = match parsed {
        Ok(settings) => settings,
        Err(line) => {
            let _ = write!(Serial, "network.yml: line {line}; using defaults\n");
            default_settings(mac)
        }
    };
    with_stack(|stack| {
        stack.configure_network(settings);
        stack.set_link(Link::Up);
    });
}

pub fn init() -> bool {
    let flags = crate::sched::interrupt_save();
    let ready = e1000::init();
    unsafe { INITIALIZED = ready };
    if ready {
        with_stack(|stack| {
            let mac = e1000::mac_address();
            let settings = default_settings(mac);
            stack.configure_network(settings);
            stack.set_link(Link::Up);
        });
        qemu_diagnostics::init();
    }
    crate::sched::interrupt_restore(flags);
    ready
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

/// Called for every tick.
pub fn poll() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::poll();
        with_stack(|stack| {
            stack.poll();
            if stack.config().ip == MY_IP {
                qemu_diagnostics::poll();
            }
        });
    }
    crate::sched::interrupt_restore(flags);
}
