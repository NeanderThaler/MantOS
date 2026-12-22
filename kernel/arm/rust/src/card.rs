//! Allocation-free native-SD discovery and CSD geometry modeling.
//!
//! This is a protocol model, not a BCM2835 hardware driver. It performs no
//! MMIO access, sector transfer, allocation, sleeping, or wall-clock timing.
//! The caller supplies a nonblocking command transport and a settling callback.
//! A transport returns `Ok(None)` while a command or settling operation is
//! pending; repeating the same operation polls it. The whole discovery is bounded
//! by [`DISCOVERY_TIMEOUT_US`] when the transport has a clock, and by one
//! caller-provided poll budget otherwise.
//!
//! Long responses use Linux/Bcm2835 `resp[0..3]` order: `resp[0]` contains
//! CSD/CID bits 127:96 and `resp[3]` contains bits 31:0. A BCM2835 adapter must
//! reverse SDRSP0..SDRSP3 when filling this array. Wire CRC, start/end-bit, and
//! busy-line handling belong to the transport; this module validates response
//! kinds, R1/R3 status payloads, OCR, RCA, and CSD geometry. The register-level
//! `sdhost::SdHostCardTransport` adapter supplies these command response classes;
//! pin mux, clock/power setup, and settling remain caller-provided.

pub const SECTOR_SIZE: u64 = 512;

pub const CMD0: u8 = 0;
pub const CMD2: u8 = 2;
pub const CMD3: u8 = 3;
pub const CMD7: u8 = 7;
pub const CMD8: u8 = 8;
pub const CMD9: u8 = 9;
pub const CMD41: u8 = 41;
pub const CMD55: u8 = 55;

pub const R1_ERROR_MASK: u32 = 0xfff9_a000;
pub const R1_ILLEGAL_COMMAND: u32 = 1 << 22;
pub const R1_APP_CMD: u32 = 1 << 5;

pub const OCR_POWER_UP_COMPLETE: u32 = 1 << 31;
pub const OCR_CCS: u32 = 1 << 30;
pub const OCR_S18A: u32 = 1 << 24;
pub const OCR_UNSUPPORTED_MASK: u32 = (1 << 29) | OCR_S18A;
pub const OCR_VOLTAGE_33: u32 = 0x0030_0000;
pub const DEFAULT_ACMD41_OCR: u32 = OCR_CCS | OCR_VOLTAGE_33;

const CMD8_ARGUMENT: u32 = 0x0000_01aa;
// Bits 29 (UHS-II), 28 (XPC), and 24 (S18A) are known OCR fields. The
// discovery policy rejects unsupported 29/24 below. Bits 7--14 are low-voltage
// ranges that a card may advertise and this host never selects. Everything else
// outside the voltage window is malformed.
const OCR_RESERVED_MASK: u32 = 0x0e00_007f;
const OCR_VOLTAGE_MASK: u32 = 0x00ff_8000;
const R1_RESERVED_MASK: u32 = 0x0000_001f;
const MAX_STANDARD_CAPACITY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_BLOCK_ADDRESSABLE_SECTORS: u64 = u32::MAX as u64 + 1;

/// Limit for one clocked discovery. Cards may need a full second for ACMD41.
pub const DISCOVERY_TIMEOUT_US: u32 = 2_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportError {
    Failed,
}

/// A completed native-SD command response.
///
/// `R6` and `R7` contain their 32-bit response payloads. `R2` contains four
/// words in the Linux order described at module level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Response {
    NoResponse,
    R1(u32),
    R2([u32; 4]),
    R3(u32),
    R6(u32),
    R7(u32),
}

/// Caller-provided nonblocking native-SD command and settling operations.
///
/// Implementations must return promptly. `Ok(None)` from `try_command` means
/// that the same command is still pending and must be polled again. `Ok(false)`
/// from `try_settle` has the analogous meaning for a settling state. No method
/// may sleep or wait for a wall-clock deadline.
pub trait CardTransport {
    fn try_command(
        &mut self,
        command: u8,
        argument: u32,
    ) -> Result<Option<Response>, TransportError>;

