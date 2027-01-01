//! The network of the PC: the shared [`Stack`] on the selected adapter.

// A build for the development machine cannot read QEMU's fw_cfg.
mod adapter;
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
mod qemu_diagnostics;
pub use adapter::call as adapter_call;

use core::fmt::Write;

use mantos_core::net::stack::{Config, Link, NetworkConfig, Stack};
use mantos_core::{modules, settings, Ethernet};

use crate::drivers::{nic, timer, vga};
use crate::process::Pc;

// QEMU's DHCP server uses these addresses; the fixed values are only a fallback.
const MY_IP: u32 = 0x0a00_020f; // 10.0.2.15 fallback
const GATEWAY_IP: u32 = 0x0a00_0202; // 10.0.2.2
const DNS_IP: u32 = 0x0a00_0203; // 10.0.2.3
const NETMASK: u32 = 0xffff_ff00;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Selection {
    None,
    Wired,
    Module,
}

#[derive(Clone, Copy)]
struct ModuleAdapter {
    owner: u32,
    mac: [u8; 6],
    link: Link,
}

struct DeviceModule {
    name: [u8; 32],
    length: usize,
}

static mut STACK: Stack = Stack::new();
static mut INITIALIZED: bool = false;
static mut WIRED_READY: bool = false;
static mut WIRED_LINK: Link = Link::Missing;
static mut WIRED_SETTINGS: Option<NetworkConfig> = None;
static mut MODULE_SETTINGS: Option<NetworkConfig> = None;
static mut SYNCED_GENERATION: u64 = 0;
static mut MODULE: Option<ModuleAdapter> = None;
static mut SELECTED: Selection = Selection::None;
static mut DEVICE_MODULE: Option<DeviceModule> = None;
static mut DIAG_TRANSITIONS: u8 = 0;

// Called only under the network lock. Keep this trial's transition output bounded.
fn report_transition(line: core::fmt::Arguments<'_>) {
    unsafe {
        if DIAG_TRANSITIONS >= 32 {
            return;
        }
        DIAG_TRANSITIONS += 1;
    }
    let _ = Serial.write_fmt(line);
}

fn selected() -> Selection {
    // SAFETY: The network lock and disabled interrupts keep this state stable.
    unsafe { SELECTED }
}

fn module() -> Option<ModuleAdapter> {
    // SAFETY: See `selected`.
    unsafe { (*core::ptr::addr_of!(MODULE)).as_ref().copied() }
}

fn wired_ready() -> bool {
    // SAFETY: See `selected`.
    unsafe { WIRED_READY }
}

fn wired_link() -> Link {
    // SAFETY: See `selected`.
    unsafe { WIRED_LINK }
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

fn module_settings(mac: [u8; 6]) -> NetworkConfig {
    // SAFETY: The network lock keeps this setting stable.
    unsafe { MODULE_SETTINGS }
        .unwrap_or_else(|| NetworkConfig::automatic(mac, None).with_default_time())
}

fn link_for(selection: Selection) -> Link {
    match selection {
        Selection::None => Link::Missing,
        Selection::Wired => wired_link(),
        Selection::Module => module().map(|adapter| adapter.link).unwrap_or(Link::Down),
    }
}

fn empty_settings() -> NetworkConfig {
    NetworkConfig::fixed(Config {
        mac: [0; 6],
        ip: 0,
        netmask: 0,
        gateway: 0,
    })
}

fn settings_for(selection: Selection) -> Option<NetworkConfig> {
    match selection {
        Selection::None => Some(empty_settings()),
        Selection::Wired => {
            // SAFETY: See `selected`.
            unsafe { WIRED_SETTINGS }
        }
        Selection::Module => module().map(|adapter| module_settings(adapter.mac)),
    }
}

fn adapter_mac(selection: Selection) -> Option<[u8; 6]> {
    match selection {
        Selection::Wired if wired_ready() => Some(nic::mac_address()),
        Selection::Module => module().map(|adapter| adapter.mac),
        _ => None,
    }
}

fn choose_adapter(wired_ready: bool, wired_link: Link, module: Option<ModuleAdapter>) -> Selection {
    match module {
        Some(adapter) if adapter.link == Link::Up && wired_link != Link::Up => Selection::Module,
        Some(_) if wired_ready => Selection::Wired,
        Some(_) => Selection::Module,
        None if wired_ready => Selection::Wired,
        None => Selection::None,
    }
}

/// Chooses the module only while the wired link is not up.
fn select_adapter() {
    let next = choose_adapter(wired_ready(), wired_link(), module());
    let previous = selected();
    let changed = next != previous;
    if changed {
        // A different adapter needs its own complete configuration.
        with_stack(|stack| stack.cancel_network_apply());
        // SAFETY: The network lock and disabled interrupts keep this state stable.
        unsafe { SELECTED = next };
    }
    with_stack(|stack| {
        if changed {
            if let Some(settings) = settings_for(next) {
                stack.replace_adapter(settings);
            } else {
                stack.replace_adapter(empty_settings());
            }
        }
        stack.set_link(link_for(next));
    });
    if changed {
        report_transition(format_args!("netdiag: adapter {previous:?} -> {next:?}\n"));
        crate::sched::notify(mantos_core::sched::EVENT_OTHER);
    }
}

fn sync_settings(stack: &Stack, selection: Selection, mac: Option<[u8; 6]>) {
    let generation = stack.settings_generation();
    // SAFETY: The network lock keeps the configuration stores stable.
    unsafe {
        if generation == SYNCED_GENERATION
            || mac != Some(stack.current_settings().config.mac)
        {
            return;
        }
        match selection {
            Selection::Wired => WIRED_SETTINGS = Some(stack.current_settings()),
            Selection::Module => MODULE_SETTINGS = Some(stack.current_settings()),
            Selection::None => return,
        }
        SYNCED_GENERATION = generation;
    }
}

/// Lets a program or the driver use the stack, then sends what it has queued.
pub fn with_stack<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
    let flags = crate::sched::interrupt_save();
    let selection = selected();
    let mac = adapter_mac(selection);
    let stack = unsafe { &mut *core::ptr::addr_of_mut!(STACK) };
    stack.prepare(crate::random::random_word, timer::ticks, timer::clock_us);
    let result = operation(stack);
    finish(stack);
    sync_settings(stack, selection, mac);
    crate::sched::interrupt_restore(flags);
    result
}

