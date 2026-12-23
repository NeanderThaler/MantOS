//! USB HID class support for ARM boot keyboards and mice.

use mantos_core::hid::{
    BootKeyboard, HidConfiguration, HidError, HidInterface, KeyEvent, KeyEvents, MouseEvent,
    MAX_KEY_EVENTS,
};

use crate::usb::{Error, Host, Route, Setup, Speed};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputEvents {
    events: [InputEvent; MAX_KEY_EVENTS + 1],
    len: usize,
}

impl InputEvents {
    const EMPTY: Self = Self {
        events: [InputEvent::Key(KeyEvent::new(0, false, false)); MAX_KEY_EVENTS + 1],
        len: 0,
    };

    pub fn as_slice(&self) -> &[InputEvent] {
        &self.events[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push(&mut self, event: InputEvent) {
        if self.len < self.events.len() {
            self.events[self.len] = event;
            self.len += 1;
        }
    }

    fn push_keys(&mut self, events: KeyEvents) {
        for event in events.as_slice() {
            self.push(InputEvent::Key(*event));
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Keyboard,
    Mouse,
}

pub struct HidDevice {
    route: Route,
    address: u8,
    interface: u8,
    endpoint: u8,
    max_packet_size: usize,
    kind: Kind,
    keyboard: BootKeyboard,
    mouse: MouseEvent,
    initialize_stage: u8,
}

impl HidDevice {
    pub fn new(address: u8, configuration: HidConfiguration) -> Result<Self, HidError> {
        Self::with_route(Route::direct(Speed::High), address, configuration)
    }

    pub fn with_route(
        route: Route,
        address: u8,
        configuration: HidConfiguration,
    ) -> Result<Self, HidError> {
        let kind = match (configuration.hid, configuration.protocol) {
            (HidInterface::Keyboard, 1) => Kind::Keyboard,
            (HidInterface::Mouse, 2) => Kind::Mouse,
            _ => return Err(HidError::Unsupported),
        };
        if configuration.input.direction_in == false
            || configuration.input.max_packet_size == 0
            || configuration.input.max_packet_size > 64
            || (route.speed == Speed::Low && configuration.input.max_packet_size > 8)
        {
            return Err(HidError::InvalidDescriptor);
        }
        Ok(Self {
            route,
            address,
            interface: configuration.interface,
            endpoint: configuration.input.number,
            max_packet_size: usize::from(configuration.input.max_packet_size),
            kind,
            keyboard: BootKeyboard::new(),
            mouse: MouseEvent::EMPTY,
            initialize_stage: 0,
        })
    }

    /// Performs at most one of the two HID initialization requests.
    pub fn initialize_step(&mut self, host: &mut impl Host) -> Result<bool, Error> {
        let request = match self.initialize_stage {
            0 => 0x0a,
            1 => 0x0b,
            _ => return Ok(true),
        };
        class_request(host, self.route, self.address, self.interface, request)?;
        self.initialize_stage += 1;
        Ok(self.initialize_stage == 2)
    }

    /// Selects the HID boot protocol and reports input only when it changes.
    pub fn initialize(&mut self, host: &mut impl Host) -> Result<(), Error> {
        while !self.initialize_step(host)? {}
        Ok(())
    }

    /// Polls one interrupt-IN report. A zero-length/NAK poll returns `Ok(None)`.
    pub fn poll(
        &mut self,
        host: &mut impl Host,
        buffer: &mut [u8],
        now_ms: u64,
    ) -> Result<Option<InputEvents>, Error> {
        if buffer.len() < self.max_packet_size {
            return Err(Error::Buffer);
        }
        let count = host.interrupt_in(
            self.route,
            self.address,
            self.endpoint,
            self.max_packet_size,
            &mut buffer[..self.max_packet_size],
        )?;
        if count == 0 {
            return Ok(None);
        }
        if count > buffer.len() {
            return Err(Error::Buffer);
        }
        if matches!(self.kind, Kind::Keyboard) {
            crate::usb_diagnosis::with_log(|log| log.keyboard(now_ms, &buffer[..count]));
        }
        self.decode_report(&buffer[..count], now_ms)
            .map(Some)
            .map_err(hid_error)
    }

    /// Decodes a report at a millisecond timestamp without touching a host controller.
    pub fn decode_report(&mut self, report: &[u8], now_ms: u64) -> Result<InputEvents, HidError> {
        let mut events = InputEvents::EMPTY;
        match self.kind {
            Kind::Keyboard => events.push_keys(self.keyboard.decode(report, now_ms)?),
            Kind::Mouse => {
                self.mouse = MouseEvent::from_boot_report(report)?;
                events.push(InputEvent::Mouse(self.mouse));
            }
        }
        Ok(events)
    }

    pub fn repeat(&mut self, now_ms: u64) -> InputEvents {
        let mut events = InputEvents::EMPTY;
        if matches!(self.kind, Kind::Keyboard) {
            events.push_keys(self.keyboard.repeat(now_ms));
        }
        events
    }

    /// Releases held keys when a keyboard is disconnected.
    pub fn disconnect(&mut self) -> InputEvents {
        let mut events = InputEvents::EMPTY;
        match self.kind {
            Kind::Keyboard => events.push_keys(self.keyboard.release_all()),
            Kind::Mouse => {
                if self.mouse.left || self.mouse.right || self.mouse.middle {
                    self.mouse.left = false;
                    self.mouse.right = false;
                    self.mouse.middle = false;
                    self.mouse.dx = 0;
                    self.mouse.dy = 0;
                    events.push(InputEvent::Mouse(self.mouse));
                }
            }
        }
        events
    }
}

fn class_request(
    host: &mut impl Host,
    route: Route,
    address: u8,
    interface: u8,
    request: u8,
) -> Result<(), Error> {
    let setup = Setup {
        request_type: 0x21,
        request,
        value: 0,
        index: u16::from(interface),
    };
    let actual = if route.hub_address == 0 {
        host.control(address, setup, &mut [])?
    } else {
        host.routed_control(route, address, setup, &mut [])?
    };
    if actual != 0 {
        return Err(Error::Transfer);
    }
    Ok(())
}

fn hid_error(error: HidError) -> Error {
    match error {
        HidError::Unsupported => Error::Unsupported,
        HidError::InvalidReport | HidError::InvalidDescriptor => Error::Descriptor,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::dwc::engine::{self, Command, PacketIo, PacketResult, DATA1};
    use crate::dwc::split::HCSPLT_COMPSPLT;
    use std::vec::Vec;

    fn configuration(interface: HidInterface) -> HidConfiguration {
        HidConfiguration {
            configuration: 1,
            interface: 0,
            alternate: 0,
            hid: interface,
            protocol: match interface {
                HidInterface::Keyboard => 1,
                HidInterface::Mouse => 2,
            },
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

    fn keyboard_report(modifiers: u8, keys: [u8; 6]) -> [u8; 8] {
        let mut report = [0; 8];
        report[0] = modifiers;
        report[2..].copy_from_slice(&keys);
        report
    }

    #[test]
    fn keyboard_reports_become_shared_key_events() {
        let mut device = HidDevice::new(2, configuration(HidInterface::Keyboard)).unwrap();
        let events = device
            .decode_report(&keyboard_report(0x02, [0x04, 0, 0, 0, 0, 0]), 1000)
            .unwrap();
        assert_eq!(events.len(), 2);
        assert!(matches!(events.as_slice()[0], InputEvent::Key(_)));
        let released = device
            .decode_report(&keyboard_report(0, [0; 6]), 1001)
            .unwrap();
        assert_eq!(released.len(), 2);
        assert!(device.disconnect().is_empty());
    }

    #[test]
    fn mouse_reports_become_shared_mouse_events() {
        let mut device = HidDevice::new(3, configuration(HidInterface::Mouse)).unwrap();
        let events = device.decode_report(&[1, 5, 0xff], 1000).unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events.as_slice()[0],
            InputEvent::Mouse(MouseEvent {
                dx: 5,
                dy: 1,
                left: true,
                ..
            })
        ));
    }

    #[test]
    fn disconnect_releases_held_keys() {
        let mut device = HidDevice::new(2, configuration(HidInterface::Keyboard)).unwrap();
        device
            .decode_report(&keyboard_report(0, [0x04, 0, 0, 0, 0, 0]), 1000)
            .unwrap();
        assert_eq!(device.disconnect().len(), 1);
        assert!(device.disconnect().is_empty());
    }

    #[test]
    fn disconnect_releases_a_held_mouse_button() {
        let mut device = HidDevice::new(3, configuration(HidInterface::Mouse)).unwrap();
        device.decode_report(&[1, 0, 0], 1000).unwrap();
        let events = device.disconnect();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events.as_slice()[0],
            InputEvent::Mouse(MouseEvent {
                left: false,
                dx: 0,
                dy: 0,
                ..
            })
        ));
        assert!(device.disconnect().is_empty());
    }

    struct FakeHost {
        requests: usize,
        route: Route,
        address: u8,
        report: [u8; 8],
        report_len: usize,
        disconnected: bool,
        delays: Vec<PacketResult>,
        packets: Vec<Command>,
    }

    impl FakeHost {
        fn new(route: Route, address: u8) -> Self {
            Self {
                requests: 0,
                route,
                address,
                report: [0; 8],
                report_len: 0,
                disconnected: false,
                delays: Vec::new(),
                packets: Vec::new(),
            }
        }
    }

    impl PacketIo for FakeHost {
        fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
            self.packets.push(command);
            assert_eq!(((command.hcchar >> 22) & 0x7f) as u8, self.address);
            if self.disconnected {
                return Err(Error::Disconnected);
            }
            if !self.delays.is_empty() {
                return Ok(self.delays.remove(0));
            }
            let endpoint = ((command.hcchar >> 11) & 0x0f) as u8;
            if endpoint == 0 || (command.route.is_split() && command.hcsplt & HCSPLT_COMPSPLT == 0)
            {
                return Ok(PacketResult::Ack);
            }
            let count = self.report_len.min(data.len());
            data[..count].copy_from_slice(&self.report[..count]);
            Ok(PacketResult::Complete(count))
        }
    }

    impl Host for FakeHost {
        fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
            assert_eq!(address, 2);
            assert_eq!(setup.request_type, 0x21);
            assert_eq!(setup.index, 0);
            assert!(matches!(setup.request, 0x0a | 0x0b));
            self.requests += 1;
            Ok(data.len())
        }

        fn bulk_out(&mut self, _: crate::usb::Device, _: &[u8]) -> Result<(), Error> {
            unreachable!()
        }

        fn bulk_in(&mut self, _: crate::usb::Device, _: &mut [u8]) -> Result<usize, Error> {
            unreachable!()
        }

        fn root_route(&mut self) -> Result<Route, Error> {
            Ok(self.route)
        }

        fn interrupt_in(
            &mut self,
            route: Route,
            address: u8,
            endpoint: u8,
            max_packet_size: usize,
            data: &mut [u8],
        ) -> Result<usize, Error> {
            engine::run(
                route,
                address,
                endpoint,
                3,
                max_packet_size,
                DATA1,
                true,
                data,
                true,
                self,
            )
        }

        fn delay_us(&mut self, _: u32) -> Result<(), Error> {
            Ok(())
        }
    }

    #[test]
    fn initialization_selects_boot_protocol_and_change_only_reports() {
        let mut device = HidDevice::new(2, configuration(HidInterface::Keyboard)).unwrap();
        let mut host = FakeHost::new(Route::direct(Speed::High), 2);
        device.initialize(&mut host).unwrap();
        assert_eq!(host.requests, 2);
    }

    fn split_keyboard() -> (HidDevice, FakeHost) {
        let route = Route::via_hub(1, 2, Speed::Low, 8);
        let device =
            HidDevice::with_route(route, 2, configuration(HidInterface::Keyboard)).unwrap();
        let mut host = FakeHost::new(route, 2);
        host.report = keyboard_report(0, [0x04, 0, 0, 0, 0, 0]);
        host.report_len = 8;
        (device, host)
    }

    #[test]
    fn hub_poll_handles_delayed_nak_and_report() {
        let (mut device, mut host) = split_keyboard();
        host.delays.push(PacketResult::Nak);
        assert!(device.poll(&mut host, &mut [0; 8], 1000).unwrap().is_none());
        let events = device.poll(&mut host, &mut [0; 8], 1000).unwrap().unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(events.as_slice()[0], InputEvent::Key(_)));
        assert_eq!(host.packets.len(), 3);
        assert!(host.packets.iter().all(|packet| packet.route.is_split()));
    }

    #[test]
    fn hub_poll_handles_delayed_nyet_and_next_report() {
        let (mut device, mut host) = split_keyboard();
        host.delays.extend([PacketResult::Ack, PacketResult::Nyet]);
        assert!(device.poll(&mut host, &mut [0; 8], 1000).unwrap().is_none());
        let events = device.poll(&mut host, &mut [0; 8], 1000).unwrap().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(host.packets.len(), 4);
        assert!(host.packets[1].hcsplt & HCSPLT_COMPSPLT != 0);
        assert!(host.packets[2].hcsplt & HCSPLT_COMPSPLT == 0);
    }

    #[test]
    fn disconnected_poll_can_release_held_keys() {
        let (mut device, mut host) = split_keyboard();
        device.decode_report(&host.report, 1000).unwrap();
        host.disconnected = true;
        assert_eq!(
            device.poll(&mut host, &mut [0; 8], 1000),
            Err(Error::Disconnected)
        );
        let events = device.disconnect();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events.as_slice()[0],
            InputEvent::Key(KeyEvent {
                scancode: 0x1e,
                extended: false,
                pressed: false,
            })
        ));
    }
}
