//! Allocation-free hub-port and boot-HID service used by the USB thread.

use mantos_core::hid::HidConfiguration;
use mantos_core::net::stack::{Link, MAX_FRAME};

use crate::discovery::{DeviceInfo, HubInfo};
use crate::hid::{HidDevice, InputEvents};
use crate::input;
use crate::usb::{Device, Error, Host, Route};

#[cfg(rtl8188cus_probe)]
mod rtl8188cus_probe;

pub const MAX_INPUTS: usize = 4;

const EMPTY: u8 = 0;
const IGNORED: u8 = 1;
const PRESENT: u8 = 2;
const FAILED: u8 = 3;
const MAX_ERRORS: u32 = 8;
const MAX_ENUMERATION_TRIES: u8 = 3;

#[cfg(all(feature = "usb-diagnosis", not(feature = "tab")))]
fn probe_rtl8188cus(host: &mut impl Host, info: &DeviceInfo, reopened: bool) -> Result<bool, Error> {
    if (info.descriptor.vendor, info.descriptor.product) != (0x0bda, 0x8176) {
        return Ok(false);
    }
    host.renew();
    let mut data = [0; 4];
    let result = crate::discovery::control_raw(
        host, info.route, info.address, 0xc0, 0x05, 0x00f0, 0, &mut data,
    );
    let value = u32::from_le_bytes(data);
    crate::usb_diagnosis::with_log(|log| {
        let now = crate::usb_diagnosis::time_ms();
        match result {
            Ok(4) if reopened => log.event(now, format_args!("rtl8188cus after reset sys_cfg={value:08x}")),
            Ok(4) => log.event(now, format_args!("rtl8188cus sys_cfg={value:08x}")),
            Ok(count) => log.event(now, format_args!("rtl8188cus sys_cfg short read ({count}/4)")),
            Err(error) => log.event(now, format_args!("rtl8188cus sys_cfg read failed: {error:?}")),
        }
    });
    if host.controller_failed() {
        return Err(result.err().unwrap_or(Error::Transfer));
    }
    Ok(matches!(result, Ok(4)) && !matches!(value, 0 | u32::MAX))
}

pub struct InputDevice {
    device: HidDevice,
    port: u8,
    interval_ms: u64,
    next_poll_ms: u64,
    errors: u32,
    ready: bool,
}

impl InputDevice {
    fn new(info: &DeviceInfo, port: u8, configuration: HidConfiguration) -> Result<Self, Error> {
        let interval_ms = interval_ms(info.route, configuration.input.interval);
        let device = HidDevice::with_route(info.route, info.address, configuration)
            .map_err(|_| Error::Unsupported)?;
        Ok(Self {
            device,
            port,
            interval_ms,
            next_poll_ms: 0,
            errors: 0,
            ready: true,
        })
    }

    pub fn poll(
        &mut self,
        host: &mut impl Host,
        buffer: &mut [u8],
        now_ms: u64,
    ) -> Result<(), Error> {
        if !self.ready {
            match self.device.initialize_step(host) {
                Ok(true) => {
                    self.ready = true;
                    self.next_poll_ms = now_ms + TICK_MS;
                    return Ok(());
                }
                Ok(false) => {
                    self.next_poll_ms = now_ms + TICK_MS;
                    return Ok(());
                }
                Err(error) => {
                    self.errors = self.errors.saturating_add(1);
                    if error == Error::Disconnected || self.errors >= MAX_ERRORS {
                        consume(self.device.disconnect());
                        return Err(error);
                    }
                    self.next_poll_ms = now_ms + self.interval_ms;
                    return Ok(());
                }
            }
        }
        match self.device.poll(host, buffer, now_ms) {
            Ok(Some(events)) => {
                self.errors = 0;
                consume(events);
            }
            Ok(None) => self.errors = 0,
            Err(Error::Disconnected) => {
                consume(self.device.disconnect());
                return Err(Error::Disconnected);
            }
            Err(_) => self.errors += 1,
        }
        consume(self.device.repeat(now_ms + EARLY_MS));
        self.next_poll_ms = now_ms + self.interval_ms;
        if self.errors >= MAX_ERRORS {
            consume(self.device.disconnect());
            return Err(Error::Transfer);
        }
        Ok(())
    }
}

fn interval_ms(route: Route, interval: u8) -> u64 {
    let ms = if route.speed == crate::usb::Speed::High && interval > 0 {
        (1u64 << (interval.saturating_sub(1).min(16))) / 8
    } else {
        u64::from(interval)
    };
    let ms = if route.speed == crate::usb::Speed::Low {
        // The keyboard keeps its report until asked; 20 ms still meets the 30 ms bound.
        ms.max(20)
    } else {
        ms.max(1)
    };
    // A thread which only wakes with the tick cannot poll more often, and under
    // load polling more often would take time from the network.
    ms.next_multiple_of(TICK_MS)
}

/// Whether work planned for `at_ms` is due. A round which the tick woke a little
/// early must not leave it to the next tick.
fn due(now_ms: u64, at_ms: u64) -> bool {
    now_ms + EARLY_MS >= at_ms
}

fn consume(events: InputEvents) {
    for event in events.as_slice() {
        input::push(*event);
    }
}

pub const BURST: usize = 16;
/// An answer to a frame usually comes within a millisecond. A thread that slept
/// until the next tick would find it only after up to ten, so it stays awake for
/// this long after the last frame.
pub const BUSY_MS: u64 = 25;
/// The period of the scheduler's tick.
const TICK_MS: u64 = 10;
/// How far the rounds of two ticks may be closer together than ten milliseconds.
const EARLY_MS: u64 = 2;
pub const LINK_CHECK_MS: u64 = 1000;
pub const NEGOTIATION_CHECK_MS: u64 = 100;
pub const NETWORK_RETRY_MS: u64 = 2000;
pub const SCAN_MS: u64 = 10;
pub const IDLE_SCAN_MS: u64 = 250;
pub const MAX_NETWORK_ERRORS: u32 = 8;

