//! USB mass-storage bulk-only transport, limited to 512-byte sectors.

use crate::discovery::DeviceInfo;
use crate::dwc::engine_run::Run;
use crate::usb::{Device, Error, Host, Route, Setup, Speed};

const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
const MAX_SECTORS: u64 = 1 << 32; // 2 TiB with 512-byte sectors.
/// Sectors of one command.
pub const MAX_TRANSFER: usize = 16;
const COMMAND_TIMEOUT_MS: u64 = 5_000;
const READY_TIMEOUT_MS: u64 = 5_000;
const READY_RETRY_MS: u64 = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request {
    Read,
    Write,
    Sync,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Pending,
    Initialized,
    CommandDone,
    CommandFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Inquiry,
    TestReady,
    Sense,
    Capacity,
    Read,
    Write,
    Sync,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    External,
    Inquiry,
    Sense,
    Capacity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Command,
    DataIn,
    DataOut,
    StatusIn,
}

struct Operation {
    kind: Kind,
    request: Option<Request>,
    lba: u64,
    recovery_used: bool,
    data_stalled: bool,
    status_retried: bool,
    request_failed: bool,
    route: Route,
    device: Device,
    packet_in: usize,
    packet_out: usize,
    tag: u32,
    run: Run,
    stage: Stage,
    input: Input,
    expected: usize,
    actual: usize,
    started_ms: Option<u64>,
    sense_origin: Option<Kind>,
    cbw: [u8; 31],
    csw: [u8; 13],
    inquiry: [u8; 36],
    sense: [u8; 18],
    capacity: [u8; 8],
}

