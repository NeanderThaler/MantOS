//! Resumable direct and split USB packet sequences.

use super::engine::{Command, PacketIo, PacketResult, DATA1, ONE_PACKET, PING, SETUP};
use super::split::{Action, Phase, SplitState, HCCHAR_LSPDDEV};
use crate::usb::{Error, Route, Speed};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Pending,
    Done(usize),
}

/// One packet sequence that can stop after every hardware submission.
pub struct Run {
    route: Route,
    address: u8,
    endpoint: u8,
    endpoint_type: u32,
    max_packet: usize,
    pid: u32,
    input: bool,
    poll: bool,
    split: Option<SplitState>,
    toggle: u32,
    offset: usize,
    out_packet: usize,
    control_naks: u8,
    nyets: u8,
    retries: u8,
    ping: bool,
    packet: [u8; 512],
}

impl Run {
    pub fn new(
        route: Route,
        address: u8,
        endpoint: u8,
        endpoint_type: u32,
        max_packet: usize,
        pid: u32,
        input: bool,
        poll: bool,
    ) -> Result<Self, Error> {
        let bulk = endpoint != 0 && endpoint_type == 2;
        if address >= 128
            || route.hub_address >= 128
            || (route.hub_address == 0 && route.hub_port != 0)
            || endpoint > 15
            || (bulk
                && (max_packet < 8
                    || max_packet > 512
                    || route.speed == Speed::Low
                    || (route.speed == Speed::Full && max_packet > 64)))
            || (!bulk && !(1..=64).contains(&max_packet))
            || (endpoint == 0 && (endpoint_type != 0 || max_packet != route.ep0_max_packet))
            || (endpoint != 0 && !matches!(endpoint_type, 2 | 3))
            || (route.speed == Speed::Low && (endpoint_type == 2 || max_packet > 8))
            || !(pid == 0 || pid == DATA1 || pid == SETUP)
            || (endpoint != 0 && pid == SETUP)
        {
            return Err(Error::Descriptor);
        }
        let split = if route.is_split() {
            Some(SplitState::new(route)?)
        } else {
            None
        };
        Ok(Self {
            route,
            address,
            endpoint,
            endpoint_type,
            max_packet,
            pid,
            input,
            poll,
            split,
            toggle: pid,
            offset: 0,
            out_packet: 0,
            control_naks: 0,
            nyets: 0,
            retries: 0,
            ping: false,
            packet: [0; 512],
        })
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Submits at most one packet. NAK and NYET remain pending for the next call.
    pub fn step(&mut self, data: &mut [u8], io: &mut impl PacketIo) -> Result<Step, Error> {
        if self.offset > data.len() {
            return Err(Error::Buffer);
        }
        if self.split.is_some() {
            let mut state = self.split.take().unwrap();
            let result = self.split_step(&mut state, data, io);
            self.split = Some(state);
            return result;
        }
        self.direct_step(data, io)
    }

    fn split_step(
        &mut self,
        state: &mut SplitState,
        data: &mut [u8],
        io: &mut impl PacketIo,
    ) -> Result<Step, Error> {
        let phase = state.phase();
        if phase == Phase::Done {
            return Ok(Step::Done(self.offset));
        }
        let remaining = data.len() - self.offset;
        let out_count = if self.input || phase == Phase::Complete {
            0
        } else {
            remaining.min(self.max_packet)
        };
        let requested = if self.input {
            self.max_packet.min(remaining)
        } else {
            out_count
        };
        if phase == Phase::Start && !self.input {
            self.out_packet = out_count;
        }
        if !self.input && out_count != 0 {
            self.packet[..out_count]
                .copy_from_slice(&data[self.offset..self.offset + out_count]);
        }
        let mut base = ((self.address as u32) << 22)
            | if self.route.is_split() && self.endpoint_type == 3 {
                3 << 20
            } else {
                1 << 20
            }
            | (self.endpoint_type << 18)
            | if self.input { 1 << 15 } else { 0 }
            | ((self.endpoint as u32) << 11)
            | self.max_packet as u32;
        if self.route.is_split() && self.endpoint_type == 3 && io.odd_frame() {
            base |= 1 << 29;
        }
        let command = Command {
            route: self.route,
            hcchar: state.hc_char(base),
            hcsplt: state.hc_splt(),
            hctsiz: self.toggle | requested as u32 | ONE_PACKET,
            input: self.input,
        };
        let result = {
            let bytes = if self.input {
                &mut self.packet[..requested]
            } else {
                &mut self.packet[..out_count]
            };
            io.submit(command, bytes)?
        };
        match result {
            PacketResult::Stall => Err(Error::Stall),
            PacketResult::Ack => {
                if phase == Phase::Start {
                    io.delay_us(125)?;
                }
                if phase != Phase::Start {
                    return Err(Error::Transfer);
                }
                match state.ack() {
                    Action::Complete => Ok(Step::Pending),
                    Action::Done => Ok(Step::Done(self.offset)),
                    Action::Error(error) => Err(error),
                    _ => Err(Error::Transfer),
                }
            }
            PacketResult::Nak => {
                if self.poll {
                    return Ok(Step::Done(0));
                }
                self.nyets = 0;
                if self.endpoint == 0 {
                    if self.control_naks >= super::split::MAX_CONTROL_NAKS {
                        return Err(Error::Timeout);
                    }
                    self.control_naks += 1;
                    io.delay_us(1_000)?;
                    state.control_nak();
                    return Ok(Step::Pending);
                }
                match state.nak() {
                    Action::RetryStart => Ok(Step::Pending),
                    Action::Error(error) => Err(error),
                    _ => Err(Error::Transfer),
                }
            }
            PacketResult::Nyet
                if self.poll && self.nyets == super::split::MAX_REPORT_NYETS =>
            {
                Ok(Step::Done(0))
            }
            PacketResult::Nyet if self.nyets == super::split::MAX_CONTROL_NYETS => {
                Err(Error::Timeout)
            }
            PacketResult::Nyet => {
                self.nyets += 1;
                io.delay_us(125)?;
                Ok(Step::Pending)
            }
            PacketResult::Complete(actual) => {
                if phase != Phase::Complete {
                    return Err(Error::Transfer);
                }
                if !self.input && actual != 0 {
                    return Err(Error::Buffer);
                }
                if self.input {
                    if actual > requested || actual > remaining {
                        return Err(Error::Buffer);
                    }
                    if actual != 0 {
                        data[self.offset..self.offset + actual]
                            .copy_from_slice(&self.packet[..actual]);
                    }
                }
                match state.complete() {
                    Action::Done => {}
                    Action::Error(error) => return Err(error),
                    _ => return Err(Error::Transfer),
                }
                self.offset += if self.input { actual } else { self.out_packet };
                if self.offset == data.len() || (self.input && actual < self.max_packet) {
                    return Ok(Step::Done(self.offset));
                }
                *state = SplitState::new(self.route)?;
                self.nyets = 0;
                self.toggle ^= DATA1;
                Ok(Step::Pending)
            }
        }
    }

    fn direct_step(&mut self, data: &mut [u8], io: &mut impl PacketIo) -> Result<Step, Error> {
        let remaining = data.len() - self.offset;
        let count = remaining.min(self.max_packet);
        if !self.input && count != 0 {
            self.packet[..count]
                .copy_from_slice(&data[self.offset..self.offset + count]);
        }
        let mut hcchar = ((self.address as u32) << 22)
            | if self.route.is_split() && self.endpoint_type == 3 {
                3 << 20
            } else {
                1 << 20
            }
            | (self.endpoint_type << 18)
            | if self.input { 1 << 15 } else { 0 }
            | ((self.endpoint as u32) << 11)
            | self.max_packet as u32;
        if self.route.is_split() && self.endpoint_type == 3 && io.odd_frame() {
            hcchar |= 1 << 29;
        }
        if self.route.speed == Speed::Low {
            hcchar |= HCCHAR_LSPDDEV;
        }
        let command = Command {
            route: self.route,
            hcchar,
            hcsplt: 0,
            hctsiz: self.toggle
                | count as u32
                | ONE_PACKET
                | if self.ping && !self.input && self.pid != SETUP {
                    PING
                } else {
                    0
                },
            input: self.input,
        };
        let result = {
            let bytes = &mut self.packet[..count];
            io.submit(command, bytes)?
        };
        match result {
            PacketResult::Stall => Err(Error::Stall),
            PacketResult::Nak if self.poll => Ok(Step::Done(0)),
            PacketResult::Nak => {
                if self.endpoint == 0 {
                    if self.control_naks >= super::split::MAX_CONTROL_NAKS {
                        return Err(Error::Timeout);
                    }
                    self.control_naks += 1;
                    io.delay_us(1_000)?;
                } else {
                    if self.retries == 8 {
                        return Err(Error::Timeout);
                    }
                    self.retries += 1;
                }
                Ok(Step::Pending)
            }
            PacketResult::Nyet => {
                self.ping = !self.input && self.pid != SETUP;
                if self.retries == 8 {
                    return Err(Error::Timeout);
                }
                self.retries += 1;
                Ok(Step::Pending)
            }
            PacketResult::Ack => Err(Error::Transfer),
            PacketResult::Complete(actual) => {
                if actual > count || (!self.input && actual != 0) {
                    return Err(Error::Buffer);
                }
                if self.input && actual != 0 {
                    data[self.offset..self.offset + actual]
                        .copy_from_slice(&self.packet[..actual]);
                }
                self.retries = 0;
                self.ping = false;
                self.offset += if self.input { actual } else { count };
                if self.offset == data.len() || (self.input && actual < count) {
                    return Ok(Step::Done(self.offset));
                }
                self.toggle ^= DATA1;
                Ok(Step::Pending)
            }
        }
    }
}