#[cfg(target_arch = "arm")]
static mut FRAME: [u8; MAX_FRAME + 4] = [0; MAX_FRAME + 4];

pub trait NetworkIo {
    fn receive<H: Host>(
        &mut self,
        host: Option<&mut H>,
        buffer: &mut [u8],
    ) -> Result<Option<usize>, mantos_core::EthernetError<Error>>;
    fn transmit<H: Host>(
        &mut self,
        host: Option<&mut H>,
        frame: &[u8],
    ) -> Result<(), mantos_core::EthernetError<Error>>;
    /// `active` is the result of the last check.
    fn check_link<H: Host>(&mut self, host: Option<&mut H>, active: bool) -> Result<bool, Error>;
}

pub trait RoundStack {
    fn set_link(&mut self, link: Link);
    fn receive_frame(&mut self, frame: &[u8]);
    fn take_frame(&mut self, buffer: &mut [u8]) -> Option<usize>;
    fn poll(&mut self);
}

/// What the thread remembers between two rounds.
pub struct RoundState {
    pub last_scan_ms: u64,
    pub last_link_ms: u64,
    pub errors: u32,
    /// The cable is connected, and the adapter is ready.
    pub active: bool,
    /// Frames passed a moment ago, so more are expected at once.
    pub busy: bool,
    last_frame_ms: Option<u64>,
    pub(crate) link: Link,
}

impl RoundState {
    pub const fn new() -> Self {
        Self {
            last_scan_ms: 0,
            last_link_ms: 0,
            errors: 0,
            active: false,
            busy: false,
            last_frame_ms: None,
            link: Link::Missing,
        }
    }

    /// Counts an error. Too many in a row mean that the adapter must start over.
    fn has_failed(&mut self) -> bool {
        self.errors += 1;
        self.errors > MAX_NETWORK_ERRORS
    }
}

/// Serves the network first, then one bounded downstream discovery step. An error
/// means that the controller itself must start over; a failed adapter is removed.
pub fn round<H: Host, N: NetworkIo, S: RoundStack>(
    mut host: Option<&mut H>,
    service: &mut Service,
    network: &mut Option<N>,
    stack: &mut S,
    state: &mut RoundState,
    now_ms: u64,
) -> Result<(), Error> {
    state.busy = false;
    #[cfg(rtl8188cus_http)]
    let wifi_was_online = service.rtl_firmware_probe.as_ref().is_some_and(|probe| probe.application_link());
    #[cfg(feature = "serial-network")]
    if let Some(host) = host.as_deref_mut() {
        let _ = service.poll(host, now_ms);
        let mut storage_buffer = [0; 512];
        service.poll_storage(host, &mut storage_buffer, now_ms);
        if service.scan_due(state, now_ms) {
            let _ = service.scan_step(host);
        }
    }
    #[cfg(rtl8188cus_http)]
    let serve_wired = !wifi_was_online;
    #[cfg(not(rtl8188cus_http))]
    let serve_wired = true;
    if let Some(adapter) = network.as_mut().filter(|_| serve_wired) {
        if !serve_network(host.as_deref_mut(), adapter, stack, state, now_ms) {
            *network = None;
            service.clear_network();
            state.active = false;
            state.last_link_ms = now_ms;
            return Err(Error::Transfer);
        }
    }
    #[cfg(not(feature = "serial-network"))]
    if let Some(host) = host.as_deref_mut() {
        service.poll(host, now_ms)?;
        let mut storage_buffer = [0; 512];
        service.poll_storage(host, &mut storage_buffer, now_ms);
        if service.scan_due(state, now_ms) {
            service.scan_step(host)?;
        }
    }
    #[cfg(not(feature = "serial-network"))]
    if host.as_ref().is_some_and(|host| host.controller_failed()) {
        return Err(Error::Transfer);
    }
    #[cfg(rtl8188cus_probe)]
    if let (Some(controller), Some(probe)) = (host.as_deref_mut(), &mut service.rtl_firmware_probe) {
        if let Err(error) = probe.step(controller, now_ms) {
            #[cfg(rtl8188cus_http)]
            if wifi_was_online {
                crate::network::select_wifi(None);
            }
            let port = probe.port;
            service.quarantine(port);
            return Err(error);
        }
    }
    #[cfg(rtl8188cus_http)]
    {
        if service.rtl_firmware_probe.as_ref().is_some_and(|probe| probe.application_link()) {
            state.busy = true;
            stack.poll();
            return Ok(());
        }
        if wifi_was_online {
            crate::network::select_wifi(None);
        }
    }
    #[cfg(target_arch = "arm")]
    let frame = unsafe { &mut *core::ptr::addr_of_mut!(FRAME) };
    #[cfg(not(target_arch = "arm"))]
    let mut frame_storage = [0; MAX_FRAME];
    #[cfg(not(target_arch = "arm"))]
    let frame = &mut frame_storage;
    if !state.active {
        // Nothing can be sent now, and it would be outdated later.
        while stack.take_frame(&mut *frame).is_some() {}
    }
    let link = match network {
        None => Link::Missing,
        Some(_) if state.active => Link::Up,
        Some(_) => Link::Down,
    };
    if link != state.link {
        state.link = link;
        let name = match link {
            Link::Missing => "missing",
            Link::Down => "down",
            Link::Up => "up",
        };
        crate::usb_diagnosis::with_log(|log| {
            log.event(
                crate::usb_diagnosis::time_ms(),
                format_args!("network {name}"),
            )
        });
    }
    stack.set_link(link);
    stack.poll();
    Ok(())
}

