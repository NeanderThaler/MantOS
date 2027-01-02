//! Offline BCM2835 SD-host register state machine for CMD17 reads and CMD24 writes.
//!
//! This is a protocol model, not a BCM2835 hardware driver. It never
//! dereferences an MMIO address. The caller supplies register access. Polling is
//! bounded by [`OPERATION_TIMEOUT_US`] when that access has a clock, and by a
//! register-read budget otherwise.
//!
//! Writes are refused until [`SdHost::allow_writes`] names the exact sectors.
//! The feature `sd-modules` does not compile the write code at all.
//!
//! Controller initialization does not discover or select a card. The optional
//! `SdHostCardTransport` adapter issues command-only native-SD commands through
//! `RegisterIo`; settling remains an explicit caller callback because register
//! access cannot provide wall-clock delays. CSD/RCA parsing and discovery belong
//! to `card.rs`; `SdHost` applies the resulting geometry without doing I/O.

pub use crate::block::SECTOR_SIZE;
use crate::block::{sector_byte_range, BlockDevice, BlockError, Sector};

pub const CONTROLLER_BASE: u32 = 0x2020_2000;

pub const SDCMD: u32 = 0x00;
pub const SDARG: u32 = 0x04;
pub const SDTOUT: u32 = 0x08;
pub const SDCDIV: u32 = 0x0c;
pub const SDRSP0: u32 = 0x10;
pub const SDRSP1: u32 = 0x14;
pub const SDRSP2: u32 = 0x18;
pub const SDRSP3: u32 = 0x1c;
pub const SDHSTS: u32 = 0x20;
pub const SDVDD: u32 = 0x30;
pub const SDEDM: u32 = 0x34;
pub const SDHCFG: u32 = 0x38;
pub const SDHBCT: u32 = 0x3c;
pub const SDDATA: u32 = 0x40;
pub const SDHBLC: u32 = 0x50;

pub const SDCDIV_MAX_CDIV: u32 = 0x7ff;

pub const SDCMD_NEW_FLAG: u32 = 0x8000;
pub const SDCMD_FAIL_FLAG: u32 = 0x4000;
pub const SDCMD_BUSYWAIT: u32 = 0x800;
pub const SDCMD_NO_RESPONSE: u32 = 0x400;
pub const SDCMD_LONG_RESPONSE: u32 = 0x200;
pub const SDCMD_WRITE_CMD: u32 = 0x80;
pub const SDCMD_READ_CMD: u32 = 0x40;
pub const SDCMD_CMD_MASK: u32 = 0x3f;

pub const SDHSTS_BUSY_IRPT: u32 = 0x400;
pub const SDHSTS_BLOCK_IRPT: u32 = 0x200;
pub const SDHSTS_SDIO_IRPT: u32 = 0x100;
pub const SDHSTS_REW_TIME_OUT: u32 = 0x80;
pub const SDHSTS_CMD_TIME_OUT: u32 = 0x40;
pub const SDHSTS_CRC16_ERROR: u32 = 0x20;
pub const SDHSTS_CRC7_ERROR: u32 = 0x10;
pub const SDHSTS_FIFO_ERROR: u32 = 0x08;
pub const SDHSTS_DATA_FLAG: u32 = 0x01;
pub const SDHSTS_TIMEOUT_MASK: u32 = SDHSTS_REW_TIME_OUT | SDHSTS_CMD_TIME_OUT;
pub const SDHSTS_TRANSFER_ERROR_MASK: u32 =
    SDHSTS_CRC7_ERROR | SDHSTS_CRC16_ERROR | SDHSTS_REW_TIME_OUT | SDHSTS_FIFO_ERROR;
pub const SDHSTS_ERROR_MASK: u32 = SDHSTS_CMD_TIME_OUT | SDHSTS_TRANSFER_ERROR_MASK;

pub const SDHCFG_WIDE_INT_BUS: u32 = 1 << 1;
/// Four data lines to the card.
pub const SDHCFG_WIDE_EXT_BUS: u32 = 1 << 2;
pub const SDHCFG_SLOW_CARD: u32 = 1 << 3;
pub const SDHCFG_DATA_IRPT_EN: u32 = 1 << 4;
pub const SDHCFG_BUSY_IRPT_EN: u32 = 1 << 10;
pub const SDEDM_THRESHOLD_MASK: u32 = 0x1f;
pub const SDEDM_WRITE_THRESHOLD_SHIFT: u32 = 9;
pub const SDEDM_READ_THRESHOLD_SHIFT: u32 = 14;
pub const SDEDM_FSM_MASK: u32 = 0xf;
pub const SDEDM_FSM_IDENTMODE: u32 = 0x0;
pub const SDEDM_FSM_DATAMODE: u32 = 0x1;
pub const SDEDM_FSM_READDATA: u32 = 0x2;
pub const SDEDM_FSM_WRITEDATA: u32 = 0x3;
pub const SDEDM_FSM_READWAIT: u32 = 0x4;
pub const SDEDM_FSM_READCRC: u32 = 0x5;
pub const SDEDM_FSM_WRITESTART1: u32 = 0xa;
pub const SDEDM_FSM_WRITESTART2: u32 = 0xb;
pub const SDEDM_FORCE_DATA_MODE: u32 = 1 << 19;

use crate::card::{
    CardTransport, Response, SettleState, TransportError, CMD0, CMD2, CMD3, CMD41, CMD55, CMD7,
    CMD8, CMD9,
};

pub const CMD6: u32 = 6;
pub const CMD12: u32 = 12;
pub const CMD17: u32 = 17;
pub const CMD18: u32 = 18;
pub const CMD17_LAUNCH: u32 = SDCMD_NEW_FLAG | SDCMD_READ_CMD | CMD17;
#[cfg(not(feature = "sd-modules"))]
pub const CMD24: u32 = 24;
#[cfg(not(feature = "sd-modules"))]
pub const CMD24_LAUNCH: u32 = SDCMD_NEW_FLAG | SDCMD_WRITE_CMD | CMD24;
#[cfg(not(feature = "sd-modules"))]
pub const CMD13: u32 = 13;
#[cfg(not(feature = "sd-modules"))]
pub const CMD13_LAUNCH: u32 = SDCMD_NEW_FLAG | CMD13;
pub const R1_ERROR_MASK: u32 = 0xfff9_a000;
#[cfg(not(feature = "sd-modules"))]
pub const R1_READY_FOR_DATA: u32 = 1 << 8;
#[cfg(not(feature = "sd-modules"))]
pub const R1_STATE_MASK: u32 = 0xf << 9;
#[cfg(not(feature = "sd-modules"))]
pub const R1_STATE_TRANSFER: u32 = 4 << 9;

