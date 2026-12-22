use std::collections::VecDeque;

use mantos_arm_smoke::card::{
    parse_csd, parse_r1, parse_r3, parse_r6, parse_r7, CardDiscovery, CardError, CardTransport,
    Csd, CsdVersion, DiscoveryOptions, DiscoveryPhase, Response, SettleState, TransportError, CMD0,
    CMD2, CMD3, CMD41, CMD55, CMD7, CMD8, CMD9, OCR_CCS, OCR_POWER_UP_COMPLETE, OCR_VOLTAGE_33,
    R1_APP_CMD, R1_ERROR_MASK, R1_ILLEGAL_COMMAND,
};

const READY_33: u32 = OCR_POWER_UP_COMPLETE | OCR_VOLTAGE_33;
const READY_HC: u32 = READY_33 | OCR_CCS;
const RCA_RESPONSE: u32 = 0x1234_0000;
const RCA_ARGUMENT: u32 = 0x1234_0000;
const R1_APP: u32 = R1_APP_CMD;
const R1_SELECTED: u32 = (4 << 9) | (1 << 8);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Step {
    Settle(SettleState, bool),
    Command(u8, u32, Result<Option<Response>, TransportError>),
}

#[derive(Default)]
struct FakeTransport {
    steps: VecDeque<Step>,
    calls: usize,
}

impl FakeTransport {
    fn new(steps: impl IntoIterator<Item = Step>) -> Self {
        Self {
            steps: steps.into_iter().collect(),
            calls: 0,
        }
    }

    fn command(command: u8, argument: u32, response: Response) -> Step {
        Step::Command(command, argument, Ok(Some(response)))
    }

    fn pending(command: u8, argument: u32) -> Step {
        Step::Command(command, argument, Ok(None))
    }

    fn settle(state: SettleState, ready: bool) -> Step {
        Step::Settle(state, ready)
    }

    fn assert_done(&self) {
        assert!(
            self.steps.is_empty(),
            "unused scripted steps: {:?}",
            self.steps
        );
    }
}

impl CardTransport for FakeTransport {
    fn try_command(
        &mut self,
        command: u8,
        argument: u32,
    ) -> Result<Option<Response>, TransportError> {
        self.calls += 1;
        match self.steps.pop_front() {
            Some(Step::Command(expected_command, expected_argument, result)) => {
                assert_eq!((command, argument), (expected_command, expected_argument));
                result
            }
            other => panic!("unexpected command {command}({argument:#x}): {other:?}"),
        }
    }

    fn try_settle(&mut self, state: SettleState) -> Result<bool, TransportError> {
        self.calls += 1;
        match self.steps.pop_front() {
            Some(Step::Settle(expected_state, ready)) => {
                assert_eq!(state, expected_state);
                Ok(ready)
            }
            other => panic!("unexpected settling {state:?}: {other:?}"),
        }
    }
}

fn put_field(raw: &mut [u32; 4], start: u8, size: u8, value: u32) {
    for index in 0..size {
        let position = start as u16 + index as u16;
        let word = 3 - (position / 32) as usize;
        let shift = position % 32;
        let mask = 1u32 << shift;
        if (value >> index) & 1 != 0 {
            raw[word] |= mask;
        } else {
            raw[word] &= !mask;
        }
    }
}

fn csd_v2(c_size: u32) -> [u32; 4] {
    let mut raw = [0; 4];
    put_field(&mut raw, 126, 2, 1);
    put_field(&mut raw, 48, 22, c_size);
    raw
}

fn csd_v1(read_block_length: u8, c_size: u16, c_size_mult: u8) -> [u32; 4] {
    let mut raw = [0; 4];
    put_field(&mut raw, 126, 2, 0);
    put_field(&mut raw, 80, 4, read_block_length as u32);
    put_field(&mut raw, 62, 12, c_size as u32);
    put_field(&mut raw, 47, 3, c_size_mult as u32);
    raw
}

