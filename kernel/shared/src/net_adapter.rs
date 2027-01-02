//! Which network adapter the stack uses, and the calls of a module that drives one:
//! the kernel side of [`crate::net_adapter_abi`].
//!
//! The kernel keeps one [`Adapters`] and drives its own wired adapter. Everything
//! here runs under the network lock with interrupts disabled.

use core::fmt::Write;
use core::marker::PhantomData;

use crate::net::stack::{Config, Link, NetworkConfig, Stack};
use crate::net_adapter_abi::*;
use crate::runtime::Target;
use crate::sched::EVENT_OTHER;
use crate::{modules, settings};

/// A kernel that lets a module drive a network adapter.
pub trait AdapterTarget: Target {
    /// Used under the network lock only, and not kept across [`Target::network`].
    fn adapters() -> *mut Adapters;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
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

#[derive(Clone, Copy)]
struct DeviceModule {
    name: [u8; 32],
    length: usize,
}

pub struct Adapters {
    /// The MAC address of the kernel's own adapter, if it has one.
    wired_mac: Option<[u8; 6]>,
    wired_link: Link,
    wired_settings: Option<NetworkConfig>,
    module: Option<ModuleAdapter>,
    module_settings: Option<NetworkConfig>,
    /// The module was told about the frames which wait for it.
    announced: bool,
    selected: Selection,
    synced_generation: u64,
    device_module: Option<DeviceModule>,
    transitions: u8,
}

impl Adapters {
    pub const fn new() -> Self {
        Self {
            wired_mac: None,
            wired_link: Link::Missing,
            wired_settings: None,
            module: None,
            module_settings: None,
            announced: false,
            selected: Selection::None,
            synced_generation: 0,
            device_module: None,
            transitions: 0,
        }
    }

    fn link_for(&self, selection: Selection) -> Link {
        match selection {
            Selection::None => Link::Missing,
            Selection::Wired => self.wired_link,
            Selection::Module => self.module.map_or(Link::Down, |adapter| adapter.link),
        }
    }

    fn settings_for(&self, selection: Selection) -> Option<NetworkConfig> {
        match selection {
            Selection::None => Some(empty_settings()),
            Selection::Wired => self.wired_settings,
            Selection::Module => self.module.map(|adapter| {
                self.module_settings
                    .unwrap_or_else(|| module_defaults(adapter.mac))
            }),
        }
    }

    fn mac_for(&self, selection: Selection) -> Option<[u8; 6]> {
        match selection {
            Selection::None => None,
            Selection::Wired => self.wired_mac,
            Selection::Module => self.module.map(|adapter| adapter.mac),
        }
    }
}

/// The adapter that an operation on the stack started with.
#[derive(Clone, Copy)]
pub struct Used {
    selection: Selection,
    mac: Option<[u8; 6]>,
}

fn state<T: AdapterTarget, R>(operation: impl FnOnce(&mut Adapters) -> R) -> R {
    // SAFETY: The network lock and disabled interrupts keep this state private,
    // and no operation keeps the reference.
    operation(unsafe { &mut *T::adapters() })
}

fn empty_settings() -> NetworkConfig {
    NetworkConfig::fixed(Config {
        mac: [0; 6],
        ip: 0,
        netmask: 0,
        gateway: 0,
    })
}

fn module_defaults(mac: [u8; 6]) -> NetworkConfig {
    NetworkConfig::automatic(mac, None).with_default_time()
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

struct Log<T>(PhantomData<T>);

impl<T: Target> Write for Log<T> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        T::log(text);
        Ok(())
    }
}

// Keep this trial's transition output bounded.
fn report_transition<T: AdapterTarget>(line: core::fmt::Arguments<'_>) {
    let report = state::<T, _>(|state| {
        let report = state.transitions < 32;
        if report {
            state.transitions += 1;
        }
        report
    });
    if report {
        let _ = Log::<T>(PhantomData).write_fmt(line);
    }
}