/// Limit for one command or sector transfer on a clocked register interface.
/// SD cards may stay busy for 250 ms (SDHC) or 500 ms (SDXC) after a write.
pub const OPERATION_TIMEOUT_US: u32 = 1_000_000;

const DEFAULT_SDTOUT: u32 = 0x00f0_0000;
const RESET_STATUS_CLEAR: u32 = 0x7f8;
const FIFO_THRESHOLD: u32 = 4;
#[cfg(not(feature = "sd-modules"))]
const SDDATA_FIFO_WORDS: usize = 16;
const SDDATA_FIFO_PIO_BURST: usize = 8;
const INITIAL_SDHCFG: u32 = SDHCFG_WIDE_INT_BUS | SDHCFG_SLOW_CARD;

/// The clock of fast reads: the most a card takes without a switch to high speed.
const FAST_HZ: u32 = 25_000_000;
/// The clock after fast reads.
pub const SAFE_HZ: u32 = 10_000_000;
/// Sectors of one CMD18.
const RUN_SECTORS: usize = 64;

/// The divider of the core clock which gives at most `hz`.
pub fn clock_divider(core_hz: u32, hz: u32) -> u32 {
    core_hz.div_ceil(hz).clamp(2, SDCDIV_MAX_CDIV + 2)
}

/// Converts a controller offset to the boot controller's physical address.
pub const fn register_address(offset: u32) -> u32 {
    CONTROLLER_BASE + offset
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegisterError {
    Failed,
}

/// Caller-provided register access. Addresses are physical u32 addresses and
/// values are u32 register values; implementations must not block indefinitely.
pub trait RegisterIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError>;
    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError>;

    /// A wrapping microsecond clock. Hardware must provide one: a poll count
    /// alone gives a different timeout on every CPU speed.
    fn micros(&mut self) -> Option<u32> {
        None
    }
}

#[cfg(not(feature = "sd-modules"))]
/// The sectors a host may write, and the card address used to confirm them.
#[derive(Clone, Copy)]
struct WriteAccess {
    card_rca: u16,
    first_lba: u64,
    end_lba: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdHostError {
    RegisterFailed,
    NotInitialized,
    InvalidBufferLength,
    InvalidGeometry,
    InvalidClockDivider,
    OutOfBounds,
    OffsetOverflow,
    AddressTooLarge,
    Timeout,
    CommandFailed(u32),
    StatusFailed(u32),
    ResponseFailed(u32),
    ControllerBusy(u32),
    CommandInProgress,
    UnsupportedCommand,
    WriteUnsupported,
    WriteNotAllowed,
}

/// The stage at which a checked CMD24 write failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WritePhase {
    /// Validation or controller setup failed before CMD24 was attempted.
    BeforeLaunch,
    /// CMD24 launch, response, or command-status handling failed.
    Command,
    /// The PIO data transfer failed.
    DataTransfer,
    /// Final status or controller completion failed after data submission.
    Completion,
}

/// What can be said about storage after a failed checked write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageModification {
    /// CMD24 was not attempted, so this call did not modify storage.
    NotModified,
    /// A data transfer was attempted and may have partially modified storage.
    MayHaveBeenModified,
    /// Launch or completion was not established, so the storage state is unknown.
    Unknown,
}

/// A checked-write failure with an explicit storage-safety boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteError {
    pub phase: WritePhase,
    pub error: SdHostError,
    pub storage: StorageModification,
}

impl WriteError {
    #[cfg(not(feature = "sd-modules"))]
    fn before_launch(error: SdHostError) -> Self {
        Self {
            phase: WritePhase::BeforeLaunch,
            error,
            storage: StorageModification::NotModified,
        }
    }

    #[cfg(not(feature = "sd-modules"))]
    fn command(error: SdHostError) -> Self {
        Self {
            phase: WritePhase::Command,
            error,
            storage: StorageModification::Unknown,
        }
    }

    #[cfg(not(feature = "sd-modules"))]
    fn data_transfer(error: SdHostError) -> Self {
        Self {
            phase: WritePhase::DataTransfer,
            error,
            storage: StorageModification::MayHaveBeenModified,
        }
    }

    #[cfg(not(feature = "sd-modules"))]
    fn completion(error: SdHostError) -> Self {
        Self {
            phase: WritePhase::Completion,
            error,
            storage: StorageModification::Unknown,
        }
    }

    /// Returns true unless this failure occurred before CMD24 was attempted.
    /// `Unknown` is conservatively treated as possibly modified.
    pub fn storage_may_have_been_modified(&self) -> bool {
        self.storage != StorageModification::NotModified
    }

    /// Returns true when no reliable storage state or completion outcome is known.
    pub fn storage_outcome_is_unknown(&self) -> bool {
        self.storage == StorageModification::Unknown
    }
}

/// Result of the phase-aware CMD24 write operation.
pub type CheckedWriteResult = Result<(), WriteError>;

/// A controller model. Initialization configures the controller registers only;
/// it does not perform card identification or sector I/O.
pub struct SdHost<T> {
    io: T,
    sector_count: u64,
    block_addressing: bool,
    max_polls: usize,
    initialized: bool,
    /// The card and the controller use four data lines.
    wide: bool,
    /// The card address and core clock, while runs are read with CMD18.
    fast: Option<(u16, u32)>,
    /// Why fast reads were given up.
    fallback: Option<SdHostError>,
    #[cfg(not(feature = "sd-modules"))]
    write_access: Option<WriteAccess>,
}

impl<T: RegisterIo> SdHost<T> {
    pub fn new(io: T, sector_count: u64, block_addressing: bool, max_polls: usize) -> Self {
        Self {
            io,
            sector_count,
            block_addressing,
            max_polls,
            initialized: false,
            wide: false,
            fast: None,
            fallback: None,
            #[cfg(not(feature = "sd-modules"))]
            write_access: None,
        }
    }

    pub fn io(&self) -> &T {
        &self.io
    }

    pub fn io_mut(&mut self) -> &mut T {
        &mut self.io
    }

    pub fn into_io(self) -> T {
        self.io
    }

    pub fn sector_count(&self) -> u64 {
        self.sector_count
    }

    pub fn block_addressing(&self) -> bool {
        self.block_addressing
    }

    /// Updates the sector geometry after card discovery without issuing I/O.
    ///
    /// The card's capacity must agree with its sector count. Configuration is
    /// atomic: invalid geometry leaves the previous settings unchanged.
    pub fn configure_from_card(
        &mut self,
        card: &crate::card::DiscoveredCard,
    ) -> Result<(), SdHostError> {
        let sector_count = card.sector_count();
        let capacity_bytes = sector_count
            .checked_mul(SECTOR_SIZE as u64)
            .ok_or(SdHostError::InvalidGeometry)?;
        if card.capacity_bytes() != capacity_bytes {
            return Err(SdHostError::InvalidGeometry);
        }
        self.configure_geometry(sector_count, card.block_addressing())
    }

