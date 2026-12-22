//! Allocation-free hub-port and boot-HID service used by the USB thread.

use mantos_core::hid::HidConfiguration;

use crate::discovery::{enumerate_hub_port, port_connected, read_hub, DeviceInfo, HubInfo};
use crate::hid::{HidDevice, InputEvents};
use crate::input;
use crate::usb::{Error, Host, LinkState, Route};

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
        })
    }

    pub fn poll(
        &mut self,
        host: &mut impl Host,
        buffer: &mut [u8],
        now_ms: u64,
    ) -> Result<(), Error> {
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
pub const SCAN_MS: u64 = 1000;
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
    fn activate<H: Host>(&mut self, host: Option<&mut H>) -> Result<LinkState, Error>;
}

pub trait RoundStack {
    fn set_link(&mut self, link: mantos_core::net::stack::Link);
    fn receive_frame(&mut self, frame: &[u8]);
    fn take_frame(
        &mut self,
        buffer: &mut [u8; mantos_core::net::stack::MAX_FRAME],
    ) -> Option<usize>;
    fn poll(&mut self);
}

pub struct RoundState {
    pub last_scan_ms: u64,
    pub last_link_ms: u64,
    pub errors: u32,
    pub active: bool,
    pub negotiating: bool,
    pub retry_pending: bool,
    pub link: mantos_core::net::stack::Link,
    pub mac: Option<[u8; 6]>,
}

impl RoundState {
    pub const fn new() -> Self {
        Self {
            last_scan_ms: 0,
            last_link_ms: 0,
            errors: 0,
            active: false,
            negotiating: false,
            retry_pending: false,
            link: mantos_core::net::stack::Link::Missing,
            mac: None,
        }
    }

    pub fn with_mac(mut self, mac: Option<[u8; 6]>) -> Self {
        self.mac = mac;
        self
    }
}

fn network_error(state: &mut RoundState) -> bool {
    state.errors += 1;
    if state.errors > MAX_NETWORK_ERRORS {
        state.retry_pending = true;
        state.link = mantos_core::net::stack::Link::Down;
        state.active = false;
        state.negotiating = false;
        true
    } else {
        false
    }
}

