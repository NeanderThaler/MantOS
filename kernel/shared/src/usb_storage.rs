//! USB mass-storage bulk-only transport, limited to 512-byte sectors.
//!
//! The same for every controller: a [`Transport`] names the device and makes its
//! transfers, a [`StorageHost`] moves them.

use crate::usb::{Descriptors, Error, Setup};

const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
const MAX_SECTORS: u64 = 1 << 32; // 2 TiB with 512-byte sectors.
/// Sectors of one command.
pub const MAX_TRANSFER: usize = 16;
const COMMAND_TIMEOUT_MS: u64 = 5_000;
const READY_TIMEOUT_MS: u64 = 5_000;
const READY_RETRY_MS: u64 = 100;

/// The two bulk endpoints of one device.
pub trait Transport: Copy {
    /// One transfer that can stop after every submission.
    type Transfer;
    fn transfer(&self, input: bool) -> Result<Self::Transfer, Error>;
    /// The bytes that a stalled transfer has moved.
    fn offset(transfer: &Self::Transfer) -> usize;
}

/// The controller.
pub trait StorageHost<T: Transport> {
    /// Carries a transfer on. `Some` with the bytes moved once it is complete.
    fn bulk_step(
        &mut self,
        transport: &T,
        transfer: &mut T::Transfer,
        data: &mut [u8],
    ) -> Result<Option<usize>, Error>;
    /// A control request without data to the device.
    fn request(&mut self, transport: &T, setup: Setup) -> Result<(), Error>;
    /// Lets a stalled endpoint work again, in the device and in the controller.
    fn clear_halt(&mut self, transport: &T, input: bool) -> Result<(), Error>;
    fn log(&mut self, message: core::fmt::Arguments);
}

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
    Sync16,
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

