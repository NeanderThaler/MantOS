//! Allocation-free hub-port and boot-HID service used by the USB thread.

use mantos_core::hid::HidConfiguration;
use mantos_core::net::stack::{Link, MAX_FRAME};

use crate::discovery::{DeviceInfo, HubInfo};
use crate::hid::{HidDevice, InputEvents};
use crate::input;
use crate::usb::{Device, Error, Host, Route};

pub const MAX_INPUTS: usize = 4;

const EMPTY: u8 = 0;
const IGNORED: u8 = 1;
const PRESENT: u8 = 2;
const FAILED: u8 = 3;
const MAX_ERRORS: u32 = 8;
const MAX_ENUMERATION_TRIES: u8 = 3;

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
                    self.next_poll_ms = now_ms + 1;
                    return Ok(());
                }
                Ok(false) => {
                    self.next_poll_ms = now_ms + 1;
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
        consume(self.device.repeat(now_ms));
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
    ms.max(1)
}

fn consume(events: InputEvents) {
    for event in events.as_slice() {
        input::push(*event);
    }
}

pub const BURST: usize = 16;
pub const LINK_CHECK_MS: u64 = 1000;
pub const NEGOTIATION_CHECK_MS: u64 = 100;
pub const NETWORK_RETRY_MS: u64 = 2000;
pub const SCAN_MS: u64 = 10;
pub const MAX_NETWORK_ERRORS: u32 = 8;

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
    fn take_frame(&mut self, buffer: &mut [u8; MAX_FRAME]) -> Option<usize>;
    fn poll(&mut self);
}

/// What the thread remembers between two rounds.
pub struct RoundState {
    pub last_scan_ms: u64,
    pub last_link_ms: u64,
    pub errors: u32,
    /// The cable is connected, and the adapter is ready.
    pub active: bool,
    pub(crate) link: Link,
}