fn high_capacity_script() -> Vec<Step> {
    vec![
        FakeTransport::settle(SettleState::PowerUp, true),
        FakeTransport::command(CMD0, 0, Response::NoResponse),
        FakeTransport::settle(SettleState::AfterReset, true),
        FakeTransport::command(CMD8, 0x1aa, Response::R7(0x0000_01aa)),
        FakeTransport::command(CMD55, 0, Response::R1(R1_APP)),
        FakeTransport::command(
            CMD41,
            OCR_CCS | OCR_VOLTAGE_33,
            Response::R3(OCR_VOLTAGE_33),
        ),
        FakeTransport::command(CMD55, 0, Response::R1(R1_APP)),
        FakeTransport::command(CMD41, OCR_CCS | OCR_VOLTAGE_33, Response::R3(READY_HC)),
        FakeTransport::command(CMD2, 0, Response::R2([0x11, 0x22, 0x33, 0x44])),
        FakeTransport::command(CMD3, 0, Response::R6(RCA_RESPONSE)),
        FakeTransport::command(CMD9, RCA_ARGUMENT, Response::R2(csd_v2(0x003f_ffff))),
        FakeTransport::command(CMD7, RCA_ARGUMENT, Response::R1(R1_SELECTED)),
    ]
}

fn standard_capacity_script() -> Vec<Step> {
    vec![
        FakeTransport::settle(SettleState::PowerUp, true),
        FakeTransport::command(CMD0, 0, Response::NoResponse),
        FakeTransport::settle(SettleState::AfterReset, true),
        FakeTransport::command(CMD8, 0x1aa, Response::R1(R1_ILLEGAL_COMMAND)),
        FakeTransport::command(CMD55, 0, Response::R1(R1_APP)),
        FakeTransport::command(CMD41, OCR_VOLTAGE_33, Response::R3(READY_33)),
        FakeTransport::command(CMD2, 0, Response::R2([0x55, 0x66, 0x77, 0x88])),
        FakeTransport::command(CMD3, 0, Response::R6(RCA_RESPONSE)),
        FakeTransport::command(CMD9, RCA_ARGUMENT, Response::R2(csd_v1(9, 0x0007, 2))),
        FakeTransport::command(CMD7, RCA_ARGUMENT, Response::R1(R1_SELECTED)),
    ]
}