/// Returns `false` if the adapter has failed.
fn serve_network<H: Host, S: RoundStack>(
    mut host: Option<&mut H>,
    adapter: &mut impl NetworkIo,
    stack: &mut S,
    state: &mut RoundState,
    now_ms: u64,
) -> bool {
    let interval = if state.active {
        LINK_CHECK_MS
    } else {
        NEGOTIATION_CHECK_MS
    };
    if now_ms >= state.last_link_ms + interval {
        state.last_link_ms = now_ms;
        match adapter.check_link(host.as_deref_mut(), state.active) {
            Ok(active) => state.active = active,
            Err(_) if state.has_failed() => return false,
            Err(_) => {}
        }
    }
    if !state.active {
        state.last_frame_ms = None;
        return true;
    }
    #[cfg(target_arch = "arm")]
    let frame = unsafe { &mut *core::ptr::addr_of_mut!(FRAME) };
    #[cfg(not(target_arch = "arm"))]
    let mut frame_storage = [0; MAX_FRAME + 4];
    #[cfg(not(target_arch = "arm"))]
    let frame = &mut frame_storage;
    for _ in 0..BURST {
        match adapter.receive(host.as_deref_mut(), &mut *frame) {
            Ok(Some(length)) => {
                state.last_frame_ms = Some(now_ms);
                state.errors = 0;
                stack.receive_frame(&frame[..length]);
            }
            Ok(None) => break,
            Err(_) if state.has_failed() => return false,
            Err(_) => {}
        }
    }
    let outgoing = &mut frame[..MAX_FRAME];
    while let Some(length) = stack.take_frame(&mut *outgoing) {
        let sent = adapter.transmit(host.as_deref_mut(), &outgoing[..length]);
        if sent.is_err() && state.has_failed() {
            return false;
        }
        state.last_frame_ms = Some(now_ms);
    }
    state.busy = state
        .last_frame_ms
        .is_some_and(|last| now_ms < last + BUSY_MS);
    true
}

pub struct Service {
    hub: Option<HubInfo>,
    network: Option<Device>,
    storage: Option<crate::usb_storage::Storage>,
    storage_epoch: u32,
    storage_port: u8,
    inputs: [Option<InputDevice>; MAX_INPUTS],
    ports: [u8; 6],
    attempts: [u8; 6],
    first_port: u8,
    discovery: Option<crate::discovery::PortDiscovery>,
    discovery_port: u8,
    #[cfg(all(feature = "usb-diagnosis", not(feature = "tab")))]
    rtl8188cus_reset: u8,
    #[cfg(rtl8188cus_probe)]
    rtl_firmware_probe: Option<rtl8188cus_probe::Probe>,
    quarantine: u32,
    scan_port: u8,
    fast_scan_steps: u16,
}

impl Service {
    pub const fn new() -> Self {
        Self {
            hub: None,
            network: None,
            storage: None,
            storage_epoch: 0,
            storage_port: 0,
            inputs: [None, None, None, None],
            ports: [EMPTY; 6],
            attempts: [0; 6],
            first_port: 2,
            discovery: None,
            discovery_port: 0,
            #[cfg(all(feature = "usb-diagnosis", not(feature = "tab")))]
            rtl8188cus_reset: 0,
            #[cfg(rtl8188cus_probe)]
            rtl_firmware_probe: None,
            quarantine: 0,
            scan_port: 2,
            fast_scan_steps: 0,
        }
    }

    pub fn hub(&self) -> Option<HubInfo> {
        self.hub
    }

    pub fn network(&self) -> Option<Device> {
        self.network
    }

    pub fn set_network(&mut self, device: Device) {
        self.network = Some(device);
    }

    pub fn clear_network(&mut self) {
        self.network = None;
    }

    pub fn storage(&mut self) -> Option<&mut crate::usb_storage::Storage> {
        self.storage.as_mut()
    }

    pub fn storage_epoch(&self) -> u32 {
        self.storage_epoch
    }

    pub fn storage_ready(&self) -> bool {
        self.storage.as_ref().is_some_and(|storage| storage.sector_count() != 0)
    }

    pub fn drop_storage(&mut self) {
        let port = self.storage_port;
        self.storage_epoch = self.storage_epoch.wrapping_add(1);
        self.storage = None;
        self.storage_port = 0;
        if port != 0 {
            let index = usize::from(port);
            self.enumeration_failed(index);
            if self.ports[index] == FAILED {
                self.ports[index] = IGNORED;
            }
        }
    }

    /// Drops per-controller state but keeps the quarantine set across restarts.
    pub fn controller_restart(&mut self) {
        #[cfg(rtl8188cus_probe)]
        { self.rtl_firmware_probe = None; }
        self.hub = None;
        self.network = None;
        self.storage = None;
        self.storage_epoch = self.storage_epoch.wrapping_add(1);
        self.storage_port = 0;
        for input in &mut self.inputs {
            if let Some(mut device) = input.take() {
                consume(device.device.disconnect());
            }
        }
        for port in 0..=5 {
            if !self.quarantined(port) {
                self.ports[usize::from(port)] = EMPTY;
            }
        }
        self.discovery = None;
        self.discovery_port = 0;
        self.attempts = [0; 6];
        self.first_port = 2;
        self.scan_port = 2;
        self.fast_scan_steps = 300;
    }

    pub fn attach_hub(&mut self, hub: HubInfo, first_port: u8) {
        self.hub = Some(hub);
        self.first_port = first_port;
        self.scan_port = first_port;
        self.discovery = None;
        self.discovery_port = 0;
        self.fast_scan_steps = 300;
    }

    pub fn attach_direct(&mut self, info: &DeviceInfo) -> Result<(), Error> {
        self.register(info, 0).map(|_| ())
    }