    /// Validates and updates geometry without issuing sector or register I/O.
    /// Every LBA in the configured capacity must have a CMD17/CMD24-representable
    /// argument and a representable 512-byte byte range.
    pub fn configure_geometry(
        &mut self,
        sector_count: u64,
        block_addressing: bool,
    ) -> Result<(), SdHostError> {
        validate_geometry(sector_count, block_addressing)?;
        self.sector_count = sector_count;
        self.block_addressing = block_addressing;
        #[cfg(not(feature = "sd-modules"))]
        {
            self.write_access = None;
        }
        Ok(())
    }

    #[cfg(not(feature = "sd-modules"))]
    /// Permits writes to `count` sectors from `first_lba`, replacing any earlier
    /// permission. Every other write fails before a register is touched.
    pub fn allow_writes(
        &mut self,
        card_rca: u16,
        first_lba: u64,
        count: u64,
    ) -> Result<(), SdHostError> {
        self.write_access = None;
        let end_lba = first_lba
            .checked_add(count)
            .ok_or(SdHostError::OffsetOverflow)?;
        if card_rca == 0 || count == 0 || end_lba > self.sector_count {
            return Err(SdHostError::OutOfBounds);
        }
        self.write_access = Some(WriteAccess {
            card_rca,
            first_lba,
            end_lba,
        });
        Ok(())
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Performs the bounded controller reset/configuration sequence without
    /// settling delays. No card command is issued here.
    pub fn initialize(&mut self) -> Result<(), SdHostError> {
        self.initialize_with_settle(|| {})
    }

    /// Performs controller reset/configuration with caller-provided settling.
    /// The callback runs after the FIFO setup and after card power is enabled,
    /// matching the two 20 ms waits used by the BCM2835 Linux driver. The
    /// caller remains responsible for pin muxing and selecting the clock.
    pub fn initialize_with_settle<F>(&mut self, mut settle: F) -> Result<(), SdHostError>
    where
        F: FnMut(),
    {
        self.initialized = false;
        (self.wide, self.fast, self.fallback) = (false, None, None);
        write_register(&mut self.io, SDVDD, 0)?;
        write_register(&mut self.io, SDCMD, 0)?;
        write_register(&mut self.io, SDARG, 0)?;
        write_register(&mut self.io, SDTOUT, DEFAULT_SDTOUT)?;
        write_register(&mut self.io, SDCDIV, 0)?;
        write_register(&mut self.io, SDHSTS, RESET_STATUS_CLEAR)?;
        write_register(&mut self.io, SDHCFG, 0)?;
        write_register(&mut self.io, SDHBCT, 0)?;
        write_register(&mut self.io, SDHBLC, 0)?;

        let edm = read_register(&mut self.io, SDEDM)?;
        let threshold_bits = (SDEDM_THRESHOLD_MASK << SDEDM_WRITE_THRESHOLD_SHIFT)
            | (SDEDM_THRESHOLD_MASK << SDEDM_READ_THRESHOLD_SHIFT);
        let thresholds = (FIFO_THRESHOLD << SDEDM_WRITE_THRESHOLD_SHIFT)
            | (FIFO_THRESHOLD << SDEDM_READ_THRESHOLD_SHIFT);
        write_register(&mut self.io, SDEDM, (edm & !threshold_bits) | thresholds)?;
        settle();
        write_register(&mut self.io, SDVDD, 1)?;
        settle();
        write_register(&mut self.io, SDHCFG, INITIAL_SDHCFG)?;
        write_register(&mut self.io, SDCDIV, 0)?;

        self.initialized = true;
        Ok(())
    }

    /// Selects the SD_host identification divider after initialization.
    /// `SDCDIV` contains `divider - 2`; the native logger keeps the slow-card
    /// mode so this value remains in effect for subsequent PIO transfers. The
    /// BCM2835 VPU clock is 250 MHz, and SDTOUT is half the resulting clock in
    /// Hz, matching the Linux driver's timeout calibration.
    pub fn set_clock_divider(&mut self, divider: u32) -> Result<(), SdHostError> {
        if !self.initialized {
            return Err(SdHostError::NotInitialized);
        }
        if divider > SDCDIV_MAX_CDIV {
            return Err(SdHostError::InvalidClockDivider);
        }
        let clock_hz = 250_000_000u32 / (divider + 2);
        write_register(&mut self.io, SDCDIV, divider)?;
        write_register(&mut self.io, SDTOUT, clock_hz / 2)
    }

    /// Like [`set_clock_divider`](Self::set_clock_divider), for at most `hz`
    /// from a core clock of `core_hz`.
    pub fn set_clock(&mut self, core_hz: u32, hz: u32) -> Result<(), SdHostError> {
        if !self.initialized {
            return Err(SdHostError::NotInitialized);
        }
        let divider = clock_divider(core_hz, hz);
        write_register(&mut self.io, SDCDIV, divider - 2)?;
        write_register(&mut self.io, SDTOUT, core_hz / divider / 2)
    }

    fn config(&self) -> u32 {
        INITIAL_SDHCFG | if self.wide { SDHCFG_WIDE_EXT_BUS } else { 0 }
    }

    /// Uses four data lines, or one: ACMD6, then the controller follows. The
    /// card forgets this at its next reset.
    pub fn set_bus_width(&mut self, rca: u16, wide: bool) -> Result<(), SdHostError> {
        let mut poll = Poll::new(&mut self.io, self.max_polls);
        poll.command(CMD55.into(), u32::from(rca) << 16, 0)?;
        poll.command(CMD6, if wide { 2 } else { 0 }, 0)?;
        self.wide = wide;
        let config = self.config();
        write_register(&mut self.io, SDHCFG, config)
    }

    /// Reads with four data lines at 25 MHz, and runs of sectors with CMD18,
    /// from now on. On an error, and on the first later one, it returns to one
    /// line at 10 MHz with CMD17; [`fallback`](Self::fallback) then tells why.
    pub fn use_fast_reads(&mut self, rca: u16, core_hz: u32) -> Result<(), SdHostError> {
        self.fast = Some((rca, core_hz));
        let result = self
            .set_bus_width(rca, true)
            .and_then(|()| self.set_clock(core_hz, FAST_HZ));
        if let Err(error) = result {
            self.fallback = Some(error);
            self.use_safe_reads();
        }
        result
    }

    /// Ends fast reads. Does nothing if they are not in use.
    pub fn use_safe_reads(&mut self) {
        let Some((rca, core_hz)) = self.fast.take() else {
            return;
        };
        let _ = self.set_clock(core_hz, SAFE_HZ);
        // If the card does not answer, both sides keep the lines they use.
        let _ = self.set_bus_width(rca, false);
    }

    pub fn fallback(&self) -> Option<SdHostError> {
        self.fallback
    }

    /// Ends a transfer which failed, so that the next command can be sent.
    pub fn stop(&mut self) {
        let config = self.config();
        let mut poll = Poll::new(&mut self.io, self.max_polls);
        let _ = poll.command(CMD12, 0, SDCMD_BUSYWAIT);
        let _ = poll.write(SDHCFG, config);
        if let Ok(edm) = poll.read(SDEDM) {
            if !matches!(edm & SDEDM_FSM_MASK, SDEDM_FSM_IDENTMODE | SDEDM_FSM_DATAMODE) {
                let _ = poll.write(SDEDM, edm | SDEDM_FORCE_DATA_MODE);
            }
        }
        if let Ok(status) = poll.read(SDHSTS) {
            let _ = poll.write(SDHSTS, status);
        }
    }

    /// One reading command for all sectors of `buffer`: CMD17 for one sector,
    /// or CMD18 and CMD12. `buffer` may be partly changed on an error.
    pub fn read_command(
        &mut self,
        command: u32,
        lba: u64,
        buffer: &mut [u8],
    ) -> Result<(), SdHostError> {
        let blocks = buffer.len() / SECTOR_SIZE;
        if !matches!(command, CMD17 | CMD18)
            || blocks == 0
            || buffer.len() % SECTOR_SIZE != 0
            || (command == CMD17 && blocks != 1)
            || blocks > u16::MAX as usize
        {
            return Err(SdHostError::InvalidBufferLength);
        }
        let argument = self.validate_sector(lba, SECTOR_SIZE)?;
        if lba + blocks as u64 > self.sector_count {
            return Err(SdHostError::OutOfBounds);
        }
        if !self.initialized {
            return Err(SdHostError::NotInitialized);
        }

        let config = self.config();
        let mut poll = Poll::new(&mut self.io, self.max_polls);
        poll.check_idle_state()?;
        poll.wait_command_idle()?;
        poll.clear_errors()?;
        poll.write(SDHCFG, config | SDHCFG_DATA_IRPT_EN | SDHCFG_BUSY_IRPT_EN)?;
        poll.write(SDHBCT, SECTOR_SIZE as u32)?;
        poll.write(SDHBLC, blocks as u32)?;
        poll.launch(command, argument, SDCMD_READ_CMD)?;
        poll.read_data_block(buffer)?;
        let status = poll.read(SDHSTS)?;
        if status & SDHSTS_ERROR_MASK != 0 {
            return Err(status_error(0, status));
        }
        if command == CMD18 {
            poll.command(CMD12, 0, SDCMD_BUSYWAIT)?;
        }
        // bcm2835_finish_data disables the transfer interrupts before the
        // final EDM wait.
        poll.write(SDHCFG, config)?;
        poll.wait_transfer_complete()
    }

    /// Reads one 512-byte sector with CMD17, returning only after the controller
    /// transfer completes. The output is staged and is unchanged on every error.
    ///
    /// The model uses the controller's PIO FIFO semantics. A data flag alone
    /// does not prove that a word is available: the EDM FIFO count is checked,
    /// and the FSM is validated on the short-FIFO path. No card discovery is
    /// issued.
    pub fn read_sector(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), SdHostError> {
        self.validate_sector(lba, buffer.len())?;
        let mut staged = [0u8; SECTOR_SIZE];
        self.read_command(CMD17, lba, &mut staged)?;

        buffer.copy_from_slice(&staged);
        Ok(())
    }

    #[cfg(not(feature = "sd-modules"))]
    /// Writes one 512-byte sector with CMD24 and PIO, returning only after the
    /// controller completes the write. Validation happens before any register
    /// access. As with reads, every polling loop shares the configured budget.
    ///
    /// This compatibility API retains the original error type. Use
    /// [`SdHost::write_sector_checked`] when the caller needs the failure phase
    /// and storage-modification uncertainty. Unlike the `BlockDevice` contract,
    /// neither API promises unchanged storage on error: a CMD24 transfer can be
    /// partially applied. No rollback or power-loss atomicity is provided.
    pub fn write_sector(&mut self, lba: u64, buffer: &[u8]) -> Result<(), SdHostError> {
        self.write_sector_checked(lba, buffer)
            .map_err(|failure| failure.error)
    }

    #[cfg(not(feature = "sd-modules"))]
    /// Performs a CMD24 write and reports where an error occurred.
    ///
    /// `BeforeLaunch` errors occur before the launch register write is attempted
    /// and report [`StorageModification::NotModified`]. Errors after launch are
    /// reported as `Command`, `DataTransfer`, or `Completion`. A failed launch
    /// write has an unknown outcome because the register operation may have
    /// taken effect. A write outside the [`SdHost::allow_writes`] range fails
    /// before launch. After the transfer, CMD13 is polled until the card has
    /// finished programming. Data-transfer errors report `MayHaveBeenModified`; final
    /// status/completion errors report `Unknown`, since a timeout does not prove
    /// either commit or rollback. A successful return means the controller
    /// completion sequence finished, not that power-loss atomicity is guaranteed.
    // Every CMD24 goes through here. Never inlined, so that the builder finds its
    // name in an image which must not write the card.
    #[inline(never)]
    pub fn write_sector_checked(&mut self, lba: u64, buffer: &[u8]) -> CheckedWriteResult {
        let argument = self
            .validate_sector(lba, buffer.len())
            .map_err(WriteError::before_launch)?;
        if !self.initialized {
            return Err(WriteError::before_launch(SdHostError::NotInitialized));
        }
        let card_rca = match self.write_access {
            Some(access) if (access.first_lba..access.end_lba).contains(&lba) => access.card_rca,
            _ => return Err(WriteError::before_launch(SdHostError::WriteNotAllowed)),
        };

        let config = self.config();
        let mut poll = Poll::new(&mut self.io, self.max_polls);
        let mut phase = WritePhase::BeforeLaunch;
        let result = (|| -> Result<(), SdHostError> {
            poll.check_idle_state()?;
            poll.wait_command_idle()?;
            let status = poll.read(SDHSTS)?;
            if status & SDHSTS_ERROR_MASK != 0 {
                poll.write(SDHSTS, status)?;
            }
            poll.write(SDHCFG, config | SDHCFG_DATA_IRPT_EN | SDHCFG_BUSY_IRPT_EN)?;
            poll.write(SDHBCT, SECTOR_SIZE as u32)?;
            poll.write(SDHBLC, 1)?;
            poll.write(SDARG, argument)?;

            // The launch register write itself has an unknown effect if it fails.
            phase = WritePhase::Command;
            poll.write(SDCMD, CMD24_LAUNCH)?;
            let command = poll.wait_command()?;
            let status = poll.read(SDHSTS)?;
            if command & SDCMD_FAIL_FLAG != 0 {
                poll.write(SDHSTS, SDHSTS_ERROR_MASK)?;
                return Err(status_error(command, status));
            }
            if status & SDHSTS_ERROR_MASK != 0 {
                return Err(status_error(command, status));
            }
            let response = poll.read(SDRSP0)?;
            if response & R1_ERROR_MASK != 0 {
                return Err(SdHostError::ResponseFailed(response));
            }

            phase = WritePhase::DataTransfer;
            poll.write_data_block(buffer)?;

            phase = WritePhase::Completion;
            let status = poll.read(SDHSTS)?;
            if status & SDHSTS_ERROR_MASK != 0 {
                return Err(status_error(0, status));
            }

            // bcm2835_finish_data clears DATA/BLOCK interrupts but retains
            // BUSY_IRPT_EN before the final write-FSM wait. CMD24 is R1, not
            // R1B, so no BUSYWAIT flag or separate busy-command wait is added.
            poll.write(SDHCFG, config | SDHCFG_BUSY_IRPT_EN)?;
            poll.wait_write_complete()?;
            // The controller is idle before the card is: it may still be
            // programming, and would reject the next read.
            poll.wait_card_ready(card_rca)
        })();

        match result {
            Ok(()) => Ok(()),
            Err(error) => Err(match phase {
                WritePhase::BeforeLaunch => WriteError::before_launch(error),
                WritePhase::Command => WriteError::command(error),
                WritePhase::DataTransfer => WriteError::data_transfer(error),
                WritePhase::Completion => WriteError::completion(error),
            }),
        }
    }

    fn validate_sector(&self, lba: u64, buffer_len: usize) -> Result<u32, SdHostError> {
        if buffer_len != SECTOR_SIZE {
            return Err(SdHostError::InvalidBufferLength);
        }
        let range = sector_byte_range(lba, self.sector_count).map_err(map_block_error)?;
        let address = if self.block_addressing {
            lba
        } else {
            range.start
        };
        u32::try_from(address).map_err(|_| SdHostError::AddressTooLarge)
    }
}

impl<T: RegisterIo> BlockDevice for SdHost<T> {
    fn sector_count(&self) -> u64 {
        self.sector_count
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_sector(lba, buffer).map_err(map_host_error)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        if buffer.is_empty() || buffer.len() % SECTOR_SIZE != 0 {
            return Err(BlockError::InvalidBufferLength);
        }
        for (number, run) in buffer.chunks_mut(RUN_SECTORS * SECTOR_SIZE).enumerate() {
            let lba = lba + (number * RUN_SECTORS) as u64;
            if self.fast.is_some() {
                match self.read_command(CMD18, lba, run) {
                    Ok(()) => continue,
                    Err(error) => {
                        self.fallback = Some(error);
                        self.stop();
                        self.use_safe_reads();
                    }
                }
            }
            for (index, sector) in run.chunks_mut(SECTOR_SIZE).enumerate() {
                self.read_sector(lba + index as u64, sector)
                    .map_err(map_host_error)?;
            }
        }
        Ok(())
    }