impl RoundState {
    pub const fn new() -> Self {
        Self {
            last_scan_ms: 0,
            last_link_ms: 0,
            errors: 0,
            active: false,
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
    #[cfg(feature = "serial-network")]
    if let Some(host) = host.as_deref_mut() {
        let _ = service.poll(host, now_ms);
        if now_ms >= state.last_scan_ms + SCAN_MS {
            state.last_scan_ms = now_ms;
            let _ = service.scan_step(host);
        }
    }
    if let Some(adapter) = network.as_mut() {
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
        if now_ms >= state.last_scan_ms + SCAN_MS {
            state.last_scan_ms = now_ms;
            service.scan_step(host)?;
        }
    }
    #[cfg(not(feature = "serial-network"))]
    if host.as_ref().is_some_and(|host| host.controller_failed()) {
        return Err(Error::Transfer);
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
    if !state.active {
        // Nothing can be sent now, and it would be outdated later.
        let mut frame = [0; MAX_FRAME];
        while stack.take_frame(&mut frame).is_some() {}
    }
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
        return true;
    }
    let mut frame = [0; MAX_FRAME + 4];
    for _ in 0..BURST {
        match adapter.receive(host.as_deref_mut(), &mut frame) {
            Ok(Some(length)) => {
                state.errors = 0;
                stack.receive_frame(&frame[..length]);
            }
            Ok(None) => break,
            Err(_) if state.has_failed() => return false,
            Err(_) => {}
        }
    }
    let mut frame = [0; MAX_FRAME];
    while let Some(length) = stack.take_frame(&mut frame) {
        let sent = adapter.transmit(host.as_deref_mut(), &frame[..length]);
        if sent.is_err() && state.has_failed() {
            return false;
        }
    }
    true
}

pub struct Service {
    hub: Option<HubInfo>,
    network: Option<Device>,
    inputs: [Option<InputDevice>; MAX_INPUTS],
    ports: [u8; 6],
    attempts: [u8; 6],
    first_port: u8,
    discovery: [Option<crate::discovery::PortDiscovery>; 6],
    quarantine: u32,
    scan_port: u8,
}

impl Service {
    pub const fn new() -> Self {
        Self {
            hub: None,
            network: None,
            inputs: [None, None, None, None],
            ports: [EMPTY; 6],
            attempts: [0; 6],
            first_port: 2,
            discovery: [None, None, None, None, None, None],
            quarantine: 0,
            scan_port: 2,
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

    /// Drops per-controller state but keeps the quarantine set across restarts.
    pub fn controller_restart(&mut self) {
        self.hub = None;
        self.network = None;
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
        self.discovery = [None, None, None, None, None, None];
        self.attempts = [0; 6];
        self.first_port = 2;
        self.scan_port = 2;
    }

    pub fn attach_hub(&mut self, hub: HubInfo, first_port: u8) {
        self.hub = Some(hub);
        self.first_port = first_port;
        self.scan_port = first_port;
        self.discovery = [None, None, None, None, None, None];
    }

    pub fn attach_direct(&mut self, host: &mut impl Host, info: &DeviceInfo) -> Result<(), Error> {
        self.register(host, info, 0)
    }

    fn register(&mut self, _host: &mut impl Host, info: &DeviceInfo, port: u8) -> Result<(), Error> {
        let Some(configuration) = (0..info.hid.len()).find_map(|index| info.hid.get(index)) else {
            return Ok(());
        };
        let slot = self
            .inputs
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(Error::Buffer)?;
        let mut device = InputDevice::new(info, port, configuration)?;
        device.ready = false;
        *slot = Some(device);
        Ok(())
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
        self.discovery[index] = None;
        self.remove(port);
    }

    fn port_changed(&mut self, port: u8) {
        self.remove(port);
        let index = usize::from(port);
        self.quarantine &= !(1 << port);
        self.ports[index] = EMPTY;
        self.attempts[index] = 0;
        self.discovery[index] = None;
    }

    fn enumeration_failed(&mut self, index: usize) {
        self.attempts[index] = self.attempts[index].saturating_add(1);
        self.ports[index] = if self.attempts[index] >= MAX_ENUMERATION_TRIES {
            FAILED
        } else {
            EMPTY
        };
    }

    fn scan_error(&mut self, host: &impl Host, port: u8, error: Error) -> Result<(), Error> {
        if self.quarantined(port) {
            return Ok(());
        }
        if error == Error::Disconnected {
            self.port_changed(port);
        } else {
            self.enumeration_failed(usize::from(port));
        }
        let _ = host;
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
        if matches!(error, Error::Timeout | Error::Transfer) {
            self.quarantine(port);
            return Err(error);
        }
        self.scan_error(host, port, error)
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
        // At most one port operation is allowed between network rounds.
        for _ in 0..1 {
            let port = self.scan_port;
            let index = usize::from(port);
            if port > last {
                self.scan_port = self.first_port;
                return Ok(false);
            }
            if self.quarantined(port) {
                match crate::discovery::port_connection_state(host, &hub, port) {
                    Ok(state) if !state.connected || state.changed => self.port_changed(port),
                    Ok(_) => {}
                    Err(error) => {
                        let _ = error;
                        self.scan_port += 1;
                        continue;
                    }
                }
                self.scan_port += 1;
                continue;
            }
            if self.ports[index] == FAILED
                || self.ports[index] == IGNORED
                || self.ports[index] == PRESENT
                || self
                    .inputs
                    .iter()
                    .any(|slot| slot.as_ref().is_some_and(|input| input.port == port))
            {
                self.scan_port += 1;
                continue;
            }
            if self.discovery[index].is_none() {
                let state = match crate::discovery::port_connection_state(host, &hub, port) {
                    Ok(state) => state,
                    Err(error) => {
                        self.status_error(host, port, error)?;
                        self.scan_port += 1;
                        continue;
                    }
                };
                if state.changed || !state.connected {
                    self.port_changed(port);
                    self.scan_port += 1;
                    continue;
                }
                self.discovery[index] =
                    Some(crate::discovery::PortDiscovery::new(hub, port, port + 2)?);
                return Ok(true);
            }
            let stage = self.discovery[index].as_ref().unwrap().stage_name();
            let result = self.discovery[index].as_mut().unwrap().step(host);
            match result {
                Ok(crate::discovery::PortStep::Pending) => return Ok(true),
                Ok(crate::discovery::PortStep::Empty) => {
                    self.discovery[index] = None;
                    self.ports[index] = EMPTY;
                    self.scan_port += 1;
                    return Ok(true);
                }
                Ok(crate::discovery::PortStep::Device(info)) => {
                    self.discovery[index] = None;
                    if info.hid.is_empty() {
                        self.ports[index] = IGNORED;
                        self.attempts[index] = 0;
                    } else {
                        match self.register(host, &info, port) {
                            Ok(()) => {
                                self.ports[index] = PRESENT;
                                self.attempts[index] = 0;
                            }
                            Err(Error::Buffer) => {
                                self.ports[index] = IGNORED;
                                self.attempts[index] = 0;
                            }
                            Err(error) => self.scan_error(host, port, error)?,
                        }
                    }
                    self.scan_port += 1;
                    return Ok(true);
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
                    self.scan_error(host, port, error)?;
                    self.discovery[index] = None;
                    self.scan_port += 1;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Polls each due input once. Device errors never escape to the network.
    pub fn poll(&mut self, host: &mut impl Host, now_ms: u64) -> Result<(), Error> {
        let mut report = [0u8; 64];
        for slot in &mut self.inputs {
            let Some(device) = slot.as_mut() else {
                continue;
            };
            if now_ms < device.next_poll_ms {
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

        fn take_frame(
            &mut self,
            _: &mut [u8; mantos_core::net::stack::MAX_FRAME],
        ) -> Option<usize> {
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
        service.poll(&mut host, 0);
        assert_eq!(input::read_key(), Some(0x1e));
        service.remove(2);
        assert_eq!(input::read_key(), Some(0x9e));
        service.inputs[0] = Some(input_device());
        service.poll(&mut host, 10);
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