/// Starts with no module. `wired` is the kernel's own adapter and its settings,
/// if it has one and it works.
pub fn start<T: AdapterTarget>(wired: Option<([u8; 6], NetworkConfig)>) {
    state::<T, _>(|state| {
        state.wired_mac = wired.map(|(mac, _)| mac);
        state.wired_link = if wired.is_some() {
            Link::Up
        } else {
            Link::Missing
        };
        state.wired_settings = wired.map(|(_, settings)| settings);
        state.module = None;
        state.module_settings = None;
        state.selected = if wired.is_some() {
            Selection::Wired
        } else {
            Selection::None
        };
    });
}

pub fn wired_ready<T: AdapterTarget>() -> bool {
    state::<T, _>(|state| state.wired_mac.is_some())
}

pub fn selected<T: AdapterTarget>() -> Selection {
    state::<T, _>(|state| state.selected)
}

/// Call before an operation on the stack, and give the result to [`sync_settings`].
pub fn used<T: AdapterTarget>() -> Used {
    state::<T, _>(|state| Used {
        selection: state.selected,
        mac: state.mac_for(state.selected),
    })
}

/// Keeps the settings that a program changed for the adapter they belong to.
pub fn sync_settings<T: AdapterTarget>(stack: &Stack, used: Used) {
    let generation = stack.settings_generation();
    state::<T, _>(|state| {
        if generation == state.synced_generation
            || used.mac != Some(stack.current_settings().config.mac)
        {
            return;
        }
        match used.selection {
            Selection::Wired => state.wired_settings = Some(stack.current_settings()),
            Selection::Module => state.module_settings = Some(stack.current_settings()),
            Selection::None => return,
        }
        state.synced_generation = generation;
    });
}

/// Passes queued frames to the adapter in use. `transmit` is the wired adapter;
/// it returns `false` if it cannot take a frame now.
pub fn send_queued<T: AdapterTarget>(stack: &mut Stack, mut transmit: impl FnMut(&[u8]) -> bool) {
    let selection = selected::<T>();
    if selection != Selection::Module {
        state::<T, _>(|state| state.announced = false);
    }
    match selection {
        Selection::Wired => {
            // What the adapter cannot take now follows at the next tick.
            while stack.frame_to_send().is_some_and(&mut transmit) {
                stack.frame_sent();
            }
        }
        Selection::Module => {
            // The module takes these frames through SYS_NET_ADAPTER. It is told
            // once: telling it on every call would wake all waiting threads
            // again and again for as long as it does not take them.
            let queued = stack.frame_to_send().is_some();
            if queued && !state::<T, _>(|state| state.announced) {
                T::notify(EVENT_OTHER);
            }
            state::<T, _>(|state| state.announced = queued);
        }
        Selection::None => {}
    }
}

/// Chooses the module only while the wired link is not up.
fn select_adapter<T: AdapterTarget>() {
    let (previous, next) = state::<T, _>(|state| {
        let next = choose_adapter(state.wired_mac.is_some(), state.wired_link, state.module);
        (state.selected, next)
    });
    let changed = next != previous;
    if changed {
        // A different adapter needs its own complete configuration.
        T::network(|stack| stack.cancel_network_apply());
        state::<T, _>(|state| state.selected = next);
    }
    T::network(|stack| {
        if changed {
            let settings = state::<T, _>(|state| state.settings_for(next));
            stack.replace_adapter(settings.unwrap_or_else(empty_settings));
        }
        stack.set_link(state::<T, _>(|state| state.link_for(next)));
    });
    if changed {
        report_transition::<T>(format_args!("netdiag: adapter {previous:?} -> {next:?}\n"));
        T::notify(EVENT_OTHER);
    }
}

/// Follows the cable of the wired adapter. `changed` runs if the link is new.
pub fn set_wired_link<T: AdapterTarget>(up: bool, changed: impl FnOnce()) {
    let link = if up { Link::Up } else { Link::Down };
    if state::<T, _>(|state| core::mem::replace(&mut state.wired_link, link)) == link {
        return;
    }
    changed();
    let name = if up { "up" } else { "down" };
    report_transition::<T>(format_args!("netdiag: wired {name}\n"));
    select_adapter::<T>();
}

/// Replaces the settings of the wired adapter, and applies them if it is in use.
pub fn set_wired_settings<T: AdapterTarget>(settings: NetworkConfig) {
    let (selected, link) = state::<T, _>(|state| {
        state.wired_settings = Some(settings);
        (state.selected, state.wired_link)
    });
    if selected == Selection::Wired {
        T::network(|stack| {
            stack.replace_adapter(settings);
            stack.set_link(link);
        });
    }
}