    fn write_sector_data(&mut self, _lba: u64, _buffer: &Sector) -> Result<(), BlockError> {
        // CMD24 can be partially applied on error. Do not expose it through
        // BlockDevice's unchanged-on-error write contract; the inherent
        // write_sector API requires a separate recovery policy.
        Err(BlockError::WriteUnsupported)
    }
}

/// Native-SD response classes understood by `card.rs`.
///
/// R1B has a separate busy-wait state machine: the controller must report the
/// busy interrupt before the response is considered complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandClass {
    NoResponse,
    R1,
    R1B,
    R2,
    R3,
    R6,
    R7,
}

impl CommandClass {
    /// Returns the response class used by the discovery command set.
    pub fn for_command(command: u8) -> Option<Self> {
        match command {
            CMD0 => Some(Self::NoResponse),
            CMD2 | CMD9 => Some(Self::R2),
            CMD3 => Some(Self::R6),
            CMD41 => Some(Self::R3),
            CMD7 => Some(Self::R1B),
            CMD55 => Some(Self::R1),
            CMD8 => Some(Self::R7),
            _ => None,
        }
    }

    fn launch(self, command: u8) -> Option<u32> {
        let supported = match command {
            CMD0 => self == Self::NoResponse,
            CMD2 | CMD9 => self == Self::R2,
            CMD3 => self == Self::R6,
            CMD41 => self == Self::R3,
            CMD7 => self == Self::R1B,
            CMD55 => self == Self::R1,
            CMD8 => self == Self::R7,
            _ => false,
        };
        if !supported {
            return None;
        }
        let opcode = u32::from(command);
        if opcode & !SDCMD_CMD_MASK != 0 {
            return None;
        }
        let response = match self {
            Self::NoResponse => SDCMD_NO_RESPONSE,
            Self::R1B => SDCMD_BUSYWAIT,
            Self::R2 => SDCMD_LONG_RESPONSE,
            Self::R1 | Self::R3 | Self::R6 | Self::R7 => 0,
        };
        Some(SDCMD_NEW_FLAG | response | opcode)
    }