    fn register(&mut self, info: &DeviceInfo, port: u8) -> Result<bool, Error> {
        match crate::usb_storage::Storage::parse(info) {
            Ok(Some(storage)) => {
                if self.storage.is_some() {
                    return Ok(true);
                }
                self.storage = Some(storage);
                self.storage_epoch = self.storage_epoch.wrapping_add(1);
                self.storage_port = port;
                return Ok(true);
            }
            Ok(None) => {}
            Err(error) => {
                crate::usb_diagnosis::with_log(|log| {
                    log.event(
                        crate::usb_diagnosis::time_ms(),
                        format_args!("storage rejected port {port} error={error:?}"),
                    )
                });
                self.ports[usize::from(port)] = IGNORED;
                return Ok(true);
            }
        }
        let Some(configuration) = (0..info.hid.len()).find_map(|index| info.hid.get(index)) else {
            return Ok(false);
        };
        let slot = self
            .inputs
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(Error::Buffer)?;
        let mut device = InputDevice::new(info, port, configuration)?;
        device.ready = false;
        *slot = Some(device);
        Ok(false)
    }

    fn quarantined(&self, port: u8) -> bool {
        self.quarantine & (1 << port) != 0
    }

    fn quarantine(&mut self, port: u8) {
        if !(2..=5).contains(&port) {
            return;
        }
        self.quarantine |= 1 << port;
        let index = usize::from(port);
        self.ports[index] = FAILED;
        self.clear_discovery(port);
        self.remove(port);
    }

    fn clear_discovery(&mut self, port: u8) {
        if self.discovery_port == port {
            self.discovery = None;
            self.discovery_port = 0;
        }
    }

    #[cfg(all(feature = "usb-diagnosis", not(feature = "tab")))]
    fn rtl8188cus_diagnose(
        &mut self, host: &mut impl Host, hub: HubInfo, port: u8, info: &DeviceInfo,
    ) -> Result<bool, Error> {
        let reopened = self.rtl8188cus_reset & (1 << port) != 0;
        match probe_rtl8188cus(host, info, reopened) {
            Ok(true) if !reopened => {
                self.discovery = Some(crate::discovery::PortDiscovery::new(hub, port, info.address)?);
                self.discovery_port = port;
                self.rtl8188cus_reset |= 1 << port;
                Ok(true)
            }
            Ok(verified) => {
                #[cfg(rtl8188cus_probe)]
                if verified && self.rtl_firmware_probe.is_none() {
                    match rtl8188cus_probe::Probe::new(info, port) {
                        Ok(probe) => self.rtl_firmware_probe = Some(probe),
                        Err(error) => rtl8188cus_probe::report(format_args!("rtl8188cus probe setup failed: {error}")),
                    }
                }
                #[cfg(not(rtl8188cus_probe))]
                let _ = verified;
                Ok(false)
            }
            Err(error) => {
                self.quarantine(port);
                Err(error)
            }
        }
    }

    fn port_changed(&mut self, port: u8) {
        self.remove(port);
        #[cfg(all(feature = "usb-diagnosis", not(feature = "tab")))]
        if port != 0 {
            self.rtl8188cus_reset &= !(1 << port);
        }
        let index = usize::from(port);
        self.quarantine &= !(1 << port);
        self.ports[index] = EMPTY;
        self.attempts[index] = 0;
        self.clear_discovery(port);
    }

    fn enumeration_failed(&mut self, index: usize) {
        self.attempts[index] = self.attempts[index].saturating_add(1);
        self.ports[index] = if self.attempts[index] >= MAX_ENUMERATION_TRIES {
            FAILED
        } else {
            EMPTY
        };
    }

    fn scan_error(&mut self, port: u8, error: Error) -> Result<(), Error> {
        if self.quarantined(port) {
            return Ok(());
        }
        if error == Error::Disconnected {
            self.port_changed(port);
        } else {
            self.enumeration_failed(usize::from(port));
        }
        Ok(())
    }

    fn status_error(&mut self, host: &impl Host, port: u8, error: Error) -> Result<(), Error> {
        crate::usb_diagnosis::with_log(|log| {
            log.event(
                crate::usb_diagnosis::time_ms(),
                format_args!("fail port-status port {port} error={error:?}"),
            )
        });
        if self.quarantined(port) {
            return Ok(());
        }
        if host.controller_failed() {
            self.quarantine(port);
            return Err(error);
        }
        self.scan_error(port, error)
    }

    fn scan_due(&mut self, state: &mut RoundState, now_ms: u64) -> bool {
        let interval = if self.discovery.is_some() || self.fast_scan_steps != 0 {
            SCAN_MS
        } else {
            IDLE_SCAN_MS
        };
        if !due(now_ms, state.last_scan_ms + interval) {
            return false;
        }
        state.last_scan_ms = now_ms;
        self.fast_scan_steps = self.fast_scan_steps.saturating_sub(1);
        true
    }