struct Operation<T: Transport> {
    kind: Kind,
    request: Option<Request>,
    lba: u64,
    recovery_used: bool,
    data_stalled: bool,
    status_retried: bool,
    request_failed: bool,
    transport: T,
    tag: u32,
    run: T::Transfer,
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

impl<T: Transport> Operation<T> {
    fn new(
        kind: Kind,
        lba: u64,
        length: usize,
        request: Option<Request>,
        tag: u32,
        transport: T,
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
            Kind::Sync16 => 16,
            _ => 10,
        };
        cbw[14] = cdb_length as u8;
        cbw[15..15 + cdb_length].copy_from_slice(&command[..cdb_length]);
        let run = transport.transfer(false)?;
        Ok(Self {
            kind,
            request,
            lba,
            recovery_used: false,
            data_stalled: false,
            status_retried: false,
            request_failed: false,
            transport,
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
        host: &mut impl StorageHost<T>,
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
        host.bulk_step(&self.transport, &mut self.run, data)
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
                // A device which fails a command may fill up the data and report that
                // none of it counts.
                let residue = residue as usize;
                let failed = self.csw[12] == 1;
                if residue > self.expected || (!failed && residue != self.expected - self.actual) {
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

    fn data_run(&self, input: bool) -> Result<T::Transfer, Error> {
        self.transport.transfer(input)
    }

    fn begin_sense(&mut self) -> Result<(), Error> {
        let tag = self.tag.wrapping_add(1).max(1);
        let transport = self.transport;
        let request = self.request;
        let origin = self.kind;
        let started_ms = self.started_ms;
        let lba = self.lba;
        let recovery_used = self.recovery_used;
        let data_stalled = self.data_stalled;
        let status_retried = self.status_retried;
        let request_failed = self.request_failed;
        *self = Operation::new(
            Kind::Sense, 0, 0, request, tag, transport,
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
        Kind::Write => {
            command[0] = 0x2a;
            command[2..6].copy_from_slice(&(lba as u32).to_be_bytes());
            command[7..9].copy_from_slice(&((length / 512) as u16).to_be_bytes());
            (length, Input::External)
        }
        Kind::Sync => {
            command[0] = 0x35;
            (0, Input::External)
        }
        Kind::Sync16 => {
            // SBC: whole LUN (LBA and count zero), wait for completion (IMMED=0).
            command[0] = 0x91;
            (0, Input::External)
        }
    };
    (command, expected, input)
}

pub struct Storage<T: Transport> {
    transport: T,
    interface: u8,
    init: u8,
    operation: Option<Operation<T>>,
    ready_started_ms: Option<u64>,
    next_ready_ms: u64,
    next_tag: u32,
    name: [u8; 28],
    name_len: usize,
    sectors: u64,
    sync16_fallback: bool,
    sync16_confirmed: bool,
    direct_access: bool,
}

impl<T: Transport> Storage<T> {
    /// A device that has just been configured; `interface` is its storage interface.
    pub fn new(transport: T, interface: u8) -> Self {
        Self {
            transport,
            interface,
            init: 0,
            operation: None,
            ready_started_ms: None,
            next_ready_ms: 0,
            next_tag: 1,
            name: [0; 28],
            name_len: 0,
            sectors: 0,
            sync16_fallback: false,
            sync16_confirmed: false,
            direct_access: false,
        }
    }

    pub fn sector_count(&self) -> u64 {
        self.sectors
    }

    /// Allows one SBC CACHE(16) attempt if CACHE(10) is explicitly unsupported.
    pub fn with_sync16_fallback(mut self) -> Self {
        self.sync16_fallback = true;
        self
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
            Request::Sync if self.sync16_confirmed => Kind::Sync16,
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
            self.transport,
        )?);
        Ok(())
    }

    /// Performs one packet or one state transition.
    pub fn step(
        &mut self,
        host: &mut impl StorageHost<T>,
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
                    log_reject(host, &format_args!("device did not become ready within 5 seconds"));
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
        let original_kind = operation.kind;
        let done = match result {
            Ok(Some(count)) => {
                if operation.request == Some(Request::Sync) && operation.stage == Stage::StatusIn {
                    if count == operation.csw.len() {
                        let csw = &operation.csw;
                        let signature_ok = csw[..4] == CSW_SIGNATURE.to_le_bytes();
                        let tag_ok = csw[4..8] == operation.tag.to_le_bytes();
                        let residue = u32::from_le_bytes(csw[8..12].try_into().unwrap());
                        if csw[12] != 0 || !signature_ok || !tag_ok
                            || residue as usize != operation.expected.saturating_sub(operation.actual)
                        {
                            host.log(format_args!(
                                "storage sync: {:?} CSW status={} residue={residue} signature-ok={signature_ok} tag-ok={tag_ok}",
                                operation.kind, csw[12]
                            ));
                        }
                    } else {
                        host.log(format_args!("storage sync: {:?} short CSW bytes={count}", operation.kind));
                    }
                }
                operation.advance(count)
            }
            Ok(None) => {
                self.operation = Some(operation);
                return Ok(Progress::Pending);
            }
            Err(error) => Err(error),
        };
        match done {
            Ok(true) => {}
            Ok(false) => {
                if original_kind != Kind::Sense && operation.kind == Kind::Sense {
                    self.next_tag = operation.tag.wrapping_add(1).max(1);
                }
                self.operation = Some(operation);
                return Ok(Progress::Pending);
            }
            Err(Error::Stall) => {
                let input = matches!(operation.stage, Stage::DataIn | Stage::StatusIn);
                if operation.request == Some(Request::Sync) {
                    host.log(format_args!("storage sync: stall kind={:?} stage={:?}", operation.kind, operation.stage));
                }
                if matches!(operation.stage, Stage::DataIn | Stage::DataOut) {
                    operation.actual = T::offset(&operation.run);
                    operation.data_stalled = true;
                }
                self.operation = Some(operation);
                if let Err(error) = self.recover_stall(host, input) {
                    self.operation = None;
                    self.init = 4;
                    log_reject(host, &format_args!("stall recovery failed: {error:?}"));
                    return Err(error);
                }
                return Ok(Progress::Pending);
            }
            Err(error) => {
                self.operation = None;
                self.init = 4;
                log_reject(host, &format_args!(
                    "command failed: {error:?} kind={:?} stage={:?}",
                    operation.kind, operation.stage
                ));
                return Err(error);
            }
        }
        if operation.request_failed {
            self.operation = None;
            if operation.request == Some(Request::Sync) {
                host.log(format_args!("storage sync: sense unavailable (ended at {:?}, reset-used={})",
                    operation.kind, operation.recovery_used));
            }
            if operation.request.is_some() {
                return Ok(Progress::CommandFailed);
            }
            self.init = 4;
            log_reject(host, &format_args!("initialization command returned status 1"));
            return Err(Error::Transfer);
        }
        if operation.kind == Kind::Sense {
            let origin = operation.sense_origin.unwrap_or(Kind::Sense);
            self.operation = None;
            if operation.request == Some(Request::Sync) {
                let codes = sense_codes(&operation.sense[..operation.actual]);
                match codes {
                    Some((response, key, asc, ascq)) => host.log(format_args!(
                        "storage sync: REQUEST SENSE response={response:#04x} key={key:#04x} asc={asc:#04x} ascq={ascq:#04x}"
                    )),
                    None => host.log(format_args!("storage sync: incomplete or unknown REQUEST SENSE ({} bytes)", operation.actual)),
                }
                if self.sync16_fallback && self.direct_access && !self.sync16_confirmed
                    && origin == Kind::Sync && !operation.recovery_used && !operation.status_retried
                    && matches!(codes, Some((0x70 | 0x72, 0x05, 0x20, 0x00)))
                {
                    host.log(format_args!("storage sync: CACHE(10) unsupported; trying CACHE(16)"));
                    self.start_kind(Kind::Sync16, 0, 0, Some(Request::Sync))?;
                    // Sense and fallback share the original command's deadline.
                    self.operation.as_mut().unwrap().started_ms = operation.started_ms;
                    return Ok(Progress::Pending);
                }
            }
            if operation.actual < 4 {
                self.init = 4;
                log_reject(host, &format_args!("short REQUEST SENSE data"));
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
                    log_reject(host, &format_args!("invalid REQUEST SENSE format"));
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
                log_reject(host, &format_args!("device did not become ready within 5 seconds"));
                return Err(Error::Timeout);
            }
            self.init = 4;
            log_reject(host, &format_args!(
                "initialization sense key={key} asc={asc:#x}; giving up"
            ));
            return Err(Error::Unsupported);
        }
        if operation.request.is_some() {
            if operation.kind == Kind::Sync16 && !self.sync16_confirmed {
                host.log(format_args!("storage sync: CACHE(16) completed"));
                self.sync16_confirmed = true;
            }
            return Ok(Progress::CommandDone);
        }
        match operation.kind {
            Kind::Inquiry => {
                // PQ=0, PDT=0 and a complete standard INQUIRY response.
                self.direct_access = operation.actual == operation.inquiry.len()
                    && operation.inquiry[0] == 0 && operation.inquiry[3] & 0x0f == 2
                    && operation.inquiry[4] >= 31;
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
                    log_reject(host, &format_args!("sector size is not 512 bytes"));
                    self.init = 4;
                    return Err(Error::Unsupported);
                }
                if last == u32::MAX {
                    log_reject(host, &format_args!("capacity exceeds 2 TiB"));
                    self.init = 4;
                    return Err(Error::Unsupported);
                }
                self.sectors = u64::from(last) + 1;
                if self.sectors > MAX_SECTORS {
                    log_reject(host, &format_args!("capacity exceeds 2 TiB"));
                    self.init = 4;
                    return Err(Error::Unsupported);
                }
                self.init = 3;
                let name = core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("unknown");
                host.log(format_args!("storage name={name} size={} bytes", self.sectors * 512));
                return Ok(Progress::Initialized);
            }
            _ => unreachable!(),
        }
        Ok(Progress::Pending)
    }

    fn reset_recovery(&mut self, host: &mut impl StorageHost<T>) -> Result<(), Error> {
        let reset = Setup {
            request_type: 0x21,
            request: 0xff,
            value: 0,
            index: u16::from(self.interface),
        };
        host.request(&self.transport, reset)?;
        host.clear_halt(&self.transport, true)?;
        host.clear_halt(&self.transport, false)?;
        Ok(())
    }

    fn recover_stall(&mut self, host: &mut impl StorageHost<T>, input: bool) -> Result<(), Error> {
        if self.operation.as_ref().is_some_and(|operation| operation.data_stalled) {
            host.clear_halt(&self.transport, input)?;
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
            host.clear_halt(&self.transport, true)?;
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
            operation.run = operation.data_run(false)?;
        }
        self.reset_recovery(host)
    }
}

/// The storage interface of a device and its two bulk endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoints {
    pub configuration: u8,
    pub interface: u8,
    /// Endpoint numbers without the direction bit.
    pub input: u8,
    pub output: u8,
    pub input_packet: usize,
    pub output_packet: usize,
}

/// Finds the storage interface in a configuration descriptor. `valid_packet` tells
/// the packet sizes that a bulk endpoint may have at the speed of the device.
pub fn find_storage(
    configuration: &[u8],
    valid_packet: impl Fn(u16) -> bool,
) -> Result<Option<Endpoints>, Error> {
    let Some(bytes) = configuration.get(9..) else {
        return Ok(None);
    };
    let mut descriptors = Descriptors::new(bytes);
    let mut active = false;
    let mut interface = 0;
    let mut input = 0;
    let mut output = 0;
    let mut input_packet = 0;
    let mut output_packet = 0;
    while let Some(descriptor) = descriptors.next() {
        let descriptor = descriptor?;
        if descriptor[1] == 4 {
            if active && input != 0 && output != 0 {
                return Ok(Some(Endpoints {
                    configuration: configuration[5],
                    interface,
                    input,
                    output,
                    input_packet,
                    output_packet,
                }));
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
            if number == 0 || !valid_packet(packet) {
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
    }
    if active && input != 0 && output != 0 {
        return Ok(Some(Endpoints {
            configuration: configuration[5],
            interface,
            input,
            output,
            input_packet,
            output_packet,
        }));
    }
    if active {
        Err(Error::Unsupported)
    } else {
        Ok(None)
    }
}

fn log_reject<T: Transport>(host: &mut impl StorageHost<T>, arguments: &core::fmt::Arguments) {
    host.log(format_args!("storage rejected: {arguments}"));
}

/// Decode only fields actually returned and declared by the device. The VALID
/// bit in fixed sense applies to its information field, not the sense codes.
fn sense_codes(bytes: &[u8]) -> Option<(u8, u8, u8, u8)> {
    let response = bytes.first()? & 0x7f;
    match response {
        0x70 | 0x71 if bytes.len() >= 14 && bytes[7] >= 6 => {
            Some((response, bytes[2] & 0x0f, bytes[12], bytes[13]))
        }
        0x72 | 0x73 if bytes.len() >= 8 => {
            Some((response, bytes[1] & 0x0f, bytes[2], bytes[3]))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[derive(Clone, Copy)]
    struct Pipe;

    impl Transport for Pipe {
        type Transfer = bool;

        fn transfer(&self, input: bool) -> Result<bool, Error> {
            Ok(input)
        }

        fn offset(_: &bool) -> usize {
            0
        }
    }

    /// A device which fails its first read with data that fills the whole request,
    /// and gives no reason that anybody waits for.
    #[derive(Default)]
    struct Device {
        command: u8,
        tag: [u8; 4],
        length: u32,
        data_sent: bool,
        reads: u32,
        reject_sync: bool,
        reject_sync16: bool,
        sync10_count: usize,
        sync16_count: usize,
        peripheral: u8,
        sense_asc: Option<u8>,
        phase_error: bool,
        sync_status_stalls: u8,
        clears: u8,
        sense_requests: u8,
        sense_len: Option<usize>,
        logs: std::vec::Vec<std::string::String>,
    }

    impl StorageHost<Pipe> for Device {
        fn bulk_step(
            &mut self,
            _: &Pipe,
            input: &mut bool,
            data: &mut [u8],
        ) -> Result<Option<usize>, Error> {
            if !*input {
                self.tag.copy_from_slice(&data[4..8]);
                self.length = u32::from_le_bytes(data[8..12].try_into().unwrap());
                self.command = data[15];
                self.data_sent = false;
                self.reads += u32::from(self.command == 0x28);
                if self.command == 0x35 {
                    self.sync10_count += 1;
                    assert_eq!(&data[8..15], &[0, 0, 0, 0, 0, 0, 10]);
                    assert_eq!(&data[15..25], &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                } else if self.command == 0x91 {
                    self.sync16_count += 1;
                    assert_eq!(&data[8..15], &[0, 0, 0, 0, 0, 0, 16]);
                    assert_eq!(data[15], 0x91);
                    assert_eq!(data[16..31], [0; 15]);
                } else if self.command == 0x03 {
                    self.sense_requests += 1;
                }
                return Ok(Some(data.len()));
            }
            if self.length != 0 && !self.data_sent {
                self.data_sent = true;
                data.fill(0);
                if self.command == 0x12 {
                    data[0] = self.peripheral;
                    data[3] = 2;
                    data[4] = 31;
                } else if self.command == 0x25 {
                    data[3] = 99;
                    data[6] = 2;
                } else if self.command == 0x03 {
                    data[0] = 0xf0;
                    data[2] = 5;
                    data[7] = 10;
                    data[12] = self.sense_asc.unwrap_or(0x20);
                    return Ok(Some(self.sense_len.unwrap_or(data.len())));
                }
                return Ok(Some(data.len()));
            }
            if self.command == 0x35 && self.sync_status_stalls != 0 {
                self.sync_status_stalls -= 1;
                return Err(Error::Stall);
            }
            let failed = (self.command == 0x28 && self.reads == 1)
                || (self.command == 0x35 && self.reject_sync)
                || (self.command == 0x91 && self.reject_sync16);
            data[..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
            data[4..8].copy_from_slice(&self.tag);
            let residue = if failed { self.length } else if self.command == 0x03 {
                self.length - self.sense_len.unwrap_or(18) as u32
            } else { 0 };
            data[8..12].copy_from_slice(&residue.to_le_bytes());
            data[12] = if self.phase_error && self.command == 0x35 { 2 } else { u8::from(failed) };
            Ok(Some(13))
        }

        fn request(&mut self, _: &Pipe, _: Setup) -> Result<(), Error> {
            Ok(())
        }

        fn clear_halt(&mut self, _: &Pipe, input: bool) -> Result<(), Error> {
            assert!(input);
            self.clears += 1;
            Ok(())
        }

        fn log(&mut self, message: core::fmt::Arguments) { self.logs.push(std::format!("{message}")); }
    }

    fn until(
        storage: &mut Storage<Pipe>,
        device: &mut Device,
        data: &mut [u8],
    ) -> Result<Progress, Error> {
        for _ in 0..100 {
            match storage.step(device, data, 0)? {
                Progress::Pending => {}
                progress => return Ok(progress),
            }
        }
        Err(Error::Timeout)
    }

    #[test]
    fn a_failed_command_with_filled_up_data_keeps_the_device() {
        let (mut storage, mut device) = (Storage::new(Pipe, 0), Device::default());
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
        let mut sector = [0; 512];
        storage.start(Request::Read, 0, 512).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut sector), Ok(Progress::CommandFailed));
        storage.start(Request::Read, 0, 512).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut sector), Ok(Progress::CommandDone));
    }

    #[test]
    fn a_rejected_cache_sync_is_a_failed_command_and_leaves_storage_usable() {
        let mut storage = Storage::new(Pipe, 0);
        let mut device = Device { reject_sync: true, reads: 1, ..Device::default() };
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
        storage.start(Request::Sync, 0, 0).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::CommandFailed));
        assert_eq!(device.sense_requests, 1);
        assert!(device.logs.iter().any(|line| line.contains("Sync CSW status=1 residue=0")));
        assert!(device.logs.iter().any(|line| line.contains("key=0x05 asc=0x20 ascq=0x00")));
        storage.start(Request::Read, 0, 512).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut [0; 512]), Ok(Progress::CommandDone));
    }