    fn response_words(self) -> usize {
        match self {
            Self::NoResponse => 0,
            Self::R2 => 4,
            Self::R1 | Self::R1B | Self::R3 | Self::R6 | Self::R7 => 1,
        }
    }
}

/// A caller-supplied settling operation. The callback receives the mocked or
/// real register I/O object, but the adapter never interprets it as MMIO.
pub type SettleCallback<T> = fn(&mut T, SettleState) -> Result<bool, TransportError>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CommandPhase {
    CheckIdle,
    PreviousCommand,
    ClearStatus,
    WaitCommand,
    CheckStatus,
    Response,
    BusyWait,
}

#[derive(Clone, Copy)]
struct ActiveCommand {
    command: u8,
    argument: u32,
    class: CommandClass,
    launch: u32,
    phase: CommandPhase,
    budget: Budget,
    command_word: u32,
    response: [u32; 4],
    response_index: usize,
}

impl ActiveCommand {
    fn new(command: u8, argument: u32, class: CommandClass, launch: u32, budget: Budget) -> Self {
        Self {
            command,
            argument,
            class,
            launch,
            phase: CommandPhase::CheckIdle,
            budget,
            command_word: 0,
            response: [0; 4],
            response_index: 0,
        }
    }
}

#[derive(Clone, Copy)]
enum CommandState {
    Idle,
    Active(ActiveCommand),
}

enum Advance {
    Pending,
    Complete(Response),
}