    fn try_settle(&mut self, state: SettleState) -> Result<bool, TransportError>;

    /// A wrapping microsecond clock; when present it replaces the poll budget.
    fn micros(&mut self) -> Option<u32> {
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettleState {
    PowerUp,
    AfterReset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiscoveryOptions {
    /// Total transport/settling poll budget for one discovery attempt.
    pub max_polls: usize,
    /// Attempt CMD8. An illegal-command response selects legacy SD init.
    /// Skipping CMD8 requests standard-capacity initialization only.
    pub probe_cmd8: bool,
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            max_polls: 64,
            probe_cmd8: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardError {
    TransportFailed,
    Timeout,
    UnexpectedResponse(u8),
    MalformedResponse(u8),
    CommandFailed(u8, u32),
    UnsupportedCard,
    UnsupportedCsd(u8),
    InvalidGeometry,
    CapacityOverflow,
    InvalidRca,
    OutOfBounds,
    AddressTooLarge,
    OffsetOverflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rca {
    pub rca: u16,
    pub status: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InterfaceCondition {
    pub voltage: u8,
    pub echo: u8,
}

/// Validates an R1 status word and returns it unchanged when no error is set.
pub fn parse_r1(command: u8, status: u32) -> Result<u32, CardError> {
    if status & R1_RESERVED_MASK != 0 {
        return Err(CardError::MalformedResponse(command));
    }
    if status & R1_ERROR_MASK != 0 {
        Err(CardError::CommandFailed(command, status))
    } else {
        Ok(status)
    }
}

/// Validates the reserved bits in an R3 OCR response.
pub fn parse_r3(command: u8, ocr: u32) -> Result<u32, CardError> {
    if ocr & OCR_RESERVED_MASK != 0 {
        Err(CardError::MalformedResponse(command))
    } else {
        Ok(ocr)
    }
}

/// Parses the RCA and the status subset present in an R6 response.
pub fn parse_r6(response: u32) -> Result<Rca, CardError> {
    let rca = (response >> 16) as u16;
    let status = response as u16;
    if rca == 0 {
        return Err(CardError::InvalidRca);
    }
    Ok(Rca { rca, status })
}

/// Parses and validates a CMD8 R7 voltage/echo payload.
pub fn parse_r7(response: u32) -> Result<InterfaceCondition, CardError> {
    if response & 0xffff_f000 != 0 {
        return Err(CardError::MalformedResponse(CMD8));
    }
    let voltage = ((response >> 8) & 0x0f) as u8;
    let echo = response as u8;
    if echo != 0xaa {
        return Err(CardError::MalformedResponse(CMD8));
    }
    // The request uses VHS bit 0 (2.7--3.6 V). A card may report additional
    // ranges, but it must include the requested range.
    if voltage & 0x1 == 0 {
        return Err(CardError::UnsupportedCard);
    }
    Ok(InterfaceCondition { voltage, echo })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CsdVersion {
    V1,
    V2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CsdV1 {
    pub read_block_length: u8,
    pub c_size: u16,
    pub c_size_mult: u8,
    pub capacity_bytes: u64,
    pub sector_count: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CsdV2 {
    pub c_size: u32,
    pub capacity_bytes: u64,
    pub sector_count: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Csd {
    V1(CsdV1),
    V2(CsdV2),
}

impl Csd {
    pub fn version(&self) -> CsdVersion {
        match self {
            Self::V1(_) => CsdVersion::V1,
            Self::V2(_) => CsdVersion::V2,
        }
    }

    pub fn capacity_bytes(&self) -> u64 {
        match self {
            Self::V1(csd) => csd.capacity_bytes,
            Self::V2(csd) => csd.capacity_bytes,
        }
    }

    pub fn sector_count(&self) -> u64 {
        match self {
            Self::V1(csd) => csd.sector_count,
            Self::V2(csd) => csd.sector_count,
        }
    }

    /// Standard-capacity cards use byte addresses; CSD v2 cards use sectors.
    pub fn block_addressing(&self) -> bool {
        matches!(self, Self::V2(_))
    }

    pub fn read_block_length(&self) -> u8 {
        match self {
            Self::V1(csd) => csd.read_block_length,
            Self::V2(_) => 9,
        }
    }

    /// Converts a 512-byte sector number to the argument used by later commands.
    /// This performs no sector read or other transport operation.
    pub fn sector_argument(&self, lba: u64) -> Result<u32, CardError> {
        if lba >= self.sector_count() {
            return Err(CardError::OutOfBounds);
        }
        let address = if self.block_addressing() {
            lba
        } else {
            lba.checked_mul(SECTOR_SIZE)
                .ok_or(CardError::OffsetOverflow)?
        };
        u32::try_from(address).map_err(|_| CardError::AddressTooLarge)
    }
}

/// Parses CSD v1/v2 fields using checked capacity and sector arithmetic.
pub fn parse_csd(raw: [u32; 4]) -> Result<Csd, CardError> {
    let structure = field(&raw, 126, 2)? as u8;
    match structure {
        0 => parse_csd_v1(raw),
        1 => parse_csd_v2(raw),
        other => Err(CardError::UnsupportedCsd(other)),
    }
}

fn parse_csd_v1(raw: [u32; 4]) -> Result<Csd, CardError> {
    let read_block_length = field(&raw, 80, 4)? as u8;
    // READ_BL_LEN values below 9 are reserved. Larger values are checked by
    // the capacity arithmetic and the standard-capacity address limit below.
    if read_block_length < 9 {
        return Err(CardError::InvalidGeometry);
    }
    let c_size = field(&raw, 62, 12)? as u16;
    let c_size_mult = field(&raw, 47, 3)? as u8;
    let block_size = 1u64
        .checked_shl(read_block_length as u32)
        .ok_or(CardError::CapacityOverflow)?;
    let multiplier = 1u64
        .checked_shl(c_size_mult as u32 + 2)
        .ok_or(CardError::CapacityOverflow)?;
    let capacity_bytes = (c_size as u64 + 1)
        .checked_mul(multiplier)
        .and_then(|value| value.checked_mul(block_size))
        .ok_or(CardError::CapacityOverflow)?;
    let sector_count = checked_sector_count(capacity_bytes)?;
    if capacity_bytes > MAX_STANDARD_CAPACITY_BYTES {
        return Err(CardError::CapacityOverflow);
    }
    Ok(Csd::V1(CsdV1 {
        read_block_length,
        c_size,
        c_size_mult,
        capacity_bytes,
        sector_count,
    }))
}

fn parse_csd_v2(raw: [u32; 4]) -> Result<Csd, CardError> {
    let c_size = field(&raw, 48, 22)?;
    let sector_count = (c_size as u64 + 1)
        .checked_shl(10)
        .ok_or(CardError::CapacityOverflow)?;
    if sector_count > MAX_BLOCK_ADDRESSABLE_SECTORS {
        return Err(CardError::CapacityOverflow);
    }
    let capacity_bytes = sector_count
        .checked_mul(SECTOR_SIZE)
        .ok_or(CardError::CapacityOverflow)?;
    if sector_count == 0 || capacity_bytes == 0 {
        return Err(CardError::InvalidGeometry);
    }
    Ok(Csd::V2(CsdV2 {
        c_size,
        capacity_bytes,
        sector_count,
    }))
}

fn checked_sector_count(capacity_bytes: u64) -> Result<u64, CardError> {
    if capacity_bytes == 0 || capacity_bytes % SECTOR_SIZE != 0 {
        return Err(CardError::InvalidGeometry);
    }
    let sector_count = capacity_bytes / SECTOR_SIZE;
    if sector_count == 0 {
        Err(CardError::InvalidGeometry)
    } else {
        Ok(sector_count)
    }
}

/// Extracts a little-endian bit field from Linux-ordered response words.
/// `start` is the field's least-significant bit number and `size` is its width.
fn field(raw: &[u32; 4], start: u8, size: u8) -> Result<u32, CardError> {
    let end = start as u16 + size as u16;
    if size == 0 || size > 32 || end > 128 {
        return Err(CardError::InvalidGeometry);
    }
    let mut value = 0u32;
    for index in 0..size {
        let position = start as u16 + index as u16;
        let word = 3 - (position / 32) as usize;
        let shift = (position % 32) as u32;
        let bit = (raw[word] >> shift) & 1;
        value |= bit << index;
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiscoveredCard {
    pub cid: [u32; 4],
    pub rca: u16,
    pub ocr: u32,
    pub csd: Csd,
}

impl DiscoveredCard {
    pub fn sector_count(&self) -> u64 {
        self.csd.sector_count()
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.csd.capacity_bytes()
    }

    pub fn block_addressing(&self) -> bool {
        self.csd.block_addressing()
    }

    pub fn sector_argument(&self, lba: u64) -> Result<u32, CardError> {
        self.csd.sector_argument(lba)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscoveryPhase {
    Idle,
    Discovering,
    Selected,
    Failed,
}

/// One bounded discovery attempt over a caller-provided transport.
pub struct CardDiscovery<T> {
    transport: T,
    options: DiscoveryOptions,
    phase: DiscoveryPhase,
    card: Option<DiscoveredCard>,
}

impl<T: CardTransport> CardDiscovery<T> {
    pub fn new(transport: T, max_polls: usize) -> Self {
        Self::with_options(
            transport,
            DiscoveryOptions {
                max_polls,
                ..DiscoveryOptions::default()
            },
        )
    }

    pub fn with_options(transport: T, options: DiscoveryOptions) -> Self {
        Self {
            transport,
            options,
            phase: DiscoveryPhase::Idle,
            card: None,
        }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub fn phase(&self) -> DiscoveryPhase {
        self.phase
    }

    pub fn card(&self) -> Option<&DiscoveredCard> {
        self.card.as_ref()
    }

    /// Runs CMD0, optional CMD8, bounded CMD55/ACMD41, CMD2, CMD3, CMD9,
    /// and CMD7. A successful second call returns the cached model without I/O.
    pub fn discover(&mut self) -> Result<DiscoveredCard, CardError> {
        if let Some(card) = self.card {
            return Ok(card);
        }
        self.phase = DiscoveryPhase::Discovering;
        match self.discover_inner() {
            Ok(card) => {
                self.card = Some(card);
                self.phase = DiscoveryPhase::Selected;
                Ok(card)
            }
            Err(error) => {
                self.phase = DiscoveryPhase::Failed;
                Err(error)
            }
        }
    }

    fn discover_inner(&mut self) -> Result<DiscoveredCard, CardError> {
        let mut poll = Poll::new(&mut self.transport, self.options.max_polls);
        poll.settle(SettleState::PowerUp)?;
        expect_no_response(poll.command(CMD0, 0)?)?;
        poll.settle(SettleState::AfterReset)?;

        let mut request_ocr = if self.options.probe_cmd8 {
            DEFAULT_ACMD41_OCR
        } else {
            OCR_VOLTAGE_33
        };
        if self.options.probe_cmd8 {
            match probe_cmd8(&mut poll)? {
                Cmd8Result::Supported => request_ocr |= OCR_CCS,
                Cmd8Result::Legacy => request_ocr &= !OCR_CCS,
            }
        }
        let ocr = app_init(&mut poll, request_ocr)?;
        let cid = expect_r2(poll.command(CMD2, 0)?, CMD2)?;
        let rca = expect_r6(poll.command(CMD3, 0)?)?.rca;
        let rca_argument = (rca as u32) << 16;
        let raw_csd = expect_r2(poll.command(CMD9, rca_argument)?, CMD9)?;
        let csd = parse_csd(raw_csd)?;
        if csd.block_addressing() != (ocr & OCR_CCS != 0) {
            return Err(CardError::InvalidGeometry);
        }
        expect_r1(poll.command(CMD7, rca_argument)?, CMD7)?;

        Ok(DiscoveredCard { cid, rca, ocr, csd })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cmd8Result {
    Supported,
    Legacy,
}

fn probe_cmd8<T: CardTransport>(poll: &mut Poll<T>) -> Result<Cmd8Result, CardError> {
    match poll.command(CMD8, CMD8_ARGUMENT)? {
        Response::R7(response) => {
            parse_r7(response)?;
            Ok(Cmd8Result::Supported)
        }
        Response::R1(status) => {
            if status & R1_RESERVED_MASK != 0 {
                return Err(CardError::MalformedResponse(CMD8));
            }
            let errors = status & R1_ERROR_MASK;
            if errors == R1_ILLEGAL_COMMAND {
                Ok(Cmd8Result::Legacy)
            } else if errors != 0 {
                Err(CardError::CommandFailed(CMD8, status))
            } else {
                Err(CardError::UnexpectedResponse(CMD8))
            }
        }
        _ => Err(CardError::UnexpectedResponse(CMD8)),
    }
}

fn app_init<T: CardTransport>(poll: &mut Poll<T>, request: u32) -> Result<u32, CardError> {
    loop {
        let status = expect_r1(poll.command(CMD55, 0)?, CMD55)?;
        if status & R1_APP_CMD == 0 {
            return Err(CardError::UnsupportedCard);
        }
        let ocr = parse_r3(CMD41, expect_r3(poll.command(CMD41, request)?)?)?;
        if ocr & OCR_UNSUPPORTED_MASK != 0 {
            return Err(CardError::UnsupportedCard);
        }
        if ocr & OCR_POWER_UP_COMPLETE == 0 {
            continue;
        }
        let returned_voltage = ocr & OCR_VOLTAGE_MASK;
        if returned_voltage & request & OCR_VOLTAGE_33 == 0
            || (request & OCR_CCS == 0 && ocr & OCR_CCS != 0)
        {
            return Err(CardError::UnsupportedCard);
        }
        return Ok(ocr);
    }
}

fn expect_no_response(response: Response) -> Result<(), CardError> {
    match response {
        Response::NoResponse => Ok(()),
        _ => Err(CardError::UnexpectedResponse(CMD0)),
    }
}

fn expect_r1(response: Response, command: u8) -> Result<u32, CardError> {
    match response {
        Response::R1(status) => parse_r1(command, status),
        _ => Err(CardError::UnexpectedResponse(command)),
    }
}

fn expect_r2(response: Response, command: u8) -> Result<[u32; 4], CardError> {
    match response {
        Response::R2(raw) => Ok(raw),
        _ => Err(CardError::UnexpectedResponse(command)),
    }
}

fn expect_r3(response: Response) -> Result<u32, CardError> {
    match response {
        Response::R3(ocr) => Ok(ocr),
        _ => Err(CardError::UnexpectedResponse(CMD41)),
    }
}

fn expect_r6(response: Response) -> Result<Rca, CardError> {
    match response {
        Response::R6(response) => parse_r6(response),
        _ => Err(CardError::UnexpectedResponse(CMD3)),
    }
}

struct Poll<'a, T> {
    transport: &'a mut T,
    remaining: usize,
    started: Option<u32>,
}

impl<'a, T: CardTransport> Poll<'a, T> {
    fn new(transport: &'a mut T, max_polls: usize) -> Self {
        let started = transport.micros();
        Self {
            transport,
            remaining: max_polls,
            started,
        }
    }

    fn charge(&mut self) -> Result<(), CardError> {
        if let (Some(started), Some(now)) = (self.started, self.transport.micros()) {
            return if now.wrapping_sub(started) < DISCOVERY_TIMEOUT_US {
                Ok(())
            } else {
                Err(CardError::Timeout)
            };
        }
        self.remaining = self.remaining.checked_sub(1).ok_or(CardError::Timeout)?;
        Ok(())
    }

    fn command(&mut self, command: u8, argument: u32) -> Result<Response, CardError> {
        loop {
            self.charge()?;
            match self.transport.try_command(command, argument) {
                Ok(Some(response)) => return Ok(response),
                Ok(None) => continue,
                Err(_) => return Err(CardError::TransportFailed),
            }
        }
    }

    fn settle(&mut self, state: SettleState) -> Result<(), CardError> {
        loop {
            self.charge()?;
            match self.transport.try_settle(state) {
                Ok(true) => return Ok(()),
                Ok(false) => continue,
                Err(_) => return Err(CardError::TransportFailed),
            }
        }
    }
}