/// One bounded round, independent of the controller implementation.
pub fn round<H: Host, N: NetworkIo, S: RoundStack>(
    mut host: Option<&mut H>,
    service: &mut Service,
    network: &mut Option<N>,
    stack: &mut S,
    state: &mut RoundState,
    now_ms: u64,
) -> Result<(), Error> {
    static mut FRAME: [u8; mantos_core::net::stack::MAX_FRAME + 4] =
        [0; mantos_core::net::stack::MAX_FRAME + 4];
    static mut OUTGOING: [u8; mantos_core::net::stack::MAX_FRAME] =
        [0; mantos_core::net::stack::MAX_FRAME];
    let (frame, outgoing) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(FRAME),
            &mut *core::ptr::addr_of_mut!(OUTGOING),
        )
    };
    if let Some(host) = host.as_deref_mut() {
        service.poll(host, now_ms);
    }
    if now_ms >= state.last_scan_ms + SCAN_MS {
        state.last_scan_ms = now_ms;
        if let Some(host) = host.as_deref_mut() {
            service.check_hub(host)?;
            service.scan(host)?;
        }
    }

    let mut drop_network = false;
    if network.is_some() {
        state.retry_pending = false;
    }
    if let Some(adapter) = network.as_mut() {
        let check_ms = if state.negotiating {
            NEGOTIATION_CHECK_MS
        } else {
            LINK_CHECK_MS
        };
        if now_ms >= state.last_link_ms + check_ms {
            state.last_link_ms = now_ms;
            match adapter.activate(host.as_deref_mut()) {
                Ok(LinkState::Up) => {
                    state.active = true;
                    state.negotiating = false;
                    state.errors = 0;
                    state.link = mantos_core::net::stack::Link::Up;
                }
                Ok(LinkState::Negotiating) => {
                    state.active = false;
                    state.negotiating = true;
                    state.link = mantos_core::net::stack::Link::Down;
                }
                Ok(LinkState::Down) | Err(_) => {
                    state.active = false;
                    state.negotiating = false;
                    state.link = mantos_core::net::stack::Link::Down;
                    drop_network = true;
                }
            }
        }
    } else {
        state.link = if state.retry_pending {
            mantos_core::net::stack::Link::Down
        } else {
            mantos_core::net::stack::Link::Missing
        };
        state.active = false;
        state.negotiating = false;
    }
    if drop_network {
        *network = None;
        state.retry_pending = true;
        state.last_link_ms = now_ms;
    }
    stack.set_link(state.link);

    if state.link == mantos_core::net::stack::Link::Up {
        if let Some(adapter) = network.as_mut() {
            let mut failed = false;
            for _ in 0..BURST {
                match adapter.receive(host.as_deref_mut(), frame) {
                    Ok(Some(length)) => {
                        state.errors = 0;
                        stack.receive_frame(&frame[..length]);
                    }
                    Ok(None) => break,
                    Err(_) => {
                        if network_error(state) {
                            failed = true;
                            break;
                        }
                    }
                }
            }
            if !failed {
                while let Some(length) = stack.take_frame(outgoing) {
                    if adapter
                        .transmit(host.as_deref_mut(), &outgoing[..length])
                        .is_err()
                        && network_error(state)
                    {
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                *network = None;
                state.last_link_ms = now_ms;
            }
        }
    } else {
        while stack.take_frame(outgoing).is_some() {}
    }
    stack.poll();
    Ok(())
}

pub struct Service {
    hub: Option<HubInfo>,
    inputs: [Option<InputDevice>; MAX_INPUTS],
    ports: [u8; 6],
    attempts: [u8; 6],
    first_port: u8,
}

impl Service {
    pub const fn new() -> Self {
        Self {
            hub: None,
            inputs: [None, None, None, None],
            ports: [EMPTY; 6],
            attempts: [0; 6],
            first_port: 2,
        }
    }

    pub fn hub(&self) -> Option<HubInfo> {
        self.hub
    }

    pub fn attach_hub(&mut self, hub: HubInfo, first_port: u8) {
        self.hub = Some(hub);
        self.first_port = first_port;
    }

    pub fn attach_direct(&mut self, host: &mut impl Host, info: &DeviceInfo) -> Result<(), Error> {
        self.register(host, info, 0)
    }

    fn register(&mut self, host: &mut impl Host, info: &DeviceInfo, port: u8) -> Result<(), Error> {
        let Some(configuration) = (0..info.hid.len()).find_map(|index| info.hid.get(index)) else {
            return Ok(());
        };
        let slot = self
            .inputs
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(Error::Buffer)?;
        let mut device = InputDevice::new(info, port, configuration)?;
        device.device.initialize(host)?;
        *slot = Some(device);
        Ok(())
    }

    /// Checks the hub itself. A downstream port error is local to that port.
    pub fn check_hub(&mut self, host: &mut impl Host) -> Result<(), Error> {
        let Some(hub) = self.hub else {
            return Ok(());
        };
        read_hub(host, hub.address).map(|_| ())
    }

    /// Scans downstream ports without restarting the other USB functions.
    pub fn scan(&mut self, host: &mut impl Host) -> Result<(), Error> {
        let Some(hub) = self.hub else {
            return Ok(());
        };
        for port in self.first_port..=hub.ports.min(5) {
            let index = usize::from(port);
            let state = match port_connected(host, &hub, port) {
                Ok(state) => state,
                Err(_) => {
                    self.remove(port);
                    if self.ports[index] != FAILED {
                        self.ports[index] = EMPTY;
                    }
                    continue;
                }
            };
            if state.changed {
                self.port_changed(port);
            }
            if !state.connected {
                self.port_changed(port);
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
                continue;
            }
            let address = port + 2;
            match enumerate_hub_port(host, &hub, port, address) {
                Ok(Some(info)) => {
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
                            Err(_) => self.enumeration_failed(index),
                        }
                    }
                }
                Ok(None) => self.enumeration_failed(index),
                Err(_) => self.enumeration_failed(index),
            }
        }
        Ok(())
    }

    fn port_changed(&mut self, port: u8) {
        self.remove(port);
        let index = usize::from(port);
        self.ports[index] = EMPTY;
        self.attempts[index] = 0;
    }

    fn enumeration_failed(&mut self, index: usize) {
        self.attempts[index] = self.attempts[index].saturating_add(1);
        self.ports[index] = if self.attempts[index] >= MAX_ENUMERATION_TRIES {
            FAILED
        } else {
            EMPTY
        };
    }

    /// Polls each due input once. Device errors never escape to the network.
    pub fn poll(&mut self, host: &mut impl Host, now_ms: u64) {
        let mut report = [0u8; 64];
        for slot in &mut self.inputs {
            let Some(device) = slot.as_mut() else {
                continue;
            };
            if now_ms < device.next_poll_ms {
                continue;
            }
            let result = device.poll(host, &mut report, now_ms);
            let remove = matches!(result, Err(Error::Disconnected)) || device.errors >= MAX_ERRORS;
            if remove {
                let port = device.port;
                *slot = None;
                if port != 0 {
                    self.ports[usize::from(port)] = EMPTY;
                    self.attempts[usize::from(port)] = 0;
                }
            }
        }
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

        fn activate<H: Host>(&mut self, _: Option<&mut H>) -> Result<LinkState, Error> {
            Ok(if self.up {
                LinkState::Up
            } else {
                LinkState::Down
            })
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
        assert!(network.is_none());
        assert_eq!(input::read_key(), Some(0x1e));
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
}