/// Nonblocking, command-only native-SD transport over `RegisterIo`.
///
/// `max_polls` is the total register-read budget for one command attempt,
/// including launch, completion and response reads. Register access with a
/// clock uses [`OPERATION_TIMEOUT_US`] instead. A pending command returns
/// `Ok(None)` and must be polled with the same command and argument. Exhausting
/// the budget returns `SdHostError::Timeout` without losing the active command
/// or its response phase; subsequent calls cannot exceed it.
/// `CardTransport` reports local exhaustion as pending so the discovery
/// layer's shared operation budget remains authoritative. The caller must
/// initialize the controller separately. No data register, DMA, pin mux, clock
/// or power setup is performed by this adapter. A controller command failure
/// is returned as an error; in particular, the adapter does not reinterpret a
/// failed CMD8 as `Response::R1` without a valid response payload. Consequently
/// legacy CMD8 fallback still requires a separately verified register model.
pub struct SdHostCardTransport<T> {
    io: T,
    max_polls: usize,
    state: CommandState,
    settle_callback: Option<SettleCallback<T>>,
    poll_budget_exhausted: bool,
}

impl<T: RegisterIo> SdHostCardTransport<T> {
    pub fn new(io: T, max_polls: usize) -> Self {
        Self {
            io,
            max_polls,
            state: CommandState::Idle,
            settle_callback: None,
            poll_budget_exhausted: false,
        }
    }

    pub fn with_settle_callback(io: T, max_polls: usize, callback: SettleCallback<T>) -> Self {
        let mut transport = Self::new(io, max_polls);
        transport.settle_callback = Some(callback);
        transport
    }

    pub fn set_settle_callback(&mut self, callback: SettleCallback<T>) {
        self.settle_callback = Some(callback);
    }

    pub fn io(&self) -> &T {
        &self.io
    }

    pub fn io_mut(&mut self) -> &mut T {
        &mut self.io
    }

    pub fn into_io(self) -> T {
        self.io
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state, CommandState::Active(_))
    }

    fn begin_poll(&mut self) {
        self.poll_budget_exhausted = false;
    }

    fn poll_budget_exhausted(&self) -> bool {
        self.poll_budget_exhausted
    }

    /// Advances an explicitly classified command without blocking indefinitely.
    /// The command and argument must match while an earlier command is active.
    pub fn poll_command(
        &mut self,
        command: u8,
        argument: u32,
        class: CommandClass,
    ) -> Result<Option<Response>, SdHostError> {
        let launch = class
            .launch(command)
            .ok_or(SdHostError::UnsupportedCommand)?;
        match self.state {
            CommandState::Idle => {
                self.state = CommandState::Active(ActiveCommand::new(
                    command,
                    argument,
                    class,
                    launch,
                    Budget::new(self.max_polls, self.io.micros()),
                ));
            }
            CommandState::Active(active) => {
                if active.command != command || active.argument != argument || active.class != class
                {
                    return Err(SdHostError::CommandInProgress);
                }
            }
        }
        self.begin_poll();
        self.poll_active()
    }

    fn poll_active(&mut self) -> Result<Option<Response>, SdHostError> {
        let state = core::mem::replace(&mut self.state, CommandState::Idle);
        let mut active = match state {
            CommandState::Active(active) => active,
            CommandState::Idle => return Err(SdHostError::CommandInProgress),
        };
        match self.advance(&mut active) {
            Ok(Advance::Pending) => {
                self.state = CommandState::Active(active);
                Ok(None)
            }
            Ok(Advance::Complete(response)) => Ok(Some(response)),
            Err(error) => {
                if self.poll_budget_exhausted {
                    self.state = CommandState::Active(active);
                }
                Err(error)
            }
        }
    }

    fn advance(&mut self, active: &mut ActiveCommand) -> Result<Advance, SdHostError> {
        loop {
            match active.phase {
                CommandPhase::CheckIdle => {
                    let edm = self.read_active(active, SDEDM)?;
                    match edm & SDEDM_FSM_MASK {
                        SDEDM_FSM_IDENTMODE | SDEDM_FSM_DATAMODE => {
                            active.phase = CommandPhase::PreviousCommand;
                        }
                        state => return Err(SdHostError::ControllerBusy(state)),
                    }
                }
                CommandPhase::PreviousCommand => {
                    let command = self.read_active(active, SDCMD)?;
                    if command & SDCMD_NEW_FLAG != 0 {
                        return Ok(Advance::Pending);
                    }
                    active.phase = CommandPhase::ClearStatus;
                }
                CommandPhase::ClearStatus => {
                    let status = self.read_active(active, SDHSTS)?;
                    if status & SDHSTS_ERROR_MASK != 0 {
                        // As in bcm2835_send_command, write the observed status
                        // back to clear stale errors, not normal interrupt bits.
                        write_register(&mut self.io, SDHSTS, status)?;
                    }
                    if active.class == CommandClass::R1B {
                        write_register(
                            &mut self.io,
                            SDHSTS,
                            SDHSTS_BUSY_IRPT
                                | SDHSTS_BLOCK_IRPT
                                | SDHSTS_SDIO_IRPT
                                | SDHSTS_DATA_FLAG,
                        )?;
                        let config = read_register(&mut self.io, SDHCFG)?;
                        write_register(&mut self.io, SDHCFG, config | SDHCFG_BUSY_IRPT_EN)?;
                    }
                    write_register(&mut self.io, SDARG, active.argument)?;
                    write_register(&mut self.io, SDCMD, active.launch)?;
                    active.phase = CommandPhase::WaitCommand;
                }
                CommandPhase::WaitCommand => {
                    let command = self.read_active(active, SDCMD)?;
                    if command & SDCMD_NEW_FLAG != 0 {
                        return Ok(Advance::Pending);
                    }
                    active.command_word = command;
                    active.phase = CommandPhase::CheckStatus;
                }
                CommandPhase::CheckStatus => {
                    let status = self.read_active(active, SDHSTS)?;
                    if active.command_word & SDCMD_FAIL_FLAG != 0 {
                        // bcm2835_finish_command clears only error bits on failure.
                        write_register(&mut self.io, SDHSTS, SDHSTS_ERROR_MASK)?;
                        return Err(status_error(active.command_word, status));
                    }
                    if status & SDHSTS_ERROR_MASK != 0 {
                        return Err(status_error(0, status));
                    }
                    if active.class == CommandClass::NoResponse {
                        return Ok(Advance::Complete(Response::NoResponse));
                    }
                    active.phase = CommandPhase::Response;
                    active.response_index = 0;
                }
                CommandPhase::Response => {
                    let words = active.class.response_words();
                    while active.response_index < words {
                        let offset = SDRSP0 + (active.response_index as u32) * 4;
                        let value = self.read_active(active, offset)?;
                        active.response[active.response_index] = value;
                        active.response_index += 1;
                    }
                    if active.class == CommandClass::R1B {
                        active.phase = CommandPhase::BusyWait;
                        continue;
                    }
                    let raw = active.response;
                    let response = match active.class {
                        CommandClass::NoResponse => Response::NoResponse,
                        CommandClass::R1 | CommandClass::R1B => Response::R1(raw[0]),
                        CommandClass::R2 => Response::R2([raw[3], raw[2], raw[1], raw[0]]),
                        CommandClass::R3 => Response::R3(raw[0]),
                        CommandClass::R6 => Response::R6(raw[0]),
                        CommandClass::R7 => Response::R7(raw[0]),
                    };
                    return Ok(Advance::Complete(response));
                }
                CommandPhase::BusyWait => {
                    let status = self.read_active(active, SDHSTS)?;
                    if status & SDHSTS_ERROR_MASK != 0 {
                        return Err(status_error(0, status));
                    }
                    if status & SDHSTS_BUSY_IRPT == 0 {
                        return Ok(Advance::Pending);
                    }
                    write_register(&mut self.io, SDHSTS, SDHSTS_BUSY_IRPT)?;
                    return Ok(Advance::Complete(Response::R1(active.response[0])));
                }
            }
        }
    }

    fn read_active(&mut self, active: &mut ActiveCommand, offset: u32) -> Result<u32, SdHostError> {
        if let Err(error) = active.budget.charge(self.io.micros()) {
            self.poll_budget_exhausted = true;
            return Err(error);
        }
        read_register(&mut self.io, offset)
    }
}

