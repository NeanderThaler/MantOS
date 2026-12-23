//! A model of the keyboard of the board behind its hub, for tests: a low-speed device
//! with two interfaces on port 2 of a high-speed hub whose ports start without power.
//! Everything above the registers of the controller is the real code.

extern crate std;

use super::*;
use crate::discovery::{
    HUB_FEATURE_POWER, HUB_FEATURE_RESET, HUB_PORT_CONNECTION, HUB_PORT_ENABLE,
    HUB_PORT_LOW_SPEED, HUB_PORT_POWER, HUB_PORT_RESET,
};
use crate::dwc::engine::{self, Command, PacketIo, PacketResult, DATA1, SETUP};
use crate::dwc::split::{HCCHAR_LSPDDEV, HCSPLT_COMPSPLT};
use crate::usb::{Setup, Speed};
use std::collections::VecDeque;
use std::vec::Vec;

const DEVICE: [u8; 18] = [18, 1, 0x10, 1, 0, 0, 0, 8, 0x6d, 4, 0x1f, 0xc3, 0, 1, 1, 2, 0, 1];
const CONFIGURATION: [u8; 59] = [
    9, 2, 59, 0, 2, 1, 0, 0xa0, 45, // configuration
    9, 4, 0, 0, 1, 3, 1, 1, 0, 9, 0x21, 0x10, 1, 0, 1, 0x22, 65, 0, 7, 5, 0x81, 3, 8, 0, 10,
    9, 4, 1, 0, 1, 3, 0, 0, 0, 9, 0x21, 0x10, 1, 0, 1, 0x22, 160, 0, 7, 5, 0x82, 3, 4, 0, 10,
];
const PORT: u16 = 2;

struct Board {
    now_us: u64,
    // The port of the hub.
    powered_at: Option<u64>,
    reset_at: Option<u64>,
    status: u16,
    changes: u16,
    // The keyboard.
    address: u8,
    configured: bool,
    boot_protocol: bool,
    setup: [u8; 8],
    sent: usize,
    control_toggle: u32,
    report_toggle: u32,
    reports: VecDeque<[u8; 8]>,
    /// How often each stage of a control transfer is refused before it works.
    naks: usize,
    naks_left: usize,
    // The hub between the fast and the slow side.
    waiting: Option<(Command, Vec<u8>)>,
    nyets_left: usize,
    // What the controller remembers between reports.
    host_toggle: u32,
}

impl Board {
    fn new(naks: usize) -> Self {
        Self {
            now_us: 0,
            powered_at: None,
            reset_at: None,
            status: 0,
            changes: 0,
            address: 0,
            configured: false,
            boot_protocol: false,
            setup: [0; 8],
            sent: 0,
            control_toggle: 0,
            report_toggle: 0,
            reports: VecDeque::new(),
            naks,
            naks_left: 0,
            waiting: None,
            nyets_left: 0,
            host_toggle: 0,
        }
    }

    fn update_port(&mut self) {
        if self.powered_at.is_some_and(|at| self.now_us >= at + 50_000)
            && self.status & HUB_PORT_CONNECTION == 0
        {
            self.status |= HUB_PORT_CONNECTION | HUB_PORT_LOW_SPEED;
            self.changes |= HUB_PORT_CONNECTION;
        }
        if self.reset_at.is_some_and(|at| self.now_us >= at + 15_000) {
            self.reset_at = None;
            self.status = self.status & !HUB_PORT_RESET | HUB_PORT_ENABLE;
            self.changes |= HUB_PORT_RESET;
            self.address = 0;
            self.configured = false;
            self.boot_protocol = false;
        }
    }

    fn unplug(&mut self) {
        self.powered_at = None;
        self.status = HUB_PORT_POWER;
        self.changes |= HUB_PORT_CONNECTION;
        self.address = 0xff;
    }

    fn plug_in(&mut self) {
        self.powered_at = Some(self.now_us);
    }