/// Reads which module may drive an adapter.
///
/// # Safety
/// Call once, before programs run.
pub unsafe fn load_device_module<T: AdapterTarget>(log: &mut dyn Write) {
    let found = settings::load::<T, _>(settings::DEVICES, log, |text| {
        settings::device_entry(text).map(|entry| {
            let mut name = [0; 32];
            name[..entry.module.len()].copy_from_slice(entry.module.as_bytes());
            DeviceModule {
                name,
                length: entry.module.len(),
            }
        })
    });
    state::<T, _>(|state| state.device_module = found);
}

/// Whether this PID is the current or replacement process of the authorized module.
fn authorized<T: AdapterTarget>(pid: u32) -> bool {
    let Some(device) = state::<T, _>(|state| state.device_module) else {
        return false;
    };
    core::str::from_utf8(&device.name[..device.length])
        .is_ok_and(|name| modules::runs::<T>(name, pid))
}

fn owns<T: AdapterTarget>(pid: u32) -> bool {
    state::<T, _>(|state| state.module.is_some_and(|adapter| adapter.owner == pid))
}

fn attach<T: AdapterTarget>(pid: u32, mac: [u8; 6]) -> Result<(), i64> {
    state::<T, _>(|state| {
        if state.module.is_some() {
            return Err(NET_ADAPTER_BUSY);
        }
        state.module_settings = Some(module_defaults(mac));
        state.module = Some(ModuleAdapter {
            owner: pid,
            mac,
            link: Link::Down,
        });
        Ok(())
    })?;
    select_adapter::<T>();
    Ok(())
}

fn set_module_link<T: AdapterTarget>(pid: u32, up: bool) -> Result<(), i64> {
    state::<T, _>(|state| match state.module.as_mut() {
        Some(adapter) if adapter.owner == pid => {
            adapter.link = if up { Link::Up } else { Link::Down };
            // Frames may have waited while the link was down.
            state.announced = false;
            Ok(())
        }
        _ => Err(NET_ADAPTER_NOT_YOURS),
    })?;
    select_adapter::<T>();
    Ok(())
}

fn detach<T: AdapterTarget>(pid: u32) -> Result<(), i64> {
    if !owns::<T>(pid) {
        return Err(NET_ADAPTER_NOT_YOURS);
    }
    state::<T, _>(|state| {
        state.module = None;
        state.module_settings = None;
    });
    select_adapter::<T>();
    Ok(())
}

/// Detaches only the process which ended, never its replacement.
pub fn process_ended<T: AdapterTarget>(pid: u32) {
    let _ = detach::<T>(pid);
}

/// Whether the stack uses the module's adapter and its link is up.
fn module_active<T: AdapterTarget>() -> bool {
    state::<T, _>(|state| {
        state.selected == Selection::Module
            && state.module.is_some_and(|adapter| adapter.link == Link::Up)
    })
}

static mut BATCH: [u8; NET_ADAPTER_MAX_BATCH] = [0; NET_ADAPTER_MAX_BATCH];

