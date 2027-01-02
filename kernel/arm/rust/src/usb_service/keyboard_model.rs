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

#[derive(Default)]
struct Times {
    frames: u64,
    ports: u64,
    keyboard: u64,
    sleep: u64,
}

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
    port_reads: usize,
    keyboard_polls: usize,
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
            port_reads: 0,
            keyboard_polls: 0,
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
        if setup.request_type == 0xa3 {
            self.port_reads += 1;
        }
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
            self.keyboard_polls += 1;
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
        // Three high-speed packets, 20 us each, for one control transfer.
        self.now_us += 60;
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
    let mut state = RoundState::new();
    let mut longest = 0;
    while board.now_us < end {
        let start = board.now_us;
        service.poll(board, start / 1000).unwrap();
        if service.scan_due(&mut state, start / 1000) {
            service.scan_step(board).unwrap();
        }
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

#[derive(Clone, Copy)]
struct LoadOptions {
    burst_yield: bool,
    slow_poll: bool,
    idle_scan: bool,
}

const OLD_LOAD: LoadOptions = LoadOptions {
    burst_yield: false,
    slow_poll: false,
    idle_scan: false,
};
const BURST_ONLY: LoadOptions = LoadOptions {
    burst_yield: true,
    ..OLD_LOAD
};
const SLOW_POLL_ONLY: LoadOptions = LoadOptions {
    slow_poll: true,
    ..OLD_LOAD
};
const IDLE_SCAN_ONLY: LoadOptions = LoadOptions {
    idle_scan: true,
    ..OLD_LOAD
};
const ALL_CHANGES: LoadOptions = LoadOptions {
    burst_yield: true,
    slow_poll: true,
    idle_scan: true,
};

struct ModelNetwork {
    now_us: u64,
}

impl NetworkIo for ModelNetwork {
    fn receive<H: Host>(
        &mut self,
        _: Option<&mut H>,
        buffer: &mut [u8],
    ) -> Result<Option<usize>, mantos_core::EthernetError<Error>> {
        // One 512-byte packet on the bus and 30 us of driver/stack work.
        self.now_us += 50;
        buffer[..512].fill(0);
        Ok(Some(512))
    }

    fn transmit<H: Host>(
        &mut self,
        _: Option<&mut H>,
        frame: &[u8],
    ) -> Result<(), mantos_core::EthernetError<Error>> {
        assert_eq!(frame.len(), 512);
        self.now_us += 50;
        Ok(())
    }

    fn check_link<H: Host>(&mut self, _: Option<&mut H>, _: bool) -> Result<bool, Error> {
        Ok(true)
    }
}

struct ModelStack {
    outgoing: usize,
    received: usize,
    sent: usize,
}

impl RoundStack for ModelStack {
    fn set_link(&mut self, _: Link) {}

    fn receive_frame(&mut self, frame: &[u8]) {
        assert_eq!(frame.len(), 512);
        self.received += 1;
    }

    fn take_frame(&mut self, buffer: &mut [u8]) -> Option<usize> {
        if self.outgoing == 0 {
            return None;
        }
        self.outgoing -= 1;
        self.sent += 1;
        buffer[..512].fill(0);
        Some(512)
    }

    fn poll(&mut self) {
        self.outgoing = (self.outgoing + 32).min(64);
    }
}

fn loaded_rounds(
    board: &mut Board,
    service: &mut Service,
    milliseconds: u64,
    key: Option<u8>,
    options: LoadOptions,
) -> (Times, Option<u8>) {
    for input in service.inputs.iter_mut().flatten() {
        input.interval_ms = if options.slow_poll { 20 } else { 10 };
    }
    if let Some(key) = key {
        board.reports.push_back([0, 0, key, 0, 0, 0, 0, 0]);
    }
    let mut network = ModelNetwork {
        now_us: board.now_us,
    };
    let mut stack = ModelStack {
        outgoing: 64,
        received: 0,
        sent: 0,
    };
    let mut state = RoundState {
        active: true,
        last_link_ms: board.now_us / 1000,
        ..RoundState::new()
    };
    let end = board.now_us + milliseconds * 1000;
    let port_reads_start = board.port_reads;
    let keyboard_polls_start = board.keyboard_polls;
    let mut times = Times::default();
    while board.now_us < end {
        let start = board.now_us;
        network.now_us = start;
        let before = board.now_us;
        assert!(serve_network(
            Some(board),
            &mut network,
            &mut stack,
            &mut state,
            start / 1000,
        ));
        board.now_us = network.now_us;
        times.frames += board.now_us - before;

        let before = board.now_us;
        service.poll(board, start / 1000).unwrap();
        times.keyboard += board.now_us - before;

        let before = board.now_us;
        let scan = if options.idle_scan {
            service.scan_due(&mut state, start / 1000)
        } else if start / 1000 >= state.last_scan_ms + SCAN_MS {
            state.last_scan_ms = start / 1000;
            true
        } else {
            false
        };
        if scan {
            service.scan_step(board).unwrap();
        }
        times.ports += board.now_us - before;

        stack.poll();
        let wake = if options.burst_yield && state.busy {
            board.now_us
        } else {
            (start + 10_000).max(board.now_us)
        };
        times.sleep += wake - board.now_us;
        board.now_us = wake;
    }
    let total = board.now_us - (end - milliseconds * 1000);
    let accounted = times.frames + times.ports + times.keyboard + times.sleep;
    std::println!(
        "{} ms: frames={} us, ports={} us, keyboard={} us, sleep={} us, other={} us; port reads={}, keyboard polls={}, frames in/out={}/{}",
        milliseconds,
        times.frames,
        times.ports,
        times.keyboard,
        times.sleep,
        total - accounted,
        board.port_reads - port_reads_start,
        board.keyboard_polls - keyboard_polls_start,
        stack.received,
        stack.sent,
    );
    (times, core::iter::from_fn(input::read_key).next())
}

#[test]
fn network_load_time_report() {
    let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
    for (name, options) in [
        ("old", OLD_LOAD),
        ("burst only", BURST_ONLY),
        ("slow poll only", SLOW_POLL_ONLY),
        ("idle scan only", IDLE_SCAN_ONLY),
        ("all", ALL_CHANGES),
    ] {
        input::reset();
        let (mut board, mut service) = (Board::new(0), service());
        rounds(&mut board, &mut service, 3000);
        std::println!("{name}");
        let (times, _) = loaded_rounds(&mut board, &mut service, 1000, None, options);
        if name == "all" {
            assert!(times.ports + times.keyboard <= 30_000);
        }
    }
}

/// A peer that answers each frame after a millisecond, as acknowledgements do.
#[derive(Default)]
struct Answering {
    now_us: u64,
    answer_us: Option<u64>,
}

impl NetworkIo for Answering {
    fn receive<H: Host>(
        &mut self,
        _: Option<&mut H>,
        _: &mut [u8],
    ) -> Result<Option<usize>, mantos_core::EthernetError<Error>> {
        self.now_us += 50;
        Ok(self.answer_us.take_if(|time| *time <= self.now_us).map(|_| 512))
    }

    fn transmit<H: Host>(
        &mut self,
        _: Option<&mut H>,
        _: &[u8],
    ) -> Result<(), mantos_core::EthernetError<Error>> {
        self.now_us += 50;
        self.answer_us = Some(self.now_us + 1000);
        Ok(())
    }

    fn check_link<H: Host>(&mut self, _: Option<&mut H>, _: bool) -> Result<bool, Error> {
        Ok(true)
    }
}

#[test]
fn an_answer_is_not_left_until_the_next_tick() {
    let mut network = Answering::default();
    let mut state = RoundState {
        active: true,
        ..RoundState::new()
    };
    let mut stack = ModelStack {
        outgoing: 1,
        received: 0,
        sent: 0,
    };
    while network.now_us < 500_000 {
        let now_ms = network.now_us / 1000;
        assert!(serve_network(None::<&mut Board>, &mut network, &mut stack, &mut state, now_ms));
        // One frame at a time, the next one after the answer.
        stack.outgoing = usize::from(stack.received == stack.sent);
        if !state.busy {
            network.now_us = (network.now_us / 10_000 + 1) * 10_000;
        }
    }
    assert!(stack.received > 300, "{} answers", stack.received);

    // It stays awake for BUSY_MS after the last frame, and no longer.
    let last = state.last_frame_ms.unwrap();
    (network.answer_us, stack.outgoing) = (None, 0);
    for (after, busy) in [(BUSY_MS - 1, true), (BUSY_MS, false)] {
        assert!(serve_network(None::<&mut Board>, &mut network, &mut stack, &mut state, last + after));
        assert_eq!(state.busy, busy, "{after} ms after the last frame");
    }
}

#[test]
fn a_key_is_seen_within_30_ms_under_network_load() {
    let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
    input::reset();
    let (mut board, mut service) = (Board::new(0), service());
    rounds(&mut board, &mut service, 3000);
    assert!(ready(&service));
    let (_, key) = loaded_rounds(&mut board, &mut service, 30, Some(0x04), ALL_CHANGES);
    assert_eq!(key, Some(0x1e));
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
fn fast_scan_finds_startup_and_replug_within_their_bounds() {
    let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
    input::reset();
    let (mut board, mut service) = (Board::new(0), service());
    rounds(&mut board, &mut service, 2500);
    assert!(ready(&service));
    board.unplug();
    rounds(&mut board, &mut service, 100);
    assert!(!ready(&service));
    board.plug_in();
    rounds(&mut board, &mut service, 2000);
    assert!(ready(&service));
}

#[test]
fn idle_replug_is_found_within_two_seconds() {
    let _guard = crate::input::tests::TEST_LOCK.lock().unwrap();
    input::reset();
    let (mut board, mut service) = (Board::new(0), service());
    rounds(&mut board, &mut service, 4000);
    assert!(ready(&service));
    board.unplug();
    rounds(&mut board, &mut service, 100);
    assert!(!ready(&service));
    board.plug_in();
    rounds(&mut board, &mut service, 2000);
    assert!(ready(&service));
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