    /// Performs one bounded discovery operation. Network rounds call this between
    /// transfers; no call scans a whole port or waits for a complete enumeration.
    pub fn scan_step(&mut self, host: &mut impl Host) -> Result<bool, Error> {
        let Some(hub) = self.hub else {
            return Ok(false);
        };
        let last = hub.ports.min(5);
        if self.scan_port < self.first_port || self.scan_port > last {
            self.scan_port = self.first_port;
        }
        let port = self.scan_port;
        let index = usize::from(port);
        if port > last {
            self.scan_port = self.first_port;
            return Ok(false);
        }
        let state = match crate::discovery::port_connection_state(host, &hub, port) {
            Ok(state) => state,
            Err(error) => {
                self.status_error(host, port, error)?;
                self.scan_port += 1;
                return Ok(false);
            }
        };
        if state.changed || !state.connected {
            if state.changed {
                self.fast_scan_steps = 300;
            }
            self.port_changed(port);
            self.scan_port += 1;
            return Ok(false);
        }
        if self.discovery_port != 0 && self.discovery_port != port {
            self.discovery = None;
            self.discovery_port = 0;
        }
        if self.quarantined(port)
            || self.ports[index] == FAILED
            || self.ports[index] == IGNORED
            || self.ports[index] == PRESENT
            || self
                .inputs
                .iter()
                .any(|slot| slot.as_ref().is_some_and(|input| input.port == port))
        {
            self.scan_port += 1;
            return Ok(false);
        }
        if self.discovery.is_none() {
            self.discovery = Some(crate::discovery::PortDiscovery::new(hub, port, port + 2)?);
            self.discovery_port = port;
            return Ok(true);
        }
        let stage = self.discovery.as_ref().unwrap().stage_name();
        let result = self.discovery.as_mut().unwrap().step(host);
        match result {
            Ok(crate::discovery::PortStep::Pending) => Ok(true),
            Ok(crate::discovery::PortStep::Empty) => {
                self.clear_discovery(port);
                self.ports[index] = EMPTY;
                self.scan_port += 1;
                Ok(true)
            }
            Ok(crate::discovery::PortStep::Device(info)) => {
                self.clear_discovery(port);
                #[cfg(all(feature = "usb-diagnosis", not(feature = "tab")))]
                if self.rtl8188cus_diagnose(host, hub, port, &info)? {
                    return Ok(true);
                }
                match self.register(&info, port) {
                    Ok(storage) => {
                        if !storage || self.ports[index] != IGNORED {
                            self.ports[index] = if storage || !info.hid.is_empty() {
                                PRESENT
                            } else {
                                IGNORED
                            };
                        }
                        self.attempts[index] = 0;
                    }
                    Err(Error::Buffer) => {
                        self.ports[index] = IGNORED;
                        self.attempts[index] = 0;
                    }
                    Err(error) => self.scan_error(port, error)?,
                }
                self.scan_port += 1;
                Ok(true)
            }
            Err(error) => {
                crate::usb_diagnosis::with_log(|log| {
                    log.event(
                        crate::usb_diagnosis::time_ms(),
                        format_args!("fail {stage} port {port} error={error:?}"),
                    )
                });
                if host.controller_failed() {
                    self.quarantine(port);
                    return Err(error);
                }
                self.scan_error(port, error)?;
                self.clear_discovery(port);
                self.scan_port += 1;
                Ok(true)
            }
        }
    }

    pub fn poll_storage(&mut self, host: &mut impl Host, buffer: &mut [u8], now_ms: u64) {
        let Some(storage) = self.storage.as_mut() else {
            return;
        };
        if storage.sector_count() != 0 {
            return;
        }
        match storage.step(host, buffer, now_ms) {
            Ok(crate::usb_storage::Progress::Initialized) => {}
            Ok(_) => {}
            Err(_) => self.drop_storage(),
        }
    }

    /// Polls each due input once. Device errors never escape to the network.
    pub fn poll(&mut self, host: &mut impl Host, now_ms: u64) -> Result<(), Error> {
        let mut report = [0u8; 64];
        for slot in &mut self.inputs {
            let Some(device) = slot.as_mut() else {
                continue;
            };
            if !due(now_ms, device.next_poll_ms) {
                continue;
            }
            let port = device.port;
            let result = device.poll(host, &mut report, now_ms);
            if host.controller_failed() {
                self.quarantine(port);
                return Err(Error::Transfer);
            }
            let remove = matches!(result, Err(Error::Disconnected)) || device.errors >= MAX_ERRORS;
            if remove {
                *slot = None;
                if port != 0 {
                    self.ports[usize::from(port)] = EMPTY;
                    self.attempts[usize::from(port)] = 0;
                }
            }
            break;
        }
        Ok(())
    }

    fn remove(&mut self, port: u8) {
        #[cfg(rtl8188cus_probe)]
        if self.rtl_firmware_probe.as_ref().is_some_and(|probe| probe.port == port) {
            self.rtl_firmware_probe = None;
        }
        if self.storage_port == port {
            self.storage = None;
            self.storage_epoch = self.storage_epoch.wrapping_add(1);
            self.storage_port = 0;
        }
        for slot in &mut self.inputs {
            if slot.as_ref().is_some_and(|input| input.port == port) {
                if let Some(mut input) = slot.take() {
                    consume(input.device.disconnect());
                }
            }
        }
    }
}

