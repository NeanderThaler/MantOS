//! The network of the PC: the shared [`Stack`] on the selected adapter.

// A build for the development machine cannot read QEMU's fw_cfg.
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
mod qemu_diagnostics;

use core::fmt::Write;

use mantos_core::net::stack::{Config, Link, NetworkConfig, Stack};
use mantos_core::net_adapter::{self, AdapterTarget, Adapters, Selection};
use mantos_core::{settings, Ethernet};

use crate::drivers::{nic, timer, vga};
use crate::process::Pc;

// QEMU's DHCP server uses these addresses; the fixed values are only a fallback.
const MY_IP: u32 = 0x0a00_020f; // 10.0.2.15 fallback
const GATEWAY_IP: u32 = 0x0a00_0202; // 10.0.2.2
const DNS_IP: u32 = 0x0a00_0203; // 10.0.2.3
const NETMASK: u32 = 0xffff_ff00;

static mut STACK: Stack = Stack::new();
static mut INITIALIZED: bool = false;
static mut ADAPTERS: Adapters = Adapters::new();

impl AdapterTarget for Pc {
    fn adapters() -> *mut Adapters {
        core::ptr::addr_of_mut!(ADAPTERS)
    }
}

fn wired_ready() -> bool {
    net_adapter::wired_ready::<Pc>()
}

fn selected() -> Selection {
    net_adapter::selected::<Pc>()
}

fn wired_automatic_settings(mac: [u8; 6]) -> NetworkConfig {
    let fallback = Config {
        mac,
        ip: MY_IP,
        netmask: NETMASK,
        gateway: GATEWAY_IP,
    };
    NetworkConfig::automatic(mac, Some(fallback))
        .with_dns(DNS_IP)
        .with_default_time()
}

/// Lets a program or the driver use the stack, then sends what it has queued.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let flags = crate::sched::interrupt_save();
    let used = net_adapter::used::<Pc>();
    let stack = unsafe { &mut *core::ptr::addr_of_mut!(STACK) };
    stack.prepare(crate::random::random_word, timer::ticks, timer::clock_us);
    let result = operation(stack);
    finish(stack);
    net_adapter::sync_settings::<Pc>(stack, used);
    crate::sched::interrupt_restore(flags);
    result
}

/// The part of [`with_stack`] that is the same for all operations.
#[inline(never)]
fn finish(stack: &mut Stack) {
    report_address(stack);
    net_adapter::send_queued::<Pc>(stack, |frame| {
        nic::adapter().transmit_frame(frame).is_ok()
    });
    stack.notify_event(|| crate::sched::notify(mantos_core::sched::EVENT_NETWORK));
}

/// Writes a new address and where it comes from to the serial port.
fn report_address(stack: &Stack) {
    static mut REPORTED: (u32, bool) = (0, false);
    let current = (stack.config().ip, stack.has_dhcp_lease());
    if current.0 == 0 || current == unsafe { REPORTED } {
        return;
    }
    unsafe { REPORTED = current };
    let source = if current.1 {
        "lease acquired"
    } else {
        "fallback address"
    };
    let [a, b, c, d] = current.0.to_be_bytes();
    let _ = write!(Serial, "DHCP: {source}\nDHCP: address {a}.{b}.{c}.{d}\n");
    // A real PC often has no serial cable: show the address on the screen, too.
    let _ = write!(Screen, "net: address {a}.{b}.{c}.{d}\n");
}

struct Screen;

impl Write for Screen {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        vga::write_str(text);
        Ok(())
    }
}

/// Follows the cable of an adapter that reports it.
fn watch_link() {
    if !wired_ready() {
        return;
    }
    let up = nic::link_up().unwrap_or(true);
    net_adapter::set_wired_link::<Pc>(up, || {
        let _ = write!(Screen, "net: link {}\n", if up { "up" } else { "down" });
    });
}

pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        crate::drivers::serial::write_str(text);
        Ok(())
    }
}

/// Called by the wired driver for every frame.
pub fn receive_frame(frame: &[u8]) {
    if selected() != Selection::Wired {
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
    let ready = nic::init();
    // SAFETY: Initialization runs before programs and with interrupts disabled.
    unsafe { INITIALIZED = true };
    let date = crate::drivers::cmos::read();
    let settings = ready.then(|| wired_automatic_settings(nic::mac_address()));
    net_adapter::start::<Pc>(settings.map(|settings| (settings.config.mac, settings)));
    with_stack(|stack| {
        if let Some(seconds) = date {
            stack.set_date(seconds, timer::clock_us());
        }
        if let Some(settings) = settings {
            stack.configure_network(settings);
            stack.set_link(Link::Up);
        } else {
            stack.set_link(Link::Missing);
        }
    });
    if ready {
        let [a, b, c, d, e, f] = nic::mac_address();
        let _ = write!(
            Screen,
            "net: adapter {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}\n"
        );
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
    net_adapter::load_device_module::<Pc>(&mut Serial);
    if !wired_ready() {
        return;
    }
    let mac = nic::mac_address();
    let read = |text| NetworkConfig::parse(text, mac).map(NetworkConfig::with_default_time);
    if let Some(config) = settings::load::<Pc, _>(settings::NETWORK, &mut Serial, read) {
        net_adapter::set_wired_settings::<Pc>(config);
    }
}

pub fn initialized() -> bool {
    // SAFETY: See `selected`.
    unsafe { INITIALIZED }
}

pub fn on_irq() {
    let flags = crate::sched::interrupt_save();
    if initialized() && wired_ready() {
        crate::drivers::e1000::on_irq();
    }
    crate::sched::interrupt_restore(flags);
}

/// Called for every tick.
pub fn poll() {
    let flags = crate::sched::interrupt_save();
    if initialized() {
        watch_link();
        if wired_ready() {
            nic::poll();
        }
        with_stack(|stack| {
            stack.poll();
            if selected() == Selection::Wired && stack.config().ip == MY_IP {
                qemu_diagnostics::poll();
            }
        });
    }
    crate::sched::interrupt_restore(flags);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wired_adapter_falls_back_to_the_addresses_of_qemu() {
        let wired = wired_automatic_settings([2, 0, 0, 0, 0, 9]);
        assert_eq!(wired.fallback.map(|config| config.ip), Some(MY_IP));
        assert_eq!(wired.dns, DNS_IP);
    }
}