impl<T: RegisterIo> CardTransport for SdHostCardTransport<T> {
    fn try_command(
        &mut self,
        command: u8,
        argument: u32,
    ) -> Result<Option<Response>, TransportError> {
        let class = CommandClass::for_command(command).ok_or(TransportError::Failed)?;
        match self.poll_command(command, argument, class) {
            Ok(response) => Ok(response),
            Err(SdHostError::Timeout) if self.poll_budget_exhausted() => Ok(None),
            Err(_) => Err(TransportError::Failed),
        }
    }

    fn try_settle(&mut self, state: SettleState) -> Result<bool, TransportError> {
        match self.settle_callback {
            Some(callback) => callback(&mut self.io, state),
            None => Err(TransportError::Failed),
        }
    }

    fn micros(&mut self) -> Option<u32> {
        self.io.micros()
    }
}

fn validate_geometry(sector_count: u64, block_addressing: bool) -> Result<(), SdHostError> {
    if sector_count == 0 {
        return Err(SdHostError::InvalidGeometry);
    }
    let last_lba = sector_count - 1;
    let last_byte_offset = last_lba
        .checked_mul(SECTOR_SIZE as u64)
        .ok_or(SdHostError::InvalidGeometry)?;
    last_byte_offset
        .checked_add(SECTOR_SIZE as u64)
        .ok_or(SdHostError::InvalidGeometry)?;
    let address = if block_addressing {
        last_lba
    } else {
        last_byte_offset
    };
    u32::try_from(address).map_err(|_| SdHostError::InvalidGeometry)?;
    Ok(())
}

fn map_host_error(error: SdHostError) -> BlockError {
    match error {
        SdHostError::InvalidBufferLength => BlockError::InvalidBufferLength,
        SdHostError::OutOfBounds => BlockError::OutOfBounds,
        SdHostError::OffsetOverflow => BlockError::OffsetOverflow,
        SdHostError::WriteUnsupported => BlockError::WriteUnsupported,
        _ => BlockError::ReadFailed,
    }
}

fn map_block_error(error: BlockError) -> SdHostError {
    match error {
        BlockError::OutOfBounds => SdHostError::OutOfBounds,
        BlockError::OffsetOverflow => SdHostError::OffsetOverflow,
        _ => SdHostError::OutOfBounds,
    }
}

fn read_register<T: RegisterIo>(io: &mut T, offset: u32) -> Result<u32, SdHostError> {
    io.read(register_address(offset))
        .map_err(|_| SdHostError::RegisterFailed)
}

fn write_register<T: RegisterIo>(io: &mut T, offset: u32, value: u32) -> Result<(), SdHostError> {
    io.write(register_address(offset), value)
        .map_err(|_| SdHostError::RegisterFailed)
}

fn status_error(command: u32, status: u32) -> SdHostError {
    if status & SDHSTS_TIMEOUT_MASK != 0 {
        SdHostError::Timeout
    } else if status & SDHSTS_TRANSFER_ERROR_MASK != 0 {
        SdHostError::StatusFailed(status)
    } else if command & SDCMD_FAIL_FLAG != 0 {
        SdHostError::CommandFailed(command)
    } else {
        SdHostError::StatusFailed(status)
    }
}

/// Bounds polling by elapsed time, or by a count when there is no clock.
#[derive(Clone, Copy)]
struct Budget {
    remaining: usize,
    started: Option<u32>,
}

impl Budget {
    fn new(max_polls: usize, started: Option<u32>) -> Self {
        Self {
            remaining: max_polls,
            started,
        }
    }

    fn charge(&mut self, now: Option<u32>) -> Result<(), SdHostError> {
        if let (Some(started), Some(now)) = (self.started, now) {
            return if now.wrapping_sub(started) < OPERATION_TIMEOUT_US {
                Ok(())
            } else {
                Err(SdHostError::Timeout)
            };
        }
        self.remaining = self.remaining.checked_sub(1).ok_or(SdHostError::Timeout)?;
        Ok(())
    }
}

struct Poll<'a, T> {
    io: &'a mut T,
    budget: Budget,
}

impl<'a, T: RegisterIo> Poll<'a, T> {
    fn new(io: &'a mut T, max_polls: usize) -> Self {
        let budget = Budget::new(max_polls, io.micros());
        Self { io, budget }
    }

    fn read(&mut self, offset: u32) -> Result<u32, SdHostError> {
        self.budget.charge(self.io.micros())?;
        read_register(self.io, offset)
    }

    fn write(&mut self, offset: u32, value: u32) -> Result<(), SdHostError> {
        write_register(self.io, offset, value)
    }

    fn wait_command_idle(&mut self) -> Result<(), SdHostError> {
        self.wait_command().map(|_| ())
    }

    fn check_idle_state(&mut self) -> Result<(), SdHostError> {
        let edm = self.read(SDEDM)?;
        match edm & SDEDM_FSM_MASK {
            SDEDM_FSM_IDENTMODE | SDEDM_FSM_DATAMODE => Ok(()),
            state => Err(SdHostError::ControllerBusy(state)),
        }
    }

    fn wait_command(&mut self) -> Result<u32, SdHostError> {
        loop {
            let command = self.read(SDCMD)?;
            if command & SDCMD_NEW_FLAG == 0 {
                return Ok(command);
            }
        }
    }