    #[test]
    fn sync_phase_error_does_not_send_sense_or_report_success() {
        let mut storage = Storage::new(Pipe, 0);
        let mut device = Device { phase_error: true, ..Device::default() };
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
        storage.start(Request::Sync, 0, 0).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut []), Err(Error::Transfer));
        assert_eq!(device.sense_requests, 0);
        assert!(device.logs.iter().any(|line| line.contains("Sync CSW status=2")));
    }

    #[test]
    fn short_sense_never_fills_missing_codes_with_zeroes() {
        let mut storage = Storage::new(Pipe, 0);
        let mut device = Device { reject_sync: true, sense_len: Some(13), ..Device::default() };
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
        storage.start(Request::Sync, 0, 0).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::CommandFailed));
        assert!(device.logs.iter().any(|line| line.contains("unknown REQUEST SENSE (13 bytes)")));
        assert_eq!(sense_codes(&[0x72, 5, 0x24, 1, 0, 0, 0, 0]), Some((0x72, 5, 0x24, 1)));
        assert_eq!(sense_codes(&[0x72, 5, 0x24, 1]), None);
    }

    #[test]
    fn sync_status_stall_has_only_one_clear_and_retry() {
        let mut storage = Storage::new(Pipe, 0);
        let mut device = Device { sync_status_stalls: 2, ..Device::default() };
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
        storage.start(Request::Sync, 0, 0).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut []), Err(Error::Stall));
        assert_eq!((device.clears, device.sense_requests), (1, 0));
        assert!(device.logs.iter().any(|line| line.contains("stall kind=Sync stage=StatusIn")));
    }

    #[test]
    fn direct_access_uses_sync16_only_after_explicit_rejection_and_success() {
        let mut storage = Storage::new(Pipe, 0).with_sync16_fallback();
        let mut device = Device { reject_sync: true, ..Device::default() };
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
        for _ in 0..2 {
            storage.start(Request::Sync, 0, 0).unwrap();
            assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::CommandDone));
        }
        assert_eq!((device.sync10_count, device.sync16_count, device.sense_requests), (1, 2, 1));
        device.reject_sync16 = true;
        storage.start(Request::Sync, 0, 0).unwrap();
        assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::CommandFailed));
        assert_eq!((device.sync10_count, device.sync16_count), (1, 3));
    }

    #[test]
    fn fallback_refuses_wrong_sense_device_transport_and_second_rejection() {
        for (peripheral, asc, length, phase, stalls, attempts, result) in [
            (5, 0x20, 18, false, 0, 0, Ok(Progress::CommandFailed)),
            (0x20, 0x20, 18, false, 0, 0, Ok(Progress::CommandFailed)),
            (0, 0x24, 18, false, 0, 0, Ok(Progress::CommandFailed)),
            (0, 0x20, 13, false, 0, 0, Ok(Progress::CommandFailed)),
            (0, 0x20, 18, true, 0, 0, Err(Error::Transfer)),
            (0, 0x20, 18, false, 1, 0, Ok(Progress::CommandFailed)),
            (0, 0x20, 18, false, 0, 1, Ok(Progress::CommandFailed)),
        ] {
            let mut storage = Storage::new(Pipe, 0).with_sync16_fallback();
            let mut device = Device {
                peripheral, sense_asc: Some(asc), sense_len: Some(length), phase_error: phase,
                sync_status_stalls: stalls, reject_sync: true, reject_sync16: true, ..Device::default()
            };
            assert_eq!(until(&mut storage, &mut device, &mut []), Ok(Progress::Initialized));
            storage.start(Request::Sync, 0, 0).unwrap();
            assert_eq!(until(&mut storage, &mut device, &mut []), result);
            assert_eq!(device.sync16_count, attempts);
            assert!(!storage.sync16_confirmed);
        }
    }
}