    fn hub_request(&mut self, setup: Setup, data: &mut [u8]) -> usize {
        self.update_port();
        let keyboard = setup.index == PORT;
        match (setup.request_type, setup.request, setup.value) {
            (0xa3, 0, 0) => {
                let (status, changes) = if keyboard { (self.status, self.changes) } else { (0, 0) };
                data[..2].copy_from_slice(&status.to_le_bytes());
                data[2..4].copy_from_slice(&changes.to_le_bytes());
                return 4;
            }
            (0x23, 1, change @ 16..=20) if keyboard => self.changes &= !(1 << (change - 16)),
            (0x23, 3, HUB_FEATURE_POWER) if keyboard => {
                self.status |= HUB_PORT_POWER;
                self.powered_at.get_or_insert(self.now_us);
            }
            (0x23, 3, HUB_FEATURE_RESET) if keyboard => {
                assert!(self.status & HUB_PORT_CONNECTION != 0, "reset of an empty port");
                self.status |= HUB_PORT_RESET;
                self.reset_at = Some(self.now_us);
            }
            (0x23, 3, HUB_FEATURE_POWER) => {}
            _ => panic!("the hub does not know {setup:?}"),
        }
        0
    }

    /// One transaction on the slow side.
    fn keyboard(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
        let address = (command.hcchar >> 22 & 0x7f) as u8;
        let endpoint = command.hcchar >> 11 & 15;
        let pid = command.hctsiz & SETUP;
        if self.status & HUB_PORT_ENABLE == 0 || address != self.address {
            return Err(Error::Transfer);
        }
        if endpoint == 1 {
            assert!(self.configured && self.boot_protocol, "polled too early");
            let Some(report) = self.reports.front() else {
                return Ok(PacketResult::Nak);
            };
            assert_eq!(pid, self.report_toggle, "wrong toggle, the report would be dropped");
            data.copy_from_slice(report);
            self.reports.pop_front();
            self.report_toggle ^= DATA1;
            return Ok(PacketResult::Complete(8));
        }
        if pid == SETUP {
            self.setup.copy_from_slice(data);
            self.sent = 0;
            self.control_toggle = DATA1;
            self.naks_left = self.naks;
            return Ok(PacketResult::Complete(0));
        }
        if self.naks_left > 0 {
            self.naks_left -= 1;
            return Ok(PacketResult::Nak);
        }
        let length = usize::from(u16::from_le_bytes([self.setup[6], self.setup[7]]));
        if self.setup[0] & 0x80 != 0 && command.input {
            let source: &[u8] = match (self.setup[1], self.setup[3]) {
                (6, 1) => &DEVICE,
                (6, 2) => &CONFIGURATION,
                _ => return Ok(PacketResult::Stall),
            };
            assert_eq!(pid, self.control_toggle);
            let end = source.len().min(length);
            let count = (end - self.sent).min(8);
            data[..count].copy_from_slice(&source[self.sent..self.sent + count]);
            self.sent += count;
            self.control_toggle ^= DATA1;
            return Ok(PacketResult::Complete(count));
        }
        // The status stage is always DATA1 and empty.
        assert_eq!((pid, data.len()), (DATA1, 0));
        match (self.setup[0], self.setup[1]) {
            (0x80, 6) => {}
            (0, 5) => self.address = self.setup[2],
            (0, 9) => {
                assert_eq!(self.setup[2], 1);
                self.configured = true;
                self.report_toggle = 0;
            }
            (0x21, 0x0a) => {}
            (0x21, 0x0b) => self.boot_protocol = self.setup[2] == 0,
            _ => return Ok(PacketResult::Stall),
        }
        Ok(PacketResult::Complete(0))
    }
}

impl PacketIo for Board {
    fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
        let route = command.route;
        assert!(route.is_split() && route.hub_address == 1 && route.hub_port == 2);
        assert!(command.hcchar & HCCHAR_LSPDDEV != 0, "not marked as a slow device");
        assert_eq!(command.hcchar & 0x7ff, 8, "packets of a slow device have 8 bytes");
        self.now_us += 20;
        if command.hcsplt & HCSPLT_COMPSPLT == 0 {
            self.waiting = Some((command, data.to_vec()));
            self.nyets_left = 2;
            return Ok(PacketResult::Ack);
        }
        if self.nyets_left > 0 {
            self.nyets_left -= 1;
            return Ok(PacketResult::Nyet);
        }
        let (started, mut bytes) = self.waiting.take().expect("complete split without a start");
        assert_eq!((started.hcchar | 1 << 29, started.input), (command.hcchar | 1 << 29, command.input));
        if command.input {
            bytes = data.to_vec();
        }
        let result = self.keyboard(command, &mut bytes);
        if command.input {
            data.copy_from_slice(&bytes);
        }
        result
    }

    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        self.now_us += u64::from(us);
        Ok(())
    }
}