impl Operation {
    fn new(
        kind: Kind,
        lba: u64,
        length: usize,
        request: Option<Request>,
        tag: u32,
        route: Route,
        device: Device,
        packet_in: usize,
        packet_out: usize,
    ) -> Result<Self, Error> {
        let (command, expected, input) = command(kind, lba, length);
        let mut cbw = [0u8; 31];
        cbw[..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        cbw[4..8].copy_from_slice(&tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(expected as u32).to_le_bytes());
        cbw[12] = if matches!(kind, Kind::Inquiry | Kind::Sense | Kind::Capacity | Kind::Read) {
            0x80
        } else {
            0
        };
        cbw[13] = 0; // LUN 0 only.
        let cdb_length: usize = match kind {
            Kind::Inquiry | Kind::TestReady | Kind::Sense => 6,
            _ => 10,
        };
        cbw[14] = cdb_length as u8;
        cbw[15..15 + cdb_length].copy_from_slice(&command[..cdb_length]);
        let run = Run::new(
            route,
            device.address,
            device.bulk_out,
            2,
            packet_out,
            0,
            false,
            false,
        )?;
        Ok(Self {
            kind,
            request,
            lba,
            recovery_used: false,
            data_stalled: false,
            status_retried: false,
            request_failed: false,
            route,
            device,
            packet_in,
            packet_out,
            tag,
            run,
            stage: Stage::Command,
            input,
            expected,
            actual: 0,
            started_ms: None,
            sense_origin: None,
            cbw,
            csw: [0; 13],
            inquiry: [0; 36],
            sense: [0; 18],
            capacity: [0; 8],
        })
    }

    fn step(
        &mut self,
        host: &mut impl Host,
        external: &mut [u8],
        now_ms: u64,
    ) -> Result<Option<usize>, Error> {
        if self.input == Input::External && self.expected != 0 && external.len() != self.expected {
            return Err(Error::Buffer);
        }
        let started = *self.started_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(started) >= COMMAND_TIMEOUT_MS {
            return Err(Error::Timeout);
        }
        let data = match self.stage {
            Stage::Command => &mut self.cbw[..],
            Stage::DataIn => match self.input {
                Input::External => external,
                Input::Inquiry => &mut self.inquiry[..],
                Input::Sense => &mut self.sense[..],
                Input::Capacity => &mut self.capacity[..],
            },
            Stage::DataOut => external,
            Stage::StatusIn => &mut self.csw[..],
        };
        host.bulk_step(&mut self.run, data)
    }

    fn advance(&mut self, count: usize) -> Result<bool, Error> {
        match self.stage {
            Stage::Command => {
                if count != self.cbw.len() {
                    return Err(Error::Transfer);
                }
                self.actual = 0;
                if self.expected == 0 {
                    self.stage = Stage::StatusIn;
                    self.run = self.data_run(true)?;
                } else if self.cbw[12] & 0x80 != 0 {
                    self.stage = Stage::DataIn;
                    self.run = self.data_run(true)?;
                } else {
                    self.stage = Stage::DataOut;
                    self.run = self.data_run(false)?;
                }
                Ok(false)
            }
            Stage::DataIn | Stage::DataOut => {
                let short_ok = matches!(self.kind, Kind::Inquiry | Kind::Sense);
                if count > self.expected || (count != self.expected && !short_ok) {
                    return Err(Error::Transfer);
                }
                self.actual = count;
                self.stage = Stage::StatusIn;
                self.run = self.data_run(true)?;
                Ok(false)
            }
            Stage::StatusIn => {
                if count != self.csw.len() {
                    return Err(Error::Transfer);
                }
                let signature = u32::from_le_bytes(self.csw[..4].try_into().unwrap());
                let tag = u32::from_le_bytes(self.csw[4..8].try_into().unwrap());
                let residue = u32::from_le_bytes(self.csw[8..12].try_into().unwrap());
                if signature != CSW_SIGNATURE || tag != self.tag || self.actual > self.expected {
                    return Err(Error::Transfer);
                }
                if residue as usize != self.expected - self.actual {
                    return Err(Error::Transfer);
                }
                match self.csw[12] {
                    0 => Ok(true),
                    1 => {
                        if self.kind != Kind::Sense && !self.recovery_used {
                            self.begin_sense()?;
                            Ok(false)
                        } else {
                            self.request_failed = true;
                            Ok(true)
                        }
                    }
                    _ => Err(Error::Transfer),
                }
            }
        }
    }

    fn data_run(&self, input: bool) -> Result<Run, Error> {
        let endpoint = if input {
            self.device.bulk_in
        } else {
            self.device.bulk_out
        };
        Run::new(
            self.route,
            self.device.address,
            endpoint,
            2,
            if input { self.packet_in } else { self.packet_out },
            0,
            input,
            false,
        )
    }

    fn begin_sense(&mut self) -> Result<(), Error> {
        let tag = self.tag.wrapping_add(1).max(1);
        let route = self.route;
        let device = self.device;
        let packet_in = self.packet_in;
        let packet_out = self.packet_out;
        let request = self.request;
        let origin = self.kind;
        let started_ms = self.started_ms;
        let lba = self.lba;
        let recovery_used = self.recovery_used;
        let data_stalled = self.data_stalled;
        let status_retried = self.status_retried;
        let request_failed = self.request_failed;
        *self = Operation::new(
            Kind::Sense, 0, 0, request, tag, route, device, packet_in, packet_out,
        )?;
        self.started_ms = started_ms;
        self.lba = lba;
        self.recovery_used = recovery_used;
        self.data_stalled = data_stalled;
        self.status_retried = status_retried;
        self.request_failed = request_failed;
        self.sense_origin = Some(origin);
        Ok(())
    }
}

/// `length` is the number of bytes to read or write.
fn command(kind: Kind, lba: u64, length: usize) -> ([u8; 16], usize, Input) {
    let mut command = [0u8; 16];
    let (expected, input) = match kind {
        Kind::Inquiry => {
            command[0] = 0x12;
            command[4] = 36;
            (36, Input::Inquiry)
        }
        Kind::TestReady => (0, Input::External),
        Kind::Sense => {
            command[0] = 0x03;
            command[4] = 18;
            (18, Input::Sense)
        }
        Kind::Capacity => {
            command[0] = 0x25;
            (8, Input::Capacity)
        }
        Kind::Read => {
            command[0] = 0x28;
            command[2..6].copy_from_slice(&(lba as u32).to_be_bytes());
            command[7..9].copy_from_slice(&((length / 512) as u16).to_be_bytes());
            (length, Input::External)
        }
        Kind::Write | Kind::Sync => {
            command[0] = if kind == Kind::Write { 0x2a } else { 0x35 };
            command[2..6].copy_from_slice(&(lba as u32).to_be_bytes());
            command[7..9].copy_from_slice(&((length / 512) as u16).to_be_bytes());
            if kind == Kind::Sync {
                command[2..6].fill(0);
                command[7..9].fill(0);
                (0, Input::External)
            } else {
                (length, Input::External)
            }
        }
    };
    (command, expected, input)
}

pub struct Storage {
    route: Route,
    device: Device,
    packet_in: usize,
    packet_out: usize,
    interface: u8,
    init: u8,
    operation: Option<Operation>,
    ready_started_ms: Option<u64>,
    next_ready_ms: u64,
    next_tag: u32,
    name: [u8; 28],
    name_len: usize,
    sectors: u64,
}

impl Storage {
    pub fn parse(info: &DeviceInfo) -> Result<Option<Self>, Error> {
        let Some((device, interface, packet_in, packet_out)) = parse_interfaces(info)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            route: info.route,
            device,
            packet_in,
            packet_out,
            interface,
            init: 0,
            operation: None,
            ready_started_ms: None,
            next_ready_ms: 0,
            next_tag: 1,
            name: [0; 28],
            name_len: 0,
            sectors: 0,
        }))
    }

    pub fn from_info(info: &DeviceInfo) -> Result<Self, Error> {
        Self::parse(info)?.ok_or(Error::Unsupported)
    }

    pub fn sector_count(&self) -> u64 {
        self.sectors
    }

    pub fn busy(&self) -> bool {
        self.operation.is_some()
    }

    pub fn start(&mut self, request: Request, lba: u64, buffer_len: usize) -> Result<(), Error> {
        if self.init != 3 || self.operation.is_some() {
            return Err(Error::Unsupported);
        }
        let valid_length = match request {
            Request::Read | Request::Write => {
                buffer_len % 512 == 0 && (1..=MAX_TRANSFER).contains(&(buffer_len / 512))
            }
            Request::Sync => buffer_len == 0,
        };
        let end = lba.checked_add((buffer_len / 512).max(1) as u64);
        if !valid_length || end.is_none_or(|end| end > self.sectors) {
            return Err(Error::Buffer);
        }
        let kind = match request {
            Request::Read => Kind::Read,
            Request::Write => Kind::Write,
            Request::Sync => Kind::Sync,
        };
        self.start_kind(kind, lba, buffer_len, Some(request))
    }

    fn start_kind(
        &mut self,
        kind: Kind,
        lba: u64,
        length: usize,
        request: Option<Request>,
    ) -> Result<(), Error> {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        self.operation = Some(Operation::new(
            kind,
            lba,
            length,
            request,
            tag,
            self.route,
            self.device,
            self.packet_in,
            self.packet_out,
        )?);
        Ok(())
    }

    /// Performs one packet or one state transition.
    pub fn step(
        &mut self,
        host: &mut impl Host,
        external: &mut [u8],
        now_ms: u64,
    ) -> Result<Progress, Error> {
        if self.init == 4 {
            return Err(Error::Disconnected);
        }
        if self.init == 1 && self.operation.is_none() {
            if let Some(started) = self.ready_started_ms {
                if now_ms.saturating_sub(started) >= READY_TIMEOUT_MS {
                    self.init = 4;
                    log_reject(&format_args!("device did not become ready within 5 seconds"));
                    return Err(Error::Timeout);
                }
            }
            if now_ms < self.next_ready_ms {
                return Ok(Progress::Pending);
            }
        }
        if self.operation.is_none() {
            let kind = match self.init {
                0 => Kind::Inquiry,
                1 => Kind::TestReady,
                2 => Kind::Capacity,
                _ => return Ok(Progress::Pending),
            };
            if kind == Kind::TestReady && self.ready_started_ms.is_none() {
                self.ready_started_ms = Some(now_ms);
            }
            self.start_kind(kind, 0, 0, None)?;
        }
        let mut operation = self.operation.take().ok_or(Error::Transfer)?;
        let result = operation.step(host, external, now_ms);
        let done = match result {
            Ok(Some(count)) => operation.advance(count),
            Ok(None) => {
                self.operation = Some(operation);
                return Ok(Progress::Pending);
            }
            Err(error) => Err(error),
        };
        match done {
            Ok(true) => {}
            Ok(false) => {
                self.operation = Some(operation);
                return Ok(Progress::Pending);
            }
            Err(Error::Stall) => {
                let input = matches!(operation.stage, Stage::DataIn | Stage::StatusIn);
                if matches!(operation.stage, Stage::DataIn | Stage::DataOut) {
                    operation.actual = operation.run.offset();
                    operation.data_stalled = true;
                }
                self.operation = Some(operation);
                if let Err(error) = self.recover_stall(host, input) {
                    self.operation = None;
                    self.init = 4;
                    log_reject(&format_args!("stall recovery failed: {error:?}"));
                    return Err(error);
                }
                return Ok(Progress::Pending);
            }
            Err(error) => {
                self.operation = None;
                self.init = 4;
                log_reject(&format_args!(
                    "command failed: {error:?} kind={:?} stage={:?}",
                    operation.kind, operation.stage
                ));
                return Err(error);
            }
        }
        if operation.request_failed {
            self.operation = None;
            if operation.request.is_some() {
                return Ok(Progress::CommandFailed);
            }
            self.init = 4;
            log_reject(&format_args!("initialization command returned status 1"));
            return Err(Error::Transfer);
        }
        if operation.kind == Kind::Sense {
            let origin = operation.sense_origin.unwrap_or(Kind::Sense);
            self.operation = None;
            if operation.actual < 4 {
                self.init = 4;
                log_reject(&format_args!("short REQUEST SENSE data"));
                return Err(Error::Transfer);
            }
            if operation.request.is_some() {
                return Ok(Progress::CommandFailed);
            }
            let (key, asc) = match operation.sense[0] {
                0x70 | 0x71 if operation.actual >= 14 => {
                    (operation.sense[2] & 0x0f, operation.sense[12])
                }
                0x72 | 0x73 => (operation.sense[1] & 0x0f, operation.sense[2]),
                _ => {
                    self.init = 4;
                    log_reject(&format_args!("invalid REQUEST SENSE format"));
                    return Err(Error::Transfer);
                }
            };
            let retry = origin == Kind::TestReady
                && (key == 6 || (key == 2 && asc == 0x04));
            if retry {
                let started = *self.ready_started_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(started) < READY_TIMEOUT_MS {
                    self.init = 1;
                    self.next_ready_ms = now_ms + READY_RETRY_MS;
                    return Ok(Progress::Pending);
                }
                self.init = 4;
                log_reject(&format_args!("device did not become ready within 5 seconds"));
                return Err(Error::Timeout);
            }
            self.init = 4;
            log_reject(&format_args!(
                "initialization sense key={key} asc={asc:#x}; giving up"
            ));
            return Err(Error::Unsupported);
        }
        if operation.request.is_some() {
            return Ok(Progress::CommandDone);
        }
        match operation.kind {
            Kind::Inquiry => {
                let end = operation.inquiry[16..32]
                    .iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(16);
                let mut end = end;
                while end > 0 && operation.inquiry[16 + end - 1] == b' ' {
                    end -= 1;
                }
                self.name_len = end;
                self.name[..end].copy_from_slice(&operation.inquiry[16..16 + end]);
                self.init = 1;
            }
            Kind::TestReady => self.init = 2,
            Kind::Capacity => {
                let last = u32::from_be_bytes(operation.capacity[..4].try_into().unwrap());
                let block = u32::from_be_bytes(operation.capacity[4..].try_into().unwrap());
                if block != 512 {
                    log_reject(&format_args!("sector size is not 512 bytes"));
                    self.init = 4;
                    return Err(Error::Unsupported);
                }
                if last == u32::MAX {
                    log_reject(&format_args!("capacity exceeds 2 TiB"));
                    self.init = 4;
                    return Err(Error::Unsupported);
                }
                self.sectors = u64::from(last) + 1;
                if self.sectors > MAX_SECTORS {
                    log_reject(&format_args!("capacity exceeds 2 TiB"));
                    self.init = 4;
                    return Err(Error::Unsupported);
                }
                self.init = 3;
                let name = core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("unknown");
                crate::usb_diagnosis::with_log(|log| {
                    log.event(
                        crate::usb_diagnosis::time_ms(),
                        format_args!(
                            "storage name={name} size={} bytes",
                            self.sectors * 512
                        ),
                    )
                });
                return Ok(Progress::Initialized);
            }
            _ => unreachable!(),
        }
        Ok(Progress::Pending)
    }

    fn clear_halt(&self, host: &mut impl Host, input: bool) -> Result<(), Error> {
        let endpoint = if input { self.device.bulk_in } else { self.device.bulk_out };
        let setup = Setup {
            request_type: 0x02,
            request: 1,
            value: 0,
            index: u16::from(endpoint | if input { 0x80 } else { 0 }),
        };
        crate::discovery::control_raw(
            host, self.route, self.device.address, setup.request_type, setup.request,
            setup.value, setup.index, &mut [],
        )?;
        Ok(())
    }

    fn reset_recovery(&mut self, host: &mut impl Host) -> Result<(), Error> {
        let reset = Setup {
            request_type: 0x21,
            request: 0xff,
            value: 0,
            index: u16::from(self.interface),
        };
        crate::discovery::control_raw(
            host, self.route, self.device.address, reset.request_type, reset.request,
            reset.value, reset.index, &mut [],
        )?;
        self.clear_halt(host, true)?;
        self.clear_halt(host, false)?;
        Ok(())
    }

    fn recover_stall(&mut self, host: &mut impl Host, input: bool) -> Result<(), Error> {
        if self.operation.as_ref().is_some_and(|operation| operation.data_stalled) {
            self.clear_halt(host, input)?;
            if let Some(operation) = self.operation.as_mut() {
                operation.data_stalled = false;
                operation.stage = Stage::StatusIn;
                operation.run = operation.data_run(true)?;
            }
            return Ok(());
        }
        if input && self.operation.as_ref().is_some_and(|operation| operation.status_retried) {
            return Err(Error::Stall);
        }
        if input {
            self.clear_halt(host, true)?;
            if let Some(operation) = self.operation.as_mut() {
                operation.status_retried = true;
                operation.run = operation.data_run(true)?;
            }
            return Ok(());
        }
        if self.operation.as_ref().is_some_and(|operation| operation.recovery_used) {
            return Err(Error::Stall);
        }
        if let Some(operation) = self.operation.as_mut() {
            operation.recovery_used = true;
            operation.stage = Stage::Command;
            operation.actual = 0;
            operation.data_stalled = false;
            operation.status_retried = false;
            operation.run = Run::new(
                operation.route,
                operation.device.address,
                operation.device.bulk_out,
                2,
                operation.packet_out,
                0,
                false,
                false,
            )?;
        }
        self.reset_recovery(host)
    }
}

