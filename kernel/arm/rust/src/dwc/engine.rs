//! Split-transfer command generation, independent of MMIO and DMA.

use super::split::{Action, Phase, SplitState, HCCHAR_LSPDDEV};
use crate::usb::{Error, Route, Setup, Speed};

pub const ONE_PACKET: u32 = 1 << 19;
pub const DATA1: u32 = 2 << 29;
pub const SETUP: u32 = 3 << 29;
pub const PING: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Command {
    pub route: Route,
    pub hcchar: u32,
    pub hcsplt: u32,
    pub hctsiz: u32,
    pub input: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketResult {
    Ack,
    Nak,
    Nyet,
    Complete(usize),
    Stall,
}

pub trait PacketIo {
    /// Submits one packet. OUT data is in `data`; IN data is written into it.
    fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error>;
    /// Lets a complete split wait for a later high-speed microframe.
    fn delay_us(&mut self, _: u32) -> Result<(), Error> {
        Ok(())
    }
    fn odd_frame(&self) -> bool {
        false
    }
}

/// Runs one direct or split packet sequence. `poll` makes a NAK return zero
/// instead of retrying, which is useful for interrupt-IN polling.
pub fn run(
    route: Route,
    address: u8,
    endpoint: u8,
    endpoint_type: u32,
    max_packet: usize,
    pid: u32,
    input: bool,
    data: &mut [u8],
    poll: bool,
    io: &mut impl PacketIo,
) -> Result<usize, Error> {
    if address >= 128
        || route.hub_address >= 128
        || (route.hub_address == 0 && route.hub_port != 0)
        || endpoint > 15
        || !(1..=64).contains(&max_packet)
        || (endpoint == 0 && (endpoint_type != 0 || max_packet != route.ep0_max_packet))
        || (endpoint != 0 && !matches!(endpoint_type, 2 | 3))
        || (route.speed == Speed::Low && (endpoint_type == 2 || max_packet > 8))
        || !(pid == 0 || pid == DATA1 || pid == SETUP)
        || (endpoint != 0 && pid == SETUP)
    {
        return Err(Error::Descriptor);
    }
    if !route.is_split() {
        return run_direct(
            route,
            address,
            endpoint,
            endpoint_type,
            max_packet,
            pid,
            input,
            data,
            poll,
            io,
        );
    }
    let mut state = SplitState::new(route)?;
    let mut toggle = pid;
    let mut offset = 0usize;
    let mut out_packet = 0usize;
    let mut control_naks = 0u8;
    let mut nyets = 0u8;
    let mut packet = [0u8; 64];

    loop {
        let phase = state.phase();
        if phase == Phase::Done {
            return Ok(offset);
        }
        let remaining = data.len() - offset;
        let out_count = if input || phase == Phase::Complete {
            0
        } else {
            remaining.min(max_packet)
        };
        let requested = if input {
            max_packet.min(remaining)
        } else {
            out_count
        };
        if phase == Phase::Start && !input {
            out_packet = out_count;
        }
        if !input && out_count != 0 {
            packet[..out_count].copy_from_slice(&data[offset..offset + out_count]);
        }
        let mut base = ((address as u32) << 22)
            | if route.is_split() && endpoint_type == 3 {
                3 << 20
            } else {
                1 << 20
            }
            | (endpoint_type << 18)
            | if input { 1 << 15 } else { 0 }
            | ((endpoint as u32) << 11)
            | max_packet as u32;
        if route.is_split() && endpoint_type == 3 && io.odd_frame() {
            base |= 1 << 29;
        }
        let command = Command {
            route,
            hcchar: state.hc_char(base),
            hcsplt: state.hc_splt(),
            hctsiz: toggle | requested as u32 | ONE_PACKET,
            input,
        };
        let result = {
            let bytes = if input {
                &mut packet[..requested]
            } else {
                &mut packet[..out_count]
            };
            io.submit(command, bytes)?
        };
        match result {
            PacketResult::Stall => return Err(Error::Stall),
            PacketResult::Ack => {
                if phase == Phase::Start && route.is_split() {
                    io.delay_us(125)?;
                }
                if phase != Phase::Start {
                    return Err(Error::Transfer);
                }
                match state.ack() {
                    Action::Complete => continue,
                    Action::Done => return Ok(offset),
                    Action::Error(error) => return Err(error),
                    _ => return Err(Error::Transfer),
                }
            }
            PacketResult::Nak => {
                if poll {
                    return Ok(0);
                }
                nyets = 0;
                if endpoint == 0 {
                    if control_naks >= super::split::MAX_CONTROL_NAKS {
                        return Err(Error::Timeout);
                    }
                    control_naks += 1;
                    io.delay_us(1_000)?;
                    state.control_nak();
                    continue;
                }
                match state.nak() {
                    Action::RetryStart => continue,
                    Action::Error(error) => return Err(error),
                    _ => return Err(Error::Transfer),
                }
            }
            // Ask again for the same answer. To give up at once would lose a key, because
            // the device already believes that its report has arrived.
            PacketResult::Nyet if poll && nyets == super::split::MAX_REPORT_NYETS => return Ok(0),
            PacketResult::Nyet if nyets == super::split::MAX_CONTROL_NYETS => {
                return Err(Error::Timeout);
            }
            PacketResult::Nyet => {
                nyets += 1;
                io.delay_us(125)?;
            }
            PacketResult::Complete(actual) => {
                if phase != Phase::Complete {
                    return Err(Error::Transfer);
                }
                if !input && actual != 0 {
                    return Err(Error::Buffer);
                }
                if input {
                    if actual > requested || actual > remaining {
                        return Err(Error::Buffer);
                    }
                    if actual != 0 {
                        data[offset..offset + actual].copy_from_slice(&packet[..actual]);
                    }
                }
                match state.complete() {
                    Action::Done => {}
                    Action::Error(error) => return Err(error),
                    _ => return Err(Error::Transfer),
                }
                if !input {
                    offset += out_packet;
                } else {
                    offset += actual;
                }
                if offset == data.len() || (input && actual < max_packet) {
                    return Ok(offset);
                }
                state = SplitState::new(route)?;
                nyets = 0;
                toggle ^= DATA1;
            }
        }
    }
}

/// Runs the setup, data and status stage of a control transfer.
pub fn control(
    route: Route,
    address: u8,
    setup: Setup,
    data: &mut [u8],
    io: &mut impl PacketIo,
) -> Result<usize, Error> {
    let length = u16::try_from(data.len()).map_err(|_| Error::Buffer)?;
    let size = route.ep0_max_packet;
    let mut bytes = setup.bytes(length);
    if run(route, address, 0, 0, size, SETUP, false, &mut bytes, false, io)? != bytes.len() {
        return Err(Error::Transfer);
    }
    let input = length != 0 && setup.request_type & 0x80 != 0;
    let actual = if length == 0 {
        0
    } else {
        run(route, address, 0, 0, size, DATA1, input, data, false, io)?
    };
    run(route, address, 0, 0, size, DATA1, !input, &mut [], false, io)?;
    Ok(actual)
}

const MAX_DIRECT_RETRIES: u8 = 8;

fn run_direct(
    route: Route,
    address: u8,
    endpoint: u8,
    endpoint_type: u32,
    max_packet: usize,
    pid: u32,
    input: bool,
    data: &mut [u8],
    poll: bool,
    io: &mut impl PacketIo,
) -> Result<usize, Error> {
    let mut toggle = pid;
    let mut offset = 0usize;
    let mut retries = 0u8;
    let mut control_naks = 0u8;
    let mut ping = false;
    let mut packet = [0u8; 64];
    loop {
        let remaining = data.len() - offset;
        let count = remaining.min(max_packet);
        let requested = count;
        if !input && count != 0 {
            packet[..count].copy_from_slice(&data[offset..offset + count]);
        }
        let mut hcchar = ((address as u32) << 22)
            | if route.is_split() && endpoint_type == 3 {
                3 << 20
            } else {
                1 << 20
            }
            | (endpoint_type << 18)
            | if input { 1 << 15 } else { 0 }
            | ((endpoint as u32) << 11)
            | max_packet as u32;
        if route.is_split() && endpoint_type == 3 && io.odd_frame() {
            hcchar |= 1 << 29;
        }
        if route.speed == Speed::Low {
            hcchar |= HCCHAR_LSPDDEV;
        }
        let command = Command {
            route,
            hcchar,
            hcsplt: 0,
            hctsiz: toggle
                | requested as u32
                | ONE_PACKET
                | if ping && !input && pid != SETUP {
                    PING
                } else {
                    0
                },
            input,
        };
        let result = {
            let bytes = if input {
                &mut packet[..requested]
            } else {
                &mut packet[..count]
            };
            io.submit(command, bytes)?
        };
        match result {
            PacketResult::Stall => return Err(Error::Stall),
            PacketResult::Nak if poll => return Ok(0),
            PacketResult::Nak => {
                if endpoint == 0 {
                    if control_naks >= super::split::MAX_CONTROL_NAKS {
                        return Err(Error::Timeout);
                    }
                    control_naks += 1;
                    io.delay_us(1_000)?;
                } else {
                    if retries == MAX_DIRECT_RETRIES {
                        return Err(Error::Timeout);
                    }
                    retries += 1;
                }
            }
            PacketResult::Nyet => {
                ping = !input && pid != SETUP;
                if retries == MAX_DIRECT_RETRIES {
                    return Err(Error::Timeout);
                }
                retries += 1;
            }
            PacketResult::Ack => return Err(Error::Transfer),
            PacketResult::Complete(actual) => {
                if actual > requested || (!input && actual != 0) {
                    return Err(Error::Buffer);
                }
                if input && actual != 0 {
                    data[offset..offset + actual].copy_from_slice(&packet[..actual]);
                }
                retries = 0;
                ping = false;
                offset += if input { actual } else { count };
                if offset == data.len() || (input && actual < requested) {
                    return Ok(offset);
                }
                toggle ^= DATA1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::usb::Speed;
    use std::{vec, vec::Vec};

    struct Fake {
        results: Vec<PacketResult>,
        commands: Vec<Command>,
        outgoing: Vec<Vec<u8>>,
        delays: Vec<u32>,
    }

    impl Fake {
        fn new(results: &[PacketResult]) -> Self {
            Self {
                results: results.to_vec(),
                commands: Vec::new(),
                outgoing: Vec::new(),
                delays: Vec::new(),
            }
        }
    }

    impl PacketIo for Fake {
        fn delay_us(&mut self, us: u32) -> Result<(), Error> {
            self.delays.push(us);
            Ok(())
        }

        fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
            self.commands.push(command);
            if !command.input {
                self.outgoing.push(data.to_vec());
            }
            let result = self.results.remove(0);
            if command.input {
                if let PacketResult::Complete(actual) = result {
                    if actual <= data.len() {
                        data[..actual].fill(0xa5);
                    }
                }
            }
            Ok(result)
        }
    }

    fn route(speed: Speed) -> Route {
        Route::via_hub(1, 2, speed, 8)
    }

    #[test]
    fn split_in_ack_then_complete_returns_report() {
        let mut io = Fake::new(&[PacketResult::Ack, PacketResult::Complete(3)]);
        let mut data = [0; 8];
        let count = run(
            route(Speed::Low),
            2,
            0,
            0,
            8,
            DATA1,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 3);
        assert_eq!(&data[..3], &[0xa5; 3]);
        assert_eq!(io.commands.len(), 2);
        assert_ne!(
            io.commands[0].hcchar & super::super::split::HCCHAR_LSPDDEV,
            0
        );
        assert_eq!(
            io.commands[0].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
        assert_ne!(
            io.commands[1].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
        assert_eq!(io.commands[0].hctsiz & (1 << 31), 0);
    }

    #[test]
    fn direct_high_speed_interrupt_input_uses_periodic_channel_type() {
        let mut io = Fake::new(&[PacketResult::Complete(3)]);
        let mut data = [0; 8];
        let count = run(
            Route::direct(Speed::High),
            2,
            1,
            3,
            8,
            0,
            true,
            &mut data,
            true,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 3);
        assert_eq!((io.commands[0].hcchar >> 18) & 3, 3);
        assert_eq!(io.commands[0].hcsplt, 0);
    }

    #[test]
    fn direct_low_speed_input_has_no_split_and_retries_nak() {
        let mut io = Fake::new(&[PacketResult::Nak, PacketResult::Complete(3)]);
        let mut data = [0; 8];
        let count = run(
            Route::direct(Speed::Low),
            2,
            1,
            3,
            8,
            0,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 3);
        assert_eq!(io.commands.len(), 2);
        assert!(io.commands.iter().all(|command| command.hcsplt == 0));
        assert!(io
            .commands
            .iter()
            .all(|command| command.hcchar & HCCHAR_LSPDDEV != 0));
        assert!(io
            .commands
            .iter()
            .all(|command| (command.hcchar >> 18) & 3 == 3));
    }

    #[test]
    fn direct_full_speed_out_splits_packets_and_toggles() {
        let mut io = Fake::new(&[PacketResult::Complete(0), PacketResult::Complete(0)]);
        let mut data = [0x5a; 16];
        let count = run(
            Route {
                ep0_max_packet: 8,
                ..Route::direct(Speed::Full)
            },
            2,
            0,
            0,
            8,
            DATA1,
            false,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 16);
        assert_eq!(io.outgoing, &[vec![0x5a; 8], vec![0x5a; 8]]);
        let pid_mask = 3 << 29;
        assert_ne!(
            io.commands[0].hctsiz & pid_mask,
            io.commands[1].hctsiz & pid_mask
        );
    }

    #[test]
    fn split_interrupt_in_uses_periodic_channel_type() {
        let mut io = Fake::new(&[PacketResult::Ack, PacketResult::Complete(3)]);
        let mut data = [0; 8];
        run(
            route(Speed::Full),
            2,
            1,
            3,
            8,
            0,
            true,
            &mut data,
            true,
            &mut io,
        )
        .unwrap();
        assert_eq!((io.commands[0].hcchar >> 18) & 3, 3);
        assert_ne!(io.commands[0].hcchar & (1 << 15), 0);
    }

    #[test]
    fn nak_retries_control_but_poll_returns_zero() {
        let mut io = Fake::new(&[
            PacketResult::Nak,
            PacketResult::Ack,
            PacketResult::Complete(2),
        ]);
        let mut data = [0; 8];
        let count = run(
            route(Speed::Full),
            2,
            0,
            0,
            8,
            DATA1,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(io.commands.len(), 3);

        let mut io = Fake::new(&[PacketResult::Nak]);
        assert_eq!(
            run(
                route(Speed::Full),
                2,
                1,
                3,
                8,
                0,
                true,
                &mut data,
                true,
                &mut io,
            ),
            Ok(0)
        );
        assert_eq!(io.commands.len(), 1);
    }

    #[test]
    fn a_report_that_is_still_on_its_way_is_not_lost() {
        let poll = |io: &mut Fake, data: &mut [u8]| {
            run(route(Speed::Low), 2, 1, 3, 8, 0, true, data, true, io)
        };
        let mut data = [0; 8];
        let mut results = vec![PacketResult::Ack];
        results.extend([PacketResult::Nyet; 4]);
        results.push(PacketResult::Complete(8));
        let mut io = Fake::new(&results);
        assert_eq!(poll(&mut io, &mut data), Ok(8));
        assert_eq!(io.delays, [125; 5]);
        let complete = super::super::split::HCSPLT_COMPSPLT;
        assert!(io.commands[1..].iter().all(|command| command.hcsplt & complete != 0));

        let mut results = vec![PacketResult::Ack];
        results.extend([PacketResult::Nyet; 5]);
        let mut io = Fake::new(&results);
        assert_eq!(poll(&mut io, &mut data), Ok(0));
    }

    #[test]
    fn a_control_answer_may_take_longer_than_a_frame() {
        let mut data = [0; 8];
        for (nyets, expected) in [(40, Ok(2)), (41, Err(Error::Timeout))] {
            let mut results = vec![PacketResult::Ack];
            results.extend(vec![PacketResult::Nyet; nyets]);
            results.push(PacketResult::Complete(2));
            let mut io = Fake::new(&results);
            let result = run(route(Speed::Low), 2, 0, 0, 8, DATA1, true, &mut data, false, &mut io);
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn direct_high_speed_out_uses_ping_after_nyet() {
        let mut io = Fake::new(&[PacketResult::Nyet, PacketResult::Complete(0)]);
        let mut data = [0x5a; 8];
        let count = run(
            Route::direct(Speed::High),
            2,
            0,
            0,
            64,
            DATA1,
            false,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 8);
        assert_eq!(io.commands.len(), 2);
        assert_eq!(io.commands[0].hctsiz & PING, 0);
        assert_ne!(io.commands[1].hctsiz & PING, 0);
    }

    #[test]
    fn out_start_and_complete_split_preserve_payload_and_zero_length_finish() {
        let mut io = Fake::new(&[PacketResult::Ack, PacketResult::Complete(0)]);
        let mut data = [1, 2, 3];
        let count = run(
            route(Speed::Full),
            2,
            0,
            0,
            8,
            DATA1,
            false,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 3);
        assert_eq!(io.outgoing, &[vec![1, 2, 3], vec![]]);
        assert_eq!(io.commands[1].hctsiz & 0x7ffff, 0);
    }

    #[test]
    fn out_nak_retries_the_same_packet_before_toggling() {
        let mut io = Fake::new(&[
            PacketResult::Nak,
            PacketResult::Ack,
            PacketResult::Complete(0),
            PacketResult::Ack,
            PacketResult::Complete(0),
        ]);
        let mut data = [0x5a; 16];
        let count = run(
            route(Speed::Full),
            2,
            0,
            0,
            8,
            DATA1,
            false,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 16);
        assert_eq!(io.outgoing.len(), 5);
        assert_eq!(io.outgoing[0], io.outgoing[1]);
        assert_eq!(io.outgoing[0].len(), 8);
        assert_eq!(io.outgoing[2], Vec::<u8>::new());
        assert_eq!(io.outgoing[3].len(), 8);
        let pid_mask = 3 << 29;
        assert_eq!(
            io.commands[0].hctsiz & pid_mask,
            io.commands[1].hctsiz & pid_mask
        );
        assert_eq!(
            io.commands[1].hctsiz & pid_mask,
            io.commands[2].hctsiz & pid_mask
        );
        assert_ne!(
            io.commands[2].hctsiz & pid_mask,
            io.commands[3].hctsiz & pid_mask
        );
    }

    #[test]
    fn control_nak_after_ack_restarts_start_split() {
        let mut io = Fake::new(&[
            PacketResult::Ack,
            PacketResult::Nak,
            PacketResult::Ack,
            PacketResult::Complete(2),
        ]);
        let mut data = [0; 8];
        let count = run(
            route(Speed::Full),
            2,
            0,
            0,
            8,
            DATA1,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(io.commands.len(), 4);
        assert_ne!(
            io.commands[1].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
        assert_eq!(
            io.commands[2].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
        assert_ne!(
            io.commands[3].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
        assert_eq!(io.delays.iter().filter(|&&us| us == 1_000).count(), 1);
    }

    #[test]
    fn complete_split_nyet_retries_without_restarting_start() {
        let mut io = Fake::new(&[
            PacketResult::Ack,
            PacketResult::Nyet,
            PacketResult::Complete(4),
        ]);
        let mut data = [0; 8];
        let count = run(
            route(Speed::Full),
            2,
            0,
            0,
            8,
            DATA1,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 4);
        assert_eq!(io.commands.len(), 3);
        assert_ne!(
            io.commands[1].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
        assert_ne!(
            io.commands[2].hcsplt & super::super::split::HCSPLT_COMPSPLT,
            0
        );
    }

    #[test]
    fn control_answer_survives_more_than_eight_naks() {
        let mut results = vec![PacketResult::Nak; 50];
        results.extend([PacketResult::Ack, PacketResult::Complete(2)]);
        let mut io = Fake::new(&results);
        let mut data = [0; 8];
        let count = run(
            route(Speed::Full),
            2,
            0,
            0,
            8,
            DATA1,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(io.commands.len(), 52);
        assert_eq!(io.delays.iter().filter(|&&us| us == 1_000).count(), 50);

        let mut results = vec![PacketResult::Nak; 50];
        results.push(PacketResult::Complete(2));
        let mut io = Fake::new(&results);
        let count = run(
            Route::direct(Speed::Full),
            2,
            0,
            0,
            64,
            DATA1,
            true,
            &mut data,
            false,
            &mut io,
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(io.commands.len(), 51);
        assert_eq!(io.delays.iter().filter(|&&us| us == 1_000).count(), 50);
    }

    #[test]
    fn stall_is_not_retried_as_a_nak() {
        let mut io = Fake::new(&[PacketResult::Stall]);
        let mut data = [0; 8];
        assert_eq!(
            run(
                route(Speed::Full),
                2,
                1,
                3,
                8,
                0,
                true,
                &mut data,
                true,
                &mut io,
            ),
            Err(Error::Stall)
        );
        assert_eq!(io.commands.len(), 1);
    }

    #[test]
    fn invalid_report_length_is_rejected() {
        let mut io = Fake::new(&[PacketResult::Ack, PacketResult::Complete(9)]);
        let mut data = [0; 8];
        assert_eq!(
            run(
                route(Speed::Full),
                2,
                0,
                0,
                8,
                DATA1,
                true,
                &mut data,
                false,
                &mut io,
            ),
            Err(Error::Buffer)
        );
    }
}