impl Host for Board {
    fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
        assert_eq!(address, 1, "only the hub is fast");
        Ok(self.hub_request(setup, data))
    }

    fn routed_control(
        &mut self,
        route: Route,
        address: u8,
        setup: Setup,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        let result = engine::control(route, address, setup, data, self);
        if result.is_ok() && (setup.request_type, setup.request) == (0, 9) {
            self.host_toggle = 0;
        }
        result
    }

    fn interrupt_in(
        &mut self,
        route: Route,
        address: u8,
        endpoint: u8,
        size: usize,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        let pid = self.host_toggle;
        let count = engine::run(route, address, endpoint, 3, size, pid, true, data, true, self)?;
        if count != 0 {
            self.host_toggle ^= DATA1;
        }
        Ok(count)
    }

    fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
        unreachable!()
    }

    fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
        unreachable!()
    }

    fn root_route(&mut self) -> Result<Route, Error> {
        Ok(Route::direct(Speed::High))
    }

    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        self.now_us += u64::from(us);
        Ok(())
    }
}

fn service() -> Service {
    let mut service = Service::new();
    let hub = HubInfo { address: 1, ports: 5, power_on_to_power_good: 50 };
    service.attach_hub(hub, 2);
    service
}

/// Rounds of the USB thread for some time. Returns the longest one in microseconds.
fn rounds(board: &mut Board, service: &mut Service, milliseconds: u64) -> u64 {
    let end = board.now_us + milliseconds * 1000;
    let mut longest = 0;
    while board.now_us < end {
        let start = board.now_us;
        service.poll(board, start / 1000).unwrap();
        service.scan_step(board).unwrap();
        longest = longest.max(board.now_us - start);
        board.now_us = board.now_us.max(start + 10_000);
    }
    longest
}

fn ready(service: &Service) -> bool {
    service.inputs.iter().flatten().any(|input| input.ready)
}

fn type_and_read(board: &mut Board, service: &mut Service, keys: &[u8]) -> Vec<u8> {
    for &key in keys {
        board.reports.push_back([0, 0, key, 0, 0, 0, 0, 0]);
        board.reports.push_back([0; 8]);
    }
    rounds(board, service, 400);
    core::iter::from_fn(input::read_key).collect()
}

#[test]
fn a_slow_keyboard_behind_the_hub_types_after_a_start_without_power() {
    let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
    // The second keyboard refuses each stage of a control transfer for 25 ms.
    for naks in [0, 25] {
        input::reset();
        let (mut board, mut service) = (Board::new(naks), service());
        let longest = rounds(&mut board, &mut service, 3000);
        assert!(ready(&service), "not found, ports {:?}", service.ports);
        assert!(longest <= 150_000, "the network waited {longest} us");
        assert_eq!(type_and_read(&mut board, &mut service, &[]), []);
        // h, e, l, l, o as HID codes, then as pressed and released PC keys.
        let typed = type_and_read(&mut board, &mut service, &[0x0b, 0x08, 0x0f, 0x0f, 0x12]);
        let expected = [0x23, 0x12, 0x26, 0x26, 0x18].map(|key| [key, key | 0x80]).concat();
        assert_eq!(typed, expected);
    }
}

#[test]
fn a_keyboard_works_again_after_it_was_unplugged() {
    let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
    input::reset();
    let (mut board, mut service) = (Board::new(2), service());
    rounds(&mut board, &mut service, 3000);
    assert!(ready(&service));
    board.unplug();
    rounds(&mut board, &mut service, 1000);
    assert!(!ready(&service));
    board.plug_in();
    rounds(&mut board, &mut service, 3000);
    assert_eq!(type_and_read(&mut board, &mut service, &[0x04]), [0x1e, 0x9e]);
}