#[cfg(test)]
mod keyboard_model;
#[cfg(test)]
mod storage_model;

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::dwc::engine::{self, Command, PacketIo, PacketResult, DATA1};
    use crate::usb::{Device, Setup, Speed};
    use std::vec::Vec;

    const CONFIG: [u8; 34] = [
        9, 2, 34, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 3, 1, 1, 0, 9, 0x21, 0x11, 1, 0, 1, 0x22,
        63, 0, 7, 5, 0x81, 3, 8, 0, 10,
    ];

    struct Fake {
        report: [u8; 8],
        report_len: usize,
        disconnected: bool,
        stuck: bool,
        delays: Vec<PacketResult>,
    }

    impl PacketIo for Fake {
        fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
            if self.disconnected {
                return Err(Error::Disconnected);
            }
            if self.stuck {
                return Err(Error::Transfer);
            }
            if !self.delays.is_empty() {
                return Ok(self.delays.remove(0));
            }
            let endpoint = ((command.hcchar >> 11) & 0x0f) as u8;
            if endpoint == 0 || (command.route.is_split() && command.hcsplt & 1 << 16 == 0) {
                return Ok(PacketResult::Ack);
            }
            let count = self.report_len.min(data.len());
            data[..count].copy_from_slice(&self.report[..count]);
            Ok(PacketResult::Complete(count))
        }
    }

    impl Host for Fake {
        fn control(&mut self, _: u8, _: Setup, _: &mut [u8]) -> Result<usize, Error> {
            Ok(0)
        }
        fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
            unreachable!()
        }
        fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
            unreachable!()
        }
        fn interrupt_in(
            &mut self,
            route: Route,
            address: u8,
            endpoint: u8,
            max: usize,
            data: &mut [u8],
        ) -> Result<usize, Error> {
            engine::run(
                route, address, endpoint, 3, max, DATA1, true, data, true, self,
            )
        }
        fn delay_us(&mut self, _: u32) -> Result<(), Error> {
            Ok(())
        }
    }

    fn configuration() -> mantos_core::hid::HidConfiguration {
        mantos_core::hid::HidConfiguration {
            configuration: 1,
            interface: 0,
            alternate: 0,
            hid: mantos_core::hid::HidInterface::Keyboard,
            protocol: 1,
            input: mantos_core::hid::Endpoint {
                number: 1,
                direction_in: true,
                kind: mantos_core::hid::EndpointKind::Interrupt,
                max_packet_size: 8,
                interval: 10,
            },
            output: None,
        }
    }

    fn keyboard() -> HidDevice {
        HidDevice::with_route(Route::via_hub(1, 2, Speed::Low, 8), 4, configuration()).unwrap()
    }

    fn info() -> DeviceInfo {
        let mut bytes = [0u8; crate::discovery::MAX_CONFIGURATION_SIZE];
        bytes[..CONFIG.len()].copy_from_slice(&CONFIG);
        DeviceInfo {
            address: 4,
            route: Route::via_hub(1, 2, Speed::Low, 8),
            descriptor: crate::discovery::DeviceDescriptor {
                usb: 0x110,
                class: 0,
                subclass: 0,
                protocol: 0,
                ep0_max_packet: 8,
                vendor: 0,
                product: 0,
                configurations: 1,
            },
            configuration: bytes,
            configuration_len: CONFIG.len(),
            hid: mantos_core::hid::find_boot_hids(&CONFIG).unwrap(),
        }
    }

    fn input_device() -> InputDevice {
        InputDevice::new(&info(), 2, configuration()).unwrap()
    }

    #[test]
    fn repeat_has_pc_delay_and_rate() {
        let mut keyboard = keyboard();
        let mut report = [0u8; 8];
        report[2] = 4;
        keyboard.decode_report(&report, 1000).unwrap();
        assert!(keyboard.repeat(1499).is_empty());
        assert_eq!(keyboard.repeat(1500).len(), 1);
        assert!(keyboard.repeat(1539).is_empty());
        assert_eq!(keyboard.repeat(1540).len(), 1);
    }

    #[test]
    fn polling_keeps_the_rhythm_of_the_tick() {
        let route = |speed| Route::via_hub(1, 2, speed, 8);
        assert_eq!(interval_ms(route(Speed::Full), 1), TICK_MS);
        assert_eq!(interval_ms(route(Speed::Full), 11), 2 * TICK_MS);
        assert_eq!(interval_ms(route(Speed::Low), 8), 2 * TICK_MS);
        // Two ticks whose rounds came 9 ms apart, and a round of a busy thread.
        assert!(due(1009, 1000 + TICK_MS));
        assert!(!due(1007, 1000 + TICK_MS));
    }

    #[test]
    fn one_poll_per_device_and_disconnect_releases_keys() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut device = input_device();
        let mut host = Fake {
            report: [0, 0, 4, 0, 0, 0, 0, 0],
            report_len: 8,
            disconnected: false,
            stuck: false,
            delays: Vec::new(),
        };
        device.poll(&mut host, &mut [0; 64], 0).unwrap();
        assert!(input::read_key().is_some());
        host.disconnected = true;
        assert_eq!(
            device.poll(&mut host, &mut [0; 64], 10),
            Err(Error::Disconnected)
        );
        assert_eq!(input::read_key(), Some(0x9e));
    }

    #[test]
    fn failed_enumeration_stops_until_a_port_change() {
        let mut service = Service::new();
        service.enumeration_failed(2);
        assert_eq!(service.ports[2], EMPTY);
        service.enumeration_failed(2);
        assert_eq!(service.ports[2], EMPTY);
        service.enumeration_failed(2);
        assert_eq!(service.ports[2], FAILED);
        service.port_changed(2);
        assert_eq!(service.ports[2], EMPTY);
        assert_eq!(service.attempts[2], 0);
    }

    #[test]
    fn failed_storage_is_ignored_until_unplug() {
        let mut service = Service::new();
        for expected in [EMPTY, EMPTY, IGNORED] {
            service.storage_port = 2;
            service.drop_storage();
            assert_eq!(service.ports[2], expected);
        }
        service.port_changed(2);
        assert_eq!(service.ports[2], EMPTY);
        assert_eq!(service.attempts[2], 0);
    }

    #[test]
    fn late_press_repeats_once_and_nak_resets_errors() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut device = input_device();
        let mut host = Fake {
            report: [0, 0, 4, 0, 0, 0, 0, 0],
            report_len: 8,
            disconnected: false,
            stuck: false,
            delays: Vec::new(),
        };
        device.poll(&mut host, &mut [0; 64], 100000).unwrap();
        assert_eq!(input::read_key(), Some(0x1e));
        assert!(input::read_key().is_none());

        host.report_len = 0;
        for index in 0..8 {
            let now = 100010 + index * 20;
            host.stuck = true;
            device.poll(&mut host, &mut [0; 64], now).unwrap();
            assert_eq!(device.errors, 1);
            host.stuck = false;
            device.poll(&mut host, &mut [0; 64], now + 10).unwrap();
            assert_eq!(device.errors, 0);
        }
        device.poll(&mut host, &mut [0; 64], 100500).unwrap();
        assert_eq!(input::read_key(), Some(0x1e));
        assert!(input::read_key().is_none());
    }

    struct MockStack {
        link: mantos_core::net::stack::Link,
        received: usize,
    }

    impl RoundStack for MockStack {
        fn set_link(&mut self, link: mantos_core::net::stack::Link) {
            self.link = link;
        }

        fn receive_frame(&mut self, _: &[u8]) {
            self.received += 1;
        }

        fn take_frame(&mut self, _: &mut [u8]) -> Option<usize> {
            None
        }

        fn poll(&mut self) {}
    }

    struct MockNetwork {
        up: bool,
        received: usize,
    }

    impl NetworkIo for MockNetwork {
        fn receive<H: Host>(
            &mut self,
            _: Option<&mut H>,
            buffer: &mut [u8],
        ) -> Result<Option<usize>, mantos_core::EthernetError<Error>> {
            self.received += 1;
            if !self.up {
                return Ok(None);
            }
            buffer[..14].fill(0);
            Ok(Some(14))
        }

        fn transmit<H: Host>(
            &mut self,
            _: Option<&mut H>,
            _: &[u8],
        ) -> Result<(), mantos_core::EthernetError<Error>> {
            Ok(())
        }

        fn check_link<H: Host>(&mut self, _: Option<&mut H>, _: bool) -> Result<bool, Error> {
            Ok(self.up)
        }
    }

    #[test]
    fn cable_loss_does_not_block_keyboard() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut host = Fake {
            report: [0, 0, 4, 0, 0, 0, 0, 0],
            report_len: 8,
            disconnected: false,
            stuck: false,
            delays: Vec::new(),
        };
        let mut service = Service::new();
        service.inputs[0] = Some(input_device());
        let mut network = Some(MockNetwork {
            up: false,
            received: 0,
        });
        let mut stack = MockStack {
            link: mantos_core::net::stack::Link::Up,
            received: 0,
        };
        let mut state = RoundState::new();
        round(
            Some(&mut host),
            &mut service,
            &mut network,
            &mut stack,
            &mut state,
            1000,
        )
        .unwrap();
        assert_eq!(stack.link, mantos_core::net::stack::Link::Down);
        assert_eq!(network.as_ref().unwrap().received, 0);
        assert_eq!(input::read_key(), Some(0x1e));
    }

    struct ScanHost {
        status: u16,
        changes: u16,
        reads: usize,
        interrupt_reads: usize,
        failed: bool,
    }

    impl ScanHost {
        fn new() -> Self {
            Self {
                status: crate::discovery::HUB_PORT_POWER
                    | crate::discovery::HUB_PORT_CONNECTION,
                changes: 0,
                reads: 0,
                interrupt_reads: 0,
                failed: false,
            }
        }
    }

    impl Host for ScanHost {
        fn control(&mut self, _: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
            if setup.request_type == 0xa3 && setup.request == 0 {
                self.reads += 1;
                data[..2].copy_from_slice(&self.status.to_le_bytes());
                data[2..4].copy_from_slice(&self.changes.to_le_bytes());
                return Ok(4);
            }
            if setup.request_type == 0x23 && setup.request == 1 {
                self.changes &= !(1 << (setup.value - 16));
                return Ok(0);
            }
            if setup.request_type == 0x23 && setup.request == 3 && setup.value == 8 {
                // The device behind the port only appears once it has power.
                self.status |= crate::discovery::HUB_PORT_POWER
                    | crate::discovery::HUB_PORT_CONNECTION;
                self.changes |= crate::discovery::HUB_PORT_CONNECTION;
                return Ok(0);
            }
            Ok(data.len())
        }
        fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
            unreachable!()
        }
        fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
            unreachable!()
        }
        fn interrupt_in(
            &mut self,
            _: Route,
            _: u8,
            _: u8,
            _: usize,
            _: &mut [u8],
        ) -> Result<usize, Error> {
            self.interrupt_reads += 1;
            Ok(0)
        }
        fn delay_us(&mut self, _: u32) -> Result<(), Error> {
            Ok(())
        }
        fn root_route(&mut self) -> Result<Route, Error> {
            Ok(Route::direct(Speed::High))
        }
        fn controller_failed(&self) -> bool {
            self.failed
        }
    }

    fn scan_service() -> Service {
        let mut service = Service::new();
        service.attach_hub(
            HubInfo {
                address: 1,
                ports: 5,
                power_on_to_power_good: 2,
            },
            2,
        );
        service
    }

    #[test]
    fn every_terminal_port_state_still_reads_connection() {
        for state in [FAILED, IGNORED, PRESENT] {
            let mut service = scan_service();
            service.ports[2] = state;
            let mut host = ScanHost::new();
            service.scan_step(&mut host).unwrap();
            assert_eq!(host.reads, 1);
        }
        let mut service = scan_service();
        service.inputs[0] = Some(input_device());
        let mut host = ScanHost::new();
        service.scan_step(&mut host).unwrap();
        assert_eq!(host.reads, 1);
    }

    #[test]
    fn a_port_without_power_is_switched_on_and_its_device_found() {
        let mut service = scan_service();
        let mut host = ScanHost::new();
        host.status = 0;
        // Off, then newly connected, then the search starts.
        for _ in 0..3 {
            assert!(service.discovery.is_none());
            service.scan_port = 2;
            service.scan_step(&mut host).unwrap();
        }
        assert!(service.discovery.is_some());
        assert_eq!(service.discovery_port, 2);
    }

    #[test]
    fn unplug_clears_quarantine_and_replug_starts_discovery() {
        let mut service = scan_service();
        service.quarantine(2);
        let mut host = ScanHost::new();
        host.status = crate::discovery::HUB_PORT_POWER;
        host.changes = crate::discovery::HUB_PORT_CONNECTION;
        service.scan_step(&mut host).unwrap();
        assert!(!service.quarantined(2));
        host.status = crate::discovery::HUB_PORT_POWER | crate::discovery::HUB_PORT_CONNECTION;
        host.changes = 0;
        service.scan_port = 2;
        service.scan_step(&mut host).unwrap();
        assert!(service.discovery.is_some());
    }

    #[test]
    fn idle_nak_nyet_and_timeout_do_not_quarantine_keyboard() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut service = Service::new();
        service.inputs[0] = Some(input_device());
        let mut host = Fake {
            report: [0; 8],
            report_len: 0,
            disconnected: false,
            stuck: false,
            delays: Vec::new(),
        };
        for (index, result) in [PacketResult::Nak, PacketResult::Nyet].into_iter().enumerate() {
            host.delays.push(result);
            service.poll(&mut host, 100 + index as u64 * 1000).unwrap();
            assert!(!service.quarantined(2));
            assert!(service.inputs[0].is_some());
            assert_eq!(service.inputs[0].as_ref().unwrap().errors, 0);
        }
        let mut scan_host = ScanHost::new();
        service.status_error(&scan_host, 2, Error::Timeout).unwrap();
        assert!(!service.quarantined(2));
        scan_host.failed = true;
        assert_eq!(
            service.status_error(&scan_host, 2, Error::Timeout),
            Err(Error::Timeout)
        );
        assert!(service.quarantined(2));
    }

    #[test]
    fn no_link_keeps_input_polling_and_port_scanning() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut service = scan_service();
        service.inputs[0] = Some(input_device());
        let mut host = ScanHost::new();
        let mut network = Some(MockNetwork {
            up: false,
            received: 0,
        });
        let mut stack = MockStack {
            link: Link::Missing,
            received: 0,
        };
        let mut state = RoundState::new();
        for step in 1..=3 {
            round(
                Some(&mut host),
                &mut service,
                &mut network,
                &mut stack,
                &mut state,
                step * 1000,
            )
            .unwrap();
            assert!(network.is_some());
        }
        assert!(host.interrupt_reads > 0);
        assert!(host.reads > 0);
        assert!(service.discovery.is_some());
    }

    struct PoisonHost {
        failed: bool,
    }

    impl Host for PoisonHost {
        fn control(&mut self, _: u8, _: Setup, _: &mut [u8]) -> Result<usize, Error> {
            Ok(0)
        }
        fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
            Ok(0)
        }
        fn interrupt_in(
            &mut self,
            _: Route,
            _: u8,
            _: u8,
            _: usize,
            _: &mut [u8],
        ) -> Result<usize, Error> {
            Err(Error::Transfer)
        }
        fn delay_us(&mut self, _: u32) -> Result<(), Error> {
            Ok(())
        }
        fn controller_failed(&self) -> bool {
            self.failed
        }
    }

    #[test]
    fn poisoned_second_port_is_quarantined_across_restart() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut host = PoisonHost { failed: true };
        let mut service = Service::new();
        service.inputs[0] = Some(input_device());
        let mut network = Some(MockNetwork {
            up: true,
            received: 0,
        });
        let mut stack = MockStack {
            link: Link::Missing,
            received: 0,
        };
        let mut state = RoundState::new();
        state.active = true;
        assert_eq!(
            round(
                Some(&mut host),
                &mut service,
                &mut network,
                &mut stack,
                &mut state,
                1000
            ),
            Err(Error::Transfer)
        );
        assert!(service.quarantined(2));
        assert!(network.is_some());
        service.controller_restart();
        assert!(service.quarantined(2));
        host.failed = false;
        round(
            Some(&mut host),
            &mut service,
            &mut network,
            &mut stack,
            &mut state,
            2000,
        )
        .unwrap();
        assert!(network.as_ref().unwrap().received > 0);
        assert!(service.quarantined(2));
        service.port_changed(2);
        assert!(!service.quarantined(2));
    }

    #[test]
    fn serial_round_works_without_a_controller() {
        let mut service = Service::new();
        let mut network = Some(MockNetwork {
            up: true,
            received: 0,
        });
        let mut stack = MockStack {
            link: mantos_core::net::stack::Link::Missing,
            received: 0,
        };
        let mut state = RoundState::new();
        round::<Fake, MockNetwork, MockStack>(
            None,
            &mut service,
            &mut network,
            &mut stack,
            &mut state,
            1000,
        )
        .unwrap();
        assert_eq!(stack.link, mantos_core::net::stack::Link::Up);
        assert!(stack.received > 0);
    }

    #[test]
    fn unplug_and_replug_release_and_accept_keys() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut host = Fake {
            report: [0, 0, 4, 0, 0, 0, 0, 0],
            report_len: 8,
            disconnected: false,
            stuck: false,
            delays: Vec::new(),
        };
        let mut service = Service::new();
        service.inputs[0] = Some(input_device());
        service.poll(&mut host, 0).unwrap();
        assert_eq!(input::read_key(), Some(0x1e));
        service.remove(2);
        assert_eq!(input::read_key(), Some(0x9e));
        service.inputs[0] = Some(input_device());
        service.poll(&mut host, 10).unwrap();
        assert_eq!(input::read_key(), Some(0x1e));
    }

    #[test]
    fn stuck_keyboard_does_not_stop_frames() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        input::reset();
        let mut host = Fake {
            report: [0; 8],
            report_len: 0,
            disconnected: false,
            stuck: true,
            delays: Vec::new(),
        };
        let mut service = Service::new();
        service.inputs[0] = Some(input_device());
        let mut network = Some(MockNetwork {
            up: true,
            received: 0,
        });
        let mut stack = MockStack {
            link: mantos_core::net::stack::Link::Missing,
            received: 0,
        };
        let mut state = RoundState::new();
        for index in 0..9 {
            round(
                Some(&mut host),
                &mut service,
                &mut network,
                &mut stack,
                &mut state,
                1000 + index * 100,
            )
            .unwrap();
        }
        assert!(service.inputs[0].is_none());
        assert!(network.as_ref().unwrap().received > 0);
        assert!(stack.received > 0);
    }

    #[test]
    fn an_adapter_without_a_link_is_kept_and_not_started_again() {
        let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
        let mut service = Service::new();
        let mut network = Some(MockNetwork {
            up: false,
            received: 0,
        });
        let mut stack = MockStack {
            link: Link::Missing,
            received: 0,
        };
        let mut state = RoundState::new();
        for step in 1..=100 {
            round(
                None::<&mut Fake>,
                &mut service,
                &mut network,
                &mut stack,
                &mut state,
                step * 100,
            )
            .unwrap();
            assert_eq!(stack.link, Link::Down);
        }
        network.as_mut().unwrap().up = true;
        round(
            None::<&mut Fake>,
            &mut service,
            &mut network,
            &mut stack,
            &mut state,
            10_100,
        )
        .unwrap();
        assert_eq!(stack.link, Link::Up);
        assert!(stack.received > 0);
    }
}