    fn clear_errors(&mut self) -> Result<(), SdHostError> {
        let status = self.read(SDHSTS)?;
        if status & SDHSTS_ERROR_MASK != 0 {
            // bcm2835_send_command clears stale errors by writing the status
            // value back; normal interrupt bits are not cleared here.
            self.write(SDHSTS, status)?;
        }
        Ok(())
    }

    /// Sends a command with a short response and checks it. With
    /// [`SDCMD_BUSYWAIT`], also waits until the card is no longer busy.
    fn command(&mut self, number: u32, argument: u32, flags: u32) -> Result<(), SdHostError> {
        self.wait_command_idle()?;
        self.clear_errors()?;
        self.launch(number, argument, flags)
    }

    /// [`command`](Self::command) for a controller which is already idle and
    /// has no stale errors.
    fn launch(&mut self, number: u32, argument: u32, flags: u32) -> Result<(), SdHostError> {
        if flags & SDCMD_BUSYWAIT != 0 {
            self.write(SDHSTS, SDHSTS_BUSY_IRPT)?;
        }
        self.write(SDARG, argument)?;
        self.write(SDCMD, SDCMD_NEW_FLAG | flags | number)?;
        let command = self.wait_command()?;
        let status = self.read(SDHSTS)?;
        if command & SDCMD_FAIL_FLAG != 0 {
            // bcm2835_finish_command clears only the error bits on failure.
            self.write(SDHSTS, SDHSTS_ERROR_MASK)?;
            return Err(status_error(command, status));
        }
        if status & SDHSTS_ERROR_MASK != 0 {
            return Err(status_error(command, status));
        }
        let response = self.read(SDRSP0)?;
        if response & R1_ERROR_MASK != 0 {
            return Err(SdHostError::ResponseFailed(response));
        }
        if flags & SDCMD_BUSYWAIT != 0 {
            while self.read(SDHSTS)? & SDHSTS_BUSY_IRPT == 0 {}
            self.write(SDHSTS, SDHSTS_BUSY_IRPT)?;
        }
        Ok(())
    }

    #[cfg(not(feature = "sd-modules"))]
    fn wait_card_ready(&mut self, card_rca: u16) -> Result<(), SdHostError> {
        loop {
            self.wait_command_idle()?;
            self.write(SDARG, u32::from(card_rca) << 16)?;
            self.write(SDCMD, CMD13_LAUNCH)?;
            let command = self.wait_command()?;
            let status = self.read(SDHSTS)?;
            if command & SDCMD_FAIL_FLAG != 0 || status & SDHSTS_ERROR_MASK != 0 {
                self.write(SDHSTS, SDHSTS_ERROR_MASK)?;
                return Err(status_error(command, status));
            }
            let response = self.read(SDRSP0)?;
            if response & R1_ERROR_MASK != 0 {
                return Err(SdHostError::ResponseFailed(response));
            }
            if response & R1_READY_FOR_DATA != 0 && response & R1_STATE_MASK == R1_STATE_TRANSFER {
                return Ok(());
            }
        }
    }

    fn read_data_block(&mut self, mut output: &mut [u8]) -> Result<(), SdHostError> {
        let mut remaining = output.len() / 4;
        while remaining != 0 {
            let burst_words = remaining.min(SDDATA_FIFO_PIO_BURST);
            let edm = self.read(SDEDM)?;
            let available = ((edm >> 4) & SDEDM_THRESHOLD_MASK) as usize;
            if available < burst_words {
                let fsm = edm & SDEDM_FSM_MASK;
                if fsm != SDEDM_FSM_READDATA
                    && fsm != SDEDM_FSM_READWAIT
                    && fsm != SDEDM_FSM_READCRC
                {
                    let status = self.read(SDHSTS)?;
                    if status & SDHSTS_ERROR_MASK != 0 {
                        return Err(status_error(0, status));
                    }
                }
                continue;
            }
            let words = available.min(remaining);
            for word in output[..words * 4].chunks_exact_mut(4) {
                let value = self.read(SDDATA)?;
                word.copy_from_slice(&value.to_le_bytes());
            }
            output = &mut output[words * 4..];
            remaining -= words;
        }
        Ok(())
    }

    #[cfg(not(feature = "sd-modules"))]
    fn write_data_block(&mut self, mut input: &[u8]) -> Result<(), SdHostError> {
        let mut remaining = input.len() / 4;
        while remaining != 0 {
            let burst_words = remaining.min(SDDATA_FIFO_PIO_BURST);
            let edm = self.read(SDEDM)?;
            let used = ((edm >> 4) & SDEDM_THRESHOLD_MASK) as usize;
            let available = SDDATA_FIFO_WORDS.saturating_sub(used);
            if available < burst_words {
                let fsm = edm & SDEDM_FSM_MASK;
                if fsm != SDEDM_FSM_WRITEDATA
                    && fsm != SDEDM_FSM_WRITESTART1
                    && fsm != SDEDM_FSM_WRITESTART2
                {
                    let status = self.read(SDHSTS)?;
                    if status & SDHSTS_ERROR_MASK != 0 {
                        return Err(status_error(0, status));
                    }
                }
                continue;
            }
            let words = available.min(burst_words);
            for word in input[..words * 4].chunks_exact(4) {
                let mut bytes = [0u8; 4];
                bytes.copy_from_slice(word);
                self.write(SDDATA, u32::from_le_bytes(bytes))?;
            }
            input = &input[words * 4..];
            remaining -= words;
        }
        Ok(())
    }

    fn wait_transfer_complete(&mut self) -> Result<(), SdHostError> {
        loop {
            let edm = self.read(SDEDM)?;
            let fsm = edm & SDEDM_FSM_MASK;
            let complete = if fsm == SDEDM_FSM_READWAIT {
                self.write(SDEDM, edm | SDEDM_FORCE_DATA_MODE)?;
                true
            } else {
                fsm == SDEDM_FSM_IDENTMODE || fsm == SDEDM_FSM_DATAMODE
            };
            if complete {
                return Ok(());
            }
        }
    }

    #[cfg(not(feature = "sd-modules"))]
    fn wait_write_complete(&mut self) -> Result<(), SdHostError> {
        loop {
            let edm = self.read(SDEDM)?;
            let fsm = edm & SDEDM_FSM_MASK;
            let complete = if fsm == SDEDM_FSM_WRITESTART1 {
                self.write(SDEDM, edm | SDEDM_FORCE_DATA_MODE)?;
                true
            } else {
                fsm == SDEDM_FSM_IDENTMODE || fsm == SDEDM_FSM_DATAMODE
            };
            if complete {
                return Ok(());
            }
        }
    }
}