fn parse_interfaces(info: &DeviceInfo) -> Result<Option<(Device, u8, usize, usize)>, Error> {
    if info.configuration_len > crate::discovery::MAX_CONFIGURATION_SIZE {
        return Err(Error::Descriptor);
    }
    if info.configuration_len < 9 || info.route.speed == Speed::Low {
        return Ok(None);
    }
    let bytes = &info.configuration[9..info.configuration_len];
    let mut offset = 0;
    let mut active = false;
    let mut interface = 0;
    let mut input = 0;
    let mut output = 0;
    let mut input_packet = 0;
    let mut output_packet = 0;
    while offset < bytes.len() {
        let len = usize::from(bytes[offset]);
        if len < 2 || offset + len > bytes.len() {
            return Err(Error::Descriptor);
        }
        let descriptor = &bytes[offset..offset + len];
        if descriptor[1] == 4 {
            if active && input != 0 && output != 0 {
                return Ok(Some((
                    Device {
                        address: info.address,
                        bulk_in: input,
                        bulk_out: output,
                    },
                    interface,
                    input_packet,
                    output_packet,
                )));
            }
            if descriptor.len() != 9 {
                return Err(Error::Descriptor);
            }
            active = descriptor[5] == 8;
            if active {
                if descriptor[6] != 6 || descriptor[7] != 0x50 || descriptor[3] != 0 {
                    return Err(Error::Unsupported);
                }
                interface = descriptor[2];
                input = 0;
                output = 0;
                input_packet = 0;
                output_packet = 0;
            }
        } else if active && descriptor[1] == 5 {
            if descriptor.len() != 7 || descriptor[3] != 2 {
                return Err(Error::Unsupported);
            }
            let number = descriptor[2] & 0x0f;
            let packet = u16::from_le_bytes([descriptor[4], descriptor[5]]);
            let valid = if info.route.speed == Speed::High {
                packet == 512
            } else {
                matches!(packet, 8 | 16 | 32 | 64)
            };
            if number == 0 || !valid {
                return Err(Error::Unsupported);
            }
            if descriptor[2] & 0x80 != 0 {
                if input != 0 {
                    return Err(Error::Descriptor);
                }
                input = number;
                input_packet = usize::from(packet);
            } else {
                if output != 0 {
                    return Err(Error::Descriptor);
                }
                output = number;
                output_packet = usize::from(packet);
            }
        }
        offset += len;
    }
    if active && input != 0 && output != 0 {
        return Ok(Some((
            Device {
                address: info.address,
                bulk_in: input,
                bulk_out: output,
            },
            interface,
            input_packet,
            output_packet,
        )));
    }
    if active {
        Err(Error::Unsupported)
    } else {
        Ok(None)
    }
}

fn log_reject(arguments: &core::fmt::Arguments) {
    crate::usb_diagnosis::with_log(|log| {
        log.event(crate::usb_diagnosis::time_ms(), format_args!("storage rejected: {arguments}"))
    });
}