/// The part of [`with_stack`] that is the same for all operations.
#[inline(never)]
fn finish(stack: &mut Stack) {
    report_address(stack);
    match selected() {
        Selection::Wired => {
            // What the adapter cannot take now follows at the next tick.
            while stack
                .frame_to_send()
                .is_some_and(|frame| nic::adapter().transmit_frame(frame).is_ok())
            {
                stack.frame_sent();
            }
        }
        Selection::Module => {
            // The module takes these frames through SYS_NET_ADAPTER.
            if stack.frame_to_send().is_some() {
                crate::sched::notify(mantos_core::sched::EVENT_NETWORK);
                crate::sched::notify(mantos_core::sched::EVENT_OTHER);
            }
        }
        Selection::None => {}
    }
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
    let link = if up { Link::Up } else { Link::Down };
    if wired_link() == link {
        return;
    }
    // SAFETY: The network lock and disabled interrupts keep this state stable.
    unsafe { WIRED_LINK = link };
    let _ = write!(Screen, "net: link {}\n", if up { "up" } else { "down" });
    report_transition(format_args!("netdiag: wired {}\n", if up { "up" } else { "down" }));
    select_adapter();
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
    unsafe {
        INITIALIZED = true;
        WIRED_READY = ready;
        WIRED_LINK = if ready { Link::Up } else { Link::Missing };
        WIRED_SETTINGS = None;
        MODULE_SETTINGS = None;
        MODULE = None;
        SELECTED = if ready {
            Selection::Wired
        } else {
            Selection::None
        };
    }
    let date = crate::drivers::cmos::read();
    let settings = ready.then(|| wired_automatic_settings(nic::mac_address()));
    // SAFETY: See above.
    unsafe { WIRED_SETTINGS = settings };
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
    let found = settings::load::<Pc, _>(settings::DEVICES, &mut Serial, |text| {
        settings::device_entry(text).map(|entry| {
            let mut name = [0; 32];
            name[..entry.module.len()].copy_from_slice(entry.module.as_bytes());
            DeviceModule {
                name,
                length: entry.module.len(),
            }
        })
    });
    DEVICE_MODULE = found;
    if !wired_ready() {
        return;
    }
    let mac = nic::mac_address();
    let read = |text| NetworkConfig::parse(text, mac).map(NetworkConfig::with_default_time);
    if let Some(config) = settings::load::<Pc, _>(settings::NETWORK, &mut Serial, read) {
        WIRED_SETTINGS = Some(config);
        if selected() == Selection::Wired {
            with_stack(|stack| {
                stack.replace_adapter(config);
                stack.set_link(wired_link());
            });
        }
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

fn device_module() -> Option<&'static str> {
    // SAFETY: The entry is written once, before programs run.
    let entry = unsafe { (*core::ptr::addr_of!(DEVICE_MODULE)).as_ref()? };
    core::str::from_utf8(&entry.name[..entry.length]).ok()
}

/// Whether this PID is the current or replacement process of the authorized module.
pub fn authorized(pid: u32) -> bool {
    device_module().is_some_and(|name| modules::runs::<Pc>(name, pid))
}

pub fn module_owner() -> Option<u32> {
    module().map(|adapter| adapter.owner)
}

pub fn module_active() -> bool {
    selected() == Selection::Module && module().is_some_and(|adapter| adapter.link == Link::Up)
}

pub fn attach_module(pid: u32, mac: [u8; 6]) -> Result<(), i64> {
    if module().is_some() {
        return Err(mantos_core::net_adapter_abi::NET_ADAPTER_BUSY);
    }
    // SAFETY: The network lock and disabled interrupts keep this state stable.
    unsafe {
        MODULE_SETTINGS = Some(NetworkConfig::automatic(mac, None).with_default_time());
        MODULE = Some(ModuleAdapter {
            owner: pid,
            mac,
            link: Link::Down,
        })
    };
    select_adapter();
    Ok(())
}

pub fn set_module_link(pid: u32, up: bool) -> Result<(), i64> {
    let Some(adapter) = module() else {
        return Err(mantos_core::net_adapter_abi::NET_ADAPTER_NOT_YOURS);
    };
    if adapter.owner != pid {
        return Err(mantos_core::net_adapter_abi::NET_ADAPTER_NOT_YOURS);
    }
    // SAFETY: See `attach_module`.
    unsafe {
        if let Some(adapter) = (*core::ptr::addr_of_mut!(MODULE)).as_mut() {
            adapter.link = if up { Link::Up } else { Link::Down };
        }
    }
    select_adapter();
    Ok(())
}

pub fn detach_module(pid: u32) -> Result<(), i64> {
    let Some(adapter) = module() else {
        return Err(mantos_core::net_adapter_abi::NET_ADAPTER_NOT_YOURS);
    };
    if adapter.owner != pid {
        return Err(mantos_core::net_adapter_abi::NET_ADAPTER_NOT_YOURS);
    }
    // SAFETY: See `attach_module`.
    unsafe {
        MODULE = None;
        MODULE_SETTINGS = None;
    };
    select_adapter();
    Ok(())
}

/// Detaches only the process which ended, never its replacement.
pub fn process_ended(pid: u32) {
    if module().is_some_and(|adapter| adapter.owner == pid) {
        let _ = detach_module(pid);
    }
}

#[cfg(test)]
mod adapter_tests {
    use super::*;

    fn module(link: Link) -> Option<ModuleAdapter> {
        Some(ModuleAdapter {
            owner: 7,
            mac: [2, 0, 0, 0, 0, 1],
            link,
        })
    }

    #[test]
    fn wired_link_has_priority_and_module_covers_a_missing_wired_adapter() {
        assert_eq!(choose_adapter(false, Link::Missing, None), Selection::None);
        assert_eq!(
            choose_adapter(false, Link::Missing, module(Link::Down)),
            Selection::Module
        );
        assert_eq!(
            choose_adapter(false, Link::Missing, module(Link::Up)),
            Selection::Module
        );
        assert_eq!(
            choose_adapter(true, Link::Down, module(Link::Down)),
            Selection::Wired
        );
        assert_eq!(
            choose_adapter(true, Link::Down, module(Link::Up)),
            Selection::Module
        );
        assert_eq!(
            choose_adapter(true, Link::Up, module(Link::Up)),
            Selection::Wired
        );
        assert_eq!(choose_adapter(true, Link::Up, None), Selection::Wired);
    }

    #[test]
    fn module_settings_use_dhcp_without_wired_fallback_or_dns() {
        let mac = [2, 0, 0, 0, 0, 9];
        let settings = module_settings(mac);
        assert!(settings.automatic);
        assert_eq!(settings.config.mac, mac);
        assert!(settings.fallback.is_none());
        assert_eq!(settings.dns, 0);
        assert!(settings.address6.is_none());
        assert!(settings.time.is_some());

        let wired = wired_automatic_settings(mac);
        assert_eq!(wired.fallback.map(|config| config.ip), Some(MY_IP));
        assert_eq!(wired.dns, DNS_IP);
    }
}