fn deliver<T: AdapterTarget>(request: &NetAdapterRequest) -> Result<i64, i64> {
    if !module_active::<T>() {
        return Err(NET_ADAPTER_NO_ADAPTER);
    }
    let length = usize::try_from(request.length).map_err(|_| NET_ADAPTER_INVALID)?;
    if length == 0 || length > NET_ADAPTER_MAX_BATCH {
        return Err(NET_ADAPTER_INVALID);
    }
    // SAFETY: The network lock and disabled interrupts keep this buffer private.
    let bytes = unsafe { &mut *core::ptr::addr_of_mut!(BATCH) };
    if !T::copy_from_user(request.buffer, &mut bytes[..length]) {
        return Err(NET_ADAPTER_INVALID);
    }
    let count = batch_frames(&bytes[..length]).ok_or(NET_ADAPTER_INVALID)?;
    let mut offset = 0;
    for _ in 0..count {
        let frame_length = usize::from(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
        let start = offset + NET_ADAPTER_LENGTH_BYTES;
        let end = start + frame_length;
        T::network(|stack| stack.receive_frame(&bytes[start..end]));
        offset = end;
    }
    Ok(count as i64)
}

/// Moves queued frames into the caller's buffer. A frame stays queued until it
/// is copied completely.
fn take_frames<T: AdapterTarget>(stack: &mut Stack, buffer: u64, capacity: usize) -> Result<i64, i64> {
    let mut count = 0;
    let mut offset = 0usize;
    while count < NET_ADAPTER_MAX_FRAMES {
        let Some(frame) = stack.frame_to_send() else {
            break;
        };
        let mut encoded = [0; NET_ADAPTER_LENGTH_BYTES + NET_ADAPTER_MAX_FRAME];
        let copied = encode_frame(&mut encoded, frame).filter(|&used| {
            used <= capacity - offset
                && buffer
                    .checked_add(offset as u64)
                    .is_some_and(|destination| T::copy_to_user(destination, &encoded[..used]))
        });
        let Some(used) = copied else {
            if count == 0 {
                return Err(NET_ADAPTER_INVALID);
            }
            break;
        };
        stack.frame_sent();
        offset += used;
        count += 1;
    }
    // The module made room. Tell it again about the frames which are left.
    if count != 0 {
        state::<T, _>(|state| state.announced = false);
    }
    Ok(count as i64)
}

fn take<T: AdapterTarget>(request: &NetAdapterRequest) -> Result<i64, i64> {
    if !module_active::<T>() {
        return Err(NET_ADAPTER_NO_ADAPTER);
    }
    let capacity = usize::try_from(request.length).map_err(|_| NET_ADAPTER_INVALID)?;
    if capacity == 0
        || capacity > NET_ADAPTER_MAX_BATCH
        || !T::writable(request.buffer, capacity)
    {
        return Err(NET_ADAPTER_INVALID);
    }
    T::network(|stack| take_frames::<T>(stack, request.buffer, capacity))
}

fn answer<T: AdapterTarget>(address: u64) -> Result<i64, i64> {
    let mut record = [0u8; size_of::<NetAdapterRequest>()];
    if !T::copy_from_user(address, &mut record) {
        return Err(NET_ADAPTER_INVALID);
    }
    // SAFETY: Every field of the record takes any bits.
    let request = unsafe { record.as_ptr().cast::<NetAdapterRequest>().read_unaligned() };
    if !valid_request(&request) {
        return Err(NET_ADAPTER_INVALID);
    }
    let pid = T::current_id();
    match request.operation {
        NET_ADAPTER_ATTACH => {
            if !authorized::<T>(pid) {
                return Err(NET_ADAPTER_NOT_YOURS);
            }
            attach::<T>(pid, request.mac).map(|_| 0)
        }
        NET_ADAPTER_LINK => set_module_link::<T>(pid, request.link == NET_ADAPTER_UP).map(|_| 0),
        NET_ADAPTER_DELIVER | NET_ADAPTER_TAKE => {
            if !owns::<T>(pid) {
                return Err(NET_ADAPTER_NOT_YOURS);
            }
            if request.operation == NET_ADAPTER_DELIVER {
                deliver::<T>(&request)
            } else {
                take::<T>(&request)
            }
        }
        NET_ADAPTER_DETACH => detach::<T>(pid).map(|_| 0),
        _ => unreachable!(),
    }
}

/// Answers [`crate::syscall::SYS_NET_ADAPTER`].
#[inline(never)]
pub fn call<T: AdapterTarget>(address: u64) -> u64 {
    answer::<T>(address).unwrap_or_else(|error| error) as u64
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::runtime::tests::{
        notifications, set_current_id, set_running, user_memory, Machine,
    };
    use std::boxed::Box;
    use std::vec;
    use std::vec::Vec;

    const OWNER: u32 = 7;
    const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const WIRED_MAC: [u8; 6] = [2, 0, 0, 0, 0, 2];
    /// Where the tests keep the request and the buffer in the program's memory.
    const REQUEST: u64 = 0;
    const BUFFER: u64 = 64;

    impl AdapterTarget for Machine {
        fn adapters() -> *mut Adapters {
            std::thread_local! {
                static ADAPTERS: *mut Adapters = Box::into_raw(Box::new(Adapters::new()));
            }
            ADAPTERS.with(|adapters| *adapters)
        }
    }

    fn adapter(link: Link) -> Option<ModuleAdapter> {
        Some(ModuleAdapter {
            owner: OWNER,
            mac: MAC,
            link,
        })
    }

    fn call_with(pid: u32, request: NetAdapterRequest, data: &[u8]) -> i64 {
        let mut memory = vec![0; BUFFER as usize + NET_ADAPTER_MAX_BATCH];
        // SAFETY: The record is plain data.
        unsafe {
            memory
                .as_mut_ptr()
                .cast::<NetAdapterRequest>()
                .write_unaligned(request)
        };
        memory[BUFFER as usize..][..data.len()].copy_from_slice(data);
        set_running(None, &memory);
        set_current_id(pid);
        call::<Machine>(REQUEST) as i64
    }

    fn request(operation: u32) -> NetAdapterRequest {
        NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation,
            ..NetAdapterRequest::default()
        }
    }

    fn link(pid: u32, link: u32) -> i64 {
        let request = NetAdapterRequest {
            link,
            ..request(NET_ADAPTER_LINK)
        };
        call_with(pid, request, &[])
    }

    fn transfer(pid: u32, operation: u32, data: &[u8], length: usize) -> i64 {
        let request = NetAdapterRequest {
            buffer: BUFFER,
            length: length as u64,
            ..request(operation)
        };
        call_with(pid, request, data)
    }

    fn settings() -> NetworkConfig {
        module_defaults(WIRED_MAC)
    }

    #[test]
    fn wired_link_has_priority_and_module_covers_a_missing_wired_adapter() {
        assert_eq!(choose_adapter(false, Link::Missing, None), Selection::None);
        assert_eq!(
            choose_adapter(false, Link::Missing, adapter(Link::Down)),
            Selection::Module
        );
        assert_eq!(
            choose_adapter(false, Link::Missing, adapter(Link::Up)),
            Selection::Module
        );
        assert_eq!(
            choose_adapter(true, Link::Down, adapter(Link::Down)),
            Selection::Wired
        );
        assert_eq!(
            choose_adapter(true, Link::Down, adapter(Link::Up)),
            Selection::Module
        );
        assert_eq!(
            choose_adapter(true, Link::Up, adapter(Link::Up)),
            Selection::Wired
        );
        assert_eq!(choose_adapter(true, Link::Up, None), Selection::Wired);
    }

    #[test]
    fn module_settings_use_dhcp_without_fallback_or_dns() {
        let settings = module_defaults(MAC);
        assert!(settings.automatic);
        assert_eq!(settings.config.mac, MAC);
        assert!(settings.fallback.is_none());
        assert_eq!(settings.dns, 0);
        assert!(settings.address6.is_none());
        assert!(settings.time.is_some());
    }

    #[test]
    fn a_process_without_the_adapter_is_refused() {
        start::<Machine>(None);
        let attach_request = NetAdapterRequest {
            mac: MAC,
            ..request(NET_ADAPTER_ATTACH)
        };
        // No module is configured for a device.
        assert_eq!(
            call_with(OWNER, attach_request, &[]),
            NET_ADAPTER_NOT_YOURS
        );
        assert_eq!(link(OWNER, NET_ADAPTER_UP), NET_ADAPTER_NOT_YOURS);

        assert_eq!(attach::<Machine>(OWNER, MAC), Ok(()));
        assert_eq!(attach::<Machine>(8, MAC), Err(NET_ADAPTER_BUSY));
        assert_eq!(link(8, NET_ADAPTER_UP), NET_ADAPTER_NOT_YOURS);
        for operation in [NET_ADAPTER_DELIVER, NET_ADAPTER_TAKE] {
            assert_eq!(transfer(8, operation, &[], 16), NET_ADAPTER_NOT_YOURS);
        }
        assert_eq!(
            call_with(8, request(NET_ADAPTER_DETACH), &[]),
            NET_ADAPTER_NOT_YOURS
        );
        // Another process which ends changes nothing.
        process_ended::<Machine>(8);
        assert!(owns::<Machine>(OWNER));
        process_ended::<Machine>(OWNER);
        assert!(!owns::<Machine>(OWNER));
        assert_eq!(selected::<Machine>(), Selection::None);
    }

    #[test]
    fn bad_requests_and_addresses_are_refused() {
        set_running(None, &[0; 39]);
        assert_eq!(call::<Machine>(0) as i64, NET_ADAPTER_INVALID);
        assert_eq!(call::<Machine>(u64::MAX) as i64, NET_ADAPTER_INVALID);
        assert_eq!(
            call_with(OWNER, NetAdapterRequest::default(), &[]),
            NET_ADAPTER_INVALID
        );
    }

    #[test]
    fn the_selection_follows_the_links_of_both_adapters() {
        start::<Machine>(Some((WIRED_MAC, settings())));
        assert_eq!(selected::<Machine>(), Selection::Wired);
        assert_eq!(attach::<Machine>(OWNER, MAC), Ok(()));
        assert_eq!(link(OWNER, NET_ADAPTER_UP), 0);
        assert_eq!(selected::<Machine>(), Selection::Wired);

        let mut changes = 0;
        set_wired_link::<Machine>(false, || changes += 1);
        set_wired_link::<Machine>(false, || changes += 1);
        assert_eq!(changes, 1);
        assert_eq!(selected::<Machine>(), Selection::Module);
        assert_eq!(Machine::network(|stack| stack.config().mac), MAC);

        assert_eq!(link(OWNER, NET_ADAPTER_DOWN), 0);
        assert_eq!(selected::<Machine>(), Selection::Wired);
        assert_eq!(Machine::network(|stack| stack.config().mac), WIRED_MAC);
        assert_eq!(call_with(OWNER, request(NET_ADAPTER_DETACH), &[]), 0);
        assert!(!owns::<Machine>(OWNER));
    }

    #[test]
    fn settings_are_kept_only_for_the_adapter_they_belong_to() {
        start::<Machine>(Some((WIRED_MAC, settings())));
        let mut stack = Box::new(Stack::new());
        let mut changed = settings();
        changed.dns = 0x0a00_0001;
        stack.configure_network(changed);
        // The generation is new, but the stack was configured for another MAC.
        state::<Machine, _>(|state| state.synced_generation = u64::MAX);
        let other = Used {
            selection: Selection::Wired,
            mac: Some(MAC),
        };
        sync_settings::<Machine>(&stack, other);
        assert_eq!(
            state::<Machine, _>(|state| state.wired_settings.map(|kept| kept.dns)),
            Some(0)
        );
        sync_settings::<Machine>(&stack, used::<Machine>());
        assert_eq!(
            state::<Machine, _>(|state| state.wired_settings.map(|kept| kept.dns)),
            Some(0x0a00_0001)
        );
    }

    // The only test which uses the shared delivery buffer.
    #[test]
    fn frames_are_delivered_only_over_an_active_adapter_and_as_a_whole_batch() {
        start::<Machine>(None);
        assert_eq!(attach::<Machine>(OWNER, MAC), Ok(()));
        let mut batch = vec![14, 0];
        batch.resize(16, 0);
        for operation in [NET_ADAPTER_DELIVER, NET_ADAPTER_TAKE] {
            assert_eq!(
                transfer(OWNER, operation, &batch, 16),
                NET_ADAPTER_NO_ADAPTER
            );
        }
        assert_eq!(link(OWNER, NET_ADAPTER_UP), 0);
        assert_eq!(transfer(OWNER, NET_ADAPTER_DELIVER, &batch, 16), 1);
        // The second frame is cut off.
        batch.extend_from_slice(&[14, 0]);
        assert_eq!(
            transfer(OWNER, NET_ADAPTER_DELIVER, &batch, 18),
            NET_ADAPTER_INVALID
        );
        // The buffer ends outside the program's memory.
        let outside = NetAdapterRequest {
            buffer: u64::MAX - 8,
            length: 16,
            ..request(NET_ADAPTER_DELIVER)
        };
        assert_eq!(call_with(OWNER, outside, &[]), NET_ADAPTER_INVALID);
        process_ended::<Machine>(OWNER);
    }

    /// A stack with a few frames to send.
    fn queued() -> (Box<Stack>, Vec<Vec<u8>>) {
        let mut stack = Box::new(Stack::new());
        stack.prepare(|| None, || 0, || 0);
        stack.configure_network(module_defaults(MAC));
        stack.set_link(Link::Up);
        stack.poll();
        let mut copy = Box::new(Stack::new());
        copy.prepare(|| None, || 0, || 0);
        copy.configure_network(module_defaults(MAC));
        copy.set_link(Link::Up);
        copy.poll();
        let mut frames = Vec::new();
        while let Some(frame) = copy.frame_to_send().map(<[u8]>::to_vec) {
            copy.frame_sent();
            frames.push(frame);
        }
        assert!(!frames.is_empty());
        (stack, frames)
    }

    #[test]
    fn a_frame_stays_queued_until_the_program_has_it() {
        let (mut stack, frames) = queued();
        let length = NET_ADAPTER_LENGTH_BYTES + frames[0].len();
        set_running(None, &vec![0; 4096]);
        // Too small, not writable and an address which overflows.
        for (buffer, capacity) in [(0, length - 1), (4096, length), (u64::MAX, length)] {
            assert_eq!(
                take_frames::<Machine>(&mut stack, buffer, capacity),
                Err(NET_ADAPTER_INVALID)
            );
        }
        assert_eq!(stack.frame_to_send(), Some(frames[0].as_slice()));
        assert_eq!(
            take_frames::<Machine>(&mut stack, 0, length),
            Ok(1),
            "the buffer holds exactly one frame"
        );
        let memory = user_memory();
        assert_eq!(batch_frames(&memory[..length]), Some(1));
        assert_eq!(&memory[NET_ADAPTER_LENGTH_BYTES..length], &frames[0][..]);
        assert_eq!(
            stack.frame_to_send(),
            frames.get(1).map(Vec::as_slice)
        );
    }

    /// What `send_queued` tells the threads about this stack.
    fn announced_by(stack: &mut Stack) -> Vec<u32> {
        notifications();
        send_queued::<Machine>(stack, |_| panic!("the wired adapter is not in use"));
        notifications()
    }

    #[test]
    fn the_module_is_told_once_about_waiting_frames_and_again_after_it_takes_some() {
        start::<Machine>(None);
        assert_eq!(attach::<Machine>(OWNER, MAC), Ok(()));
        assert_eq!(link(OWNER, NET_ADAPTER_UP), 0);
        let mut stack = Box::new(Stack::new());
        assert!(announced_by(&mut stack).is_empty());

        let (mut stack, frames) = queued();
        assert_eq!(announced_by(&mut stack), [EVENT_OTHER]);
        // A module which does not take them wakes nobody again.
        assert!(announced_by(&mut stack).is_empty());
        assert!(announced_by(&mut stack).is_empty());

        // A take which fails is not progress.
        assert!(take_frames::<Machine>(&mut stack, u64::MAX, NET_ADAPTER_MAX_BATCH).is_err());
        assert!(announced_by(&mut stack).is_empty());

        // The buffer has room for one frame only; the others must not be forgotten.
        set_running(None, &vec![0; 4096]);
        let length = NET_ADAPTER_LENGTH_BYTES + frames[0].len();
        assert_eq!(take_frames::<Machine>(&mut stack, 0, length), Ok(1));
        assert!(frames.len() > 1, "frames are left");
        assert_eq!(announced_by(&mut stack), [EVENT_OTHER]);

        // Once the queue was empty, new frames are announced.
        while stack.frame_to_send().is_some() {
            stack.frame_sent();
        }
        assert!(announced_by(&mut stack).is_empty());
        let (mut stack, _) = queued();
        assert_eq!(announced_by(&mut stack), [EVENT_OTHER]);

        // So are frames which waited for the link.
        assert_eq!(link(OWNER, NET_ADAPTER_DOWN), 0);
        assert_eq!(link(OWNER, NET_ADAPTER_UP), 0);
        assert_eq!(announced_by(&mut stack), [EVENT_OTHER]);
        process_ended::<Machine>(OWNER);
    }
}