#[test]
fn discovers_selects_and_caches_high_capacity_card() {
    let transport = FakeTransport::new(high_capacity_script());
    let mut discovery = CardDiscovery::new(transport, 64);

    let card = discovery.discover().unwrap();
    assert_eq!(discovery.phase(), DiscoveryPhase::Selected);
    assert_eq!(card.cid, [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(card.rca, 0x1234);
    assert_eq!(card.ocr, READY_HC);
    assert_eq!(card.csd.version(), CsdVersion::V2);
    assert!(card.block_addressing());
    assert_eq!(card.sector_count(), 0x100000000);
    assert_eq!(card.capacity_bytes(), 0x20000000000);
    assert_eq!(card.sector_argument(7), Ok(7));
    assert_eq!(
        card.sector_argument(card.sector_count()),
        Err(CardError::OutOfBounds)
    );

    let calls = discovery.transport().calls;
    assert_eq!(discovery.discover(), Ok(card));
    assert_eq!(
        discovery.transport().calls,
        calls,
        "cached discovery must not issue I/O"
    );
    discovery.transport().assert_done();
}

#[test]
fn discovers_standard_capacity_csd_v1_with_legacy_cmd8_fallback() {
    let transport = FakeTransport::new(standard_capacity_script());
    let mut discovery = CardDiscovery::new(transport, 64);

    let card = discovery.discover().unwrap();
    assert_eq!(card.csd.version(), CsdVersion::V1);
    assert!(!card.block_addressing());
    assert_eq!(card.ocr, READY_33);
    assert_eq!(card.sector_count(), 0x80);
    assert_eq!(card.capacity_bytes(), 0x1_0000);
    assert_eq!(card.sector_argument(2), Ok(1024));
    assert_eq!(card.sector_argument(0x7f), Ok(0xfe00));
    assert_eq!(
        card.sector_argument(card.sector_count()),
        Err(CardError::OutOfBounds)
    );
    discovery.transport().assert_done();
}

#[test]
fn polls_pending_settling_and_commands_with_one_budget() {
    let mut steps = vec![
        FakeTransport::settle(SettleState::PowerUp, false),
        FakeTransport::settle(SettleState::PowerUp, true),
        FakeTransport::pending(CMD0, 0),
        FakeTransport::command(CMD0, 0, Response::NoResponse),
        FakeTransport::settle(SettleState::AfterReset, false),
        FakeTransport::settle(SettleState::AfterReset, true),
    ];
    steps.extend(high_capacity_script().into_iter().skip(3));
    let transport = FakeTransport::new(steps);
    let mut discovery = CardDiscovery::new(transport, 64);

    assert!(discovery.discover().is_ok());
    assert_eq!(discovery.transport().calls, 15);
    discovery.transport().assert_done();
}

#[test]
fn zero_budget_and_pending_command_timeout_without_extra_io() {
    let mut discovery = CardDiscovery::new(FakeTransport::default(), 0);
    assert_eq!(discovery.discover(), Err(CardError::Timeout));
    assert_eq!(discovery.phase(), DiscoveryPhase::Failed);
    assert_eq!(discovery.transport().calls, 0);

    let transport = FakeTransport::new([
        FakeTransport::settle(SettleState::PowerUp, false),
        FakeTransport::settle(SettleState::PowerUp, false),
    ]);
    let mut discovery = CardDiscovery::new(transport, 1);
    assert_eq!(discovery.discover(), Err(CardError::Timeout));
    assert_eq!(discovery.transport().calls, 1);
    assert_eq!(discovery.transport().steps.len(), 1);
}

#[test]
fn pending_cmd0_times_out_at_the_shared_budget() {
    let transport = FakeTransport::new([
        FakeTransport::settle(SettleState::PowerUp, true),
        FakeTransport::pending(CMD0, 0),
        FakeTransport::pending(CMD0, 0),
    ]);
    let mut discovery = CardDiscovery::new(transport, 3);
    assert_eq!(discovery.discover(), Err(CardError::Timeout));
    assert_eq!(discovery.transport().calls, 3);
    discovery.transport().assert_done();
}

#[test]
fn not_ready_acmd41_exhausts_bounded_poll_count() {
    let mut steps = high_capacity_script();
    steps.truncate(6);
    steps.push(FakeTransport::command(CMD55, 0, Response::R1(R1_APP)));
    steps.push(FakeTransport::command(
        CMD41,
        OCR_CCS | OCR_VOLTAGE_33,
        Response::R3(0),
    ));
    steps.push(FakeTransport::command(CMD55, 0, Response::R1(R1_APP)));
    steps.push(FakeTransport::command(
        CMD41,
        OCR_CCS | OCR_VOLTAGE_33,
        Response::R3(0),
    ));
    let transport = FakeTransport::new(steps);
    let mut discovery = CardDiscovery::new(transport, 10);

    assert_eq!(discovery.discover(), Err(CardError::Timeout));
    assert_eq!(discovery.transport().calls, 10);
    assert!(discovery.transport().steps.is_empty());
}

#[test]
fn rejects_bad_r1_and_wrong_response_kinds() {
    let status = R1_ERROR_MASK & !R1_ILLEGAL_COMMAND | (1 << 19);
    assert_eq!(
        parse_r1(CMD7, status),
        Err(CardError::CommandFailed(CMD7, status))
    );
    assert_eq!(parse_r1(CMD7, 1), Err(CardError::MalformedResponse(CMD7)));

    let mut steps = high_capacity_script();
    steps[4] = FakeTransport::command(CMD55, 0, Response::R3(R1_APP));
    let mut discovery = CardDiscovery::new(FakeTransport::new(steps), 64);
    assert_eq!(
        discovery.discover(),
        Err(CardError::UnexpectedResponse(CMD55))
    );
}

#[test]
fn validates_cmd8_r7_and_only_allows_legacy_illegal_command() {
    assert_eq!(parse_r7(0x0000_01aa).unwrap().echo, 0xaa);
    assert_eq!(
        parse_r7(0x0000_01ab),
        Err(CardError::MalformedResponse(CMD8))
    );
    assert_eq!(parse_r7(0x0000_02aa), Err(CardError::UnsupportedCard));
    assert_eq!(parse_r7(0x0000_03aa).unwrap().voltage, 3);
    assert_eq!(
        parse_r7(0x1000_01aa),
        Err(CardError::MalformedResponse(CMD8))
    );
    assert_eq!(
        parse_r7(0x0000_1000),
        Err(CardError::MalformedResponse(CMD8))
    );

    let mut steps = high_capacity_script();
    steps[3] = FakeTransport::command(CMD8, 0x1aa, Response::R1(R1_ERROR_MASK));
    let mut discovery = CardDiscovery::new(FakeTransport::new(steps), 64);
    assert!(matches!(
        discovery.discover(),
        Err(CardError::CommandFailed(CMD8, _))
    ));
}

#[test]
fn validates_r3_r6_and_transport_failures() {
    assert_eq!(
        parse_r3(CMD41, 1 << 25),
        Err(CardError::MalformedResponse(CMD41))
    );
    // QEMU's card also advertises the low-voltage ranges.
    assert_eq!(parse_r3(CMD41, 0xc0ff_ff00), Ok(0xc0ff_ff00));
    assert_eq!(parse_r6(0), Err(CardError::InvalidRca));
    assert_eq!(parse_r6(RCA_RESPONSE).unwrap().rca, 0x1234);

    let steps = [
        FakeTransport::settle(SettleState::PowerUp, true),
        Step::Command(CMD0, 0, Err(TransportError::Failed)),
    ];
    let mut discovery = CardDiscovery::new(FakeTransport::new(steps), 8);
    assert_eq!(discovery.discover(), Err(CardError::TransportFailed));
}

#[test]
fn rejects_unsupported_card_versions_and_inconsistent_capacity() {
    let mut steps = high_capacity_script();
    steps[7] = FakeTransport::command(
        CMD41,
        OCR_CCS | OCR_VOLTAGE_33,
        Response::R3(OCR_POWER_UP_COMPLETE),
    );
    let mut discovery = CardDiscovery::new(FakeTransport::new(steps), 64);
    assert_eq!(discovery.discover(), Err(CardError::UnsupportedCard));

    let mut steps = high_capacity_script();
    steps[10] = FakeTransport::command(CMD9, RCA_ARGUMENT, Response::R2(csd_v1(9, 7, 2)));
    let mut discovery = CardDiscovery::new(FakeTransport::new(steps), 64);
    assert_eq!(discovery.discover(), Err(CardError::InvalidGeometry));
}

#[test]
fn parses_literal_linux_ordered_csd_words() {
    match parse_csd([0x4000_0000, 0x0000_003f, 0xffff_0000, 0]).unwrap() {
        Csd::V2(v2) => {
            assert_eq!(v2.c_size, 0x003f_ffff);
            assert_eq!(v2.sector_count, 0x1_0000_0000);
        }
        other => panic!("unexpected CSD: {other:?}"),
    }
    match parse_csd([0, 0x0009_0001, 0xc001_0000, 0]).unwrap() {
        Csd::V1(v1) => {
            assert_eq!(v1.read_block_length, 9);
            assert_eq!(v1.c_size, 7);
            assert_eq!(v1.c_size_mult, 2);
            assert_eq!(v1.capacity_bytes, 0x1_0000);
        }
        other => panic!("unexpected CSD: {other:?}"),
    }
}

#[test]
fn parses_csd_v2_and_rejects_unsupported_structure() {
    let csd = parse_csd(csd_v2(0x003f_ffff)).unwrap();
    assert_eq!(csd.version(), CsdVersion::V2);
    assert_eq!(csd.sector_count(), 0x1_0000_0000);
    assert!(csd.block_addressing());
    assert_eq!(
        csd.sector_argument(csd.sector_count()),
        Err(CardError::OutOfBounds)
    );

    let mut raw = csd_v2(1);
    put_field(&mut raw, 126, 2, 2);
    assert_eq!(parse_csd(raw), Err(CardError::UnsupportedCsd(2)));
    put_field(&mut raw, 126, 2, 3);
    assert_eq!(parse_csd(raw), Err(CardError::UnsupportedCsd(3)));
}

#[test]
fn parses_csd_v1_geometry_and_rejects_invalid_read_block_length() {
    let csd = parse_csd(csd_v1(10, 0x000f, 3)).unwrap();
    match csd {
        Csd::V1(v1) => {
            assert_eq!(v1.read_block_length, 10);
            assert_eq!(v1.c_size, 0x000f);
            assert_eq!(v1.c_size_mult, 3);
            assert_eq!(v1.capacity_bytes, 0x0008_0000);
            assert_eq!(v1.sector_count, 0x0000_0400);
        }
        other => panic!("unexpected CSD: {other:?}"),
    }
    assert_eq!(parse_csd(csd_v1(8, 1, 0)), Err(CardError::InvalidGeometry));
    let wide = parse_csd(csd_v1(12, 0, 0)).unwrap();
    assert_eq!(wide.capacity_bytes(), 16384);
    assert_eq!(wide.sector_count(), 32);
}

#[test]
fn rejects_capacity_overflow_and_sector_address_bounds() {
    // Maximum v1 fields exceed the 32-bit byte-address command argument range.
    let overflow = parse_csd(csd_v1(11, 0x0fff, 7));
    assert_eq!(overflow, Err(CardError::CapacityOverflow));

    let csd = parse_csd(csd_v1(9, 0x0007, 2)).unwrap();
    assert_eq!(
        csd.sector_argument(csd.sector_count()),
        Err(CardError::OutOfBounds)
    );
    let max = parse_csd(csd_v2(0x003f_ffff)).unwrap();
    assert_eq!(max.sector_count(), 0x100000000);
    assert_eq!(max.capacity_bytes(), 0x20000000000);
    assert_eq!(max.sector_argument(0xffff_ffff), Ok(0xffff_ffff));
    assert_eq!(
        max.sector_argument(0x1_0000_0000),
        Err(CardError::OutOfBounds)
    );
}

#[test]
fn explicit_cmd8_opt_out_requests_standard_capacity_only() {
    let mut steps = vec![
        FakeTransport::settle(SettleState::PowerUp, true),
        FakeTransport::command(CMD0, 0, Response::NoResponse),
        FakeTransport::settle(SettleState::AfterReset, true),
        FakeTransport::command(CMD55, 0, Response::R1(R1_APP)),
        FakeTransport::command(CMD41, OCR_VOLTAGE_33, Response::R3(READY_33)),
        FakeTransport::command(CMD2, 0, Response::R2([0; 4])),
        FakeTransport::command(CMD3, 0, Response::R6(RCA_RESPONSE)),
        FakeTransport::command(CMD9, RCA_ARGUMENT, Response::R2(csd_v1(9, 7, 2))),
        FakeTransport::command(CMD7, RCA_ARGUMENT, Response::R1(R1_SELECTED)),
    ];
    let options = DiscoveryOptions {
        max_polls: 64,
        probe_cmd8: false,
    };
    let mut discovery = CardDiscovery::with_options(FakeTransport::new(steps.clone()), options);
    assert!(discovery.discover().is_ok());

    steps[4] = FakeTransport::command(CMD41, OCR_VOLTAGE_33, Response::R3(READY_HC));
    let mut discovery = CardDiscovery::with_options(FakeTransport::new(steps), options);
    assert_eq!(discovery.discover(), Err(CardError::UnsupportedCard));
}

#[test]
fn r1_status_and_rca_helpers_preserve_valid_values() {
    let status = R1_APP | R1_SELECTED;
    assert_eq!(parse_r1(CMD55, status), Ok(status));
    let r6 = parse_r6(RCA_RESPONSE).unwrap();
    assert_eq!(r6.rca, 0x1234);
    assert_eq!(r6.status, 0);
    assert_eq!(parse_r7(0x0000_01aa).unwrap().voltage, 1);
}

/// Answers every command after a millisecond and becomes ready at `ready_at`.
struct ClockedCard {
    now: u32,
    ready_at: u32,
}

impl CardTransport for ClockedCard {
    fn try_command(&mut self, command: u8, _: u32) -> Result<Option<Response>, TransportError> {
        self.now = self.now.wrapping_add(1_000);
        Ok(Some(match command {
            CMD0 => Response::NoResponse,
            CMD8 => Response::R7(0x1aa),
            CMD55 => Response::R1(R1_APP),
            CMD41 if (self.now.wrapping_sub(self.ready_at) as i32) < 0 => {
                Response::R3(OCR_VOLTAGE_33)
            }
            CMD41 => Response::R3(READY_HC),
            CMD2 => Response::R2([1, 2, 3, 4]),
            CMD3 => Response::R6(RCA_RESPONSE),
            CMD9 => Response::R2(csd_v2(1)),
            _ => Response::R1(R1_SELECTED),
        }))
    }

    fn try_settle(&mut self, _: SettleState) -> Result<bool, TransportError> {
        Ok(true)
    }

    fn micros(&mut self) -> Option<u32> {
        Some(self.now)
    }
}

#[test]
fn a_clocked_discovery_is_limited_by_time_not_by_polls() {
    let start = u32::MAX - 500_000;
    for (delay, expected) in [(1_000_000, None), (3_000_000, Some(CardError::Timeout))] {
        let card = ClockedCard {
            now: start,
            ready_at: start.wrapping_add(delay),
        };
        assert_eq!(CardDiscovery::new(card, 0).discover().err(), expected);
    }
}
