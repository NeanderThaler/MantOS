//! Offline BCM2835 SD-host register state machine for read-only CMD17 access.
//!
//! This is a protocol model, not a BCM2835 hardware driver. It never
//! dereferences an MMIO address. The caller supplies register access and a
//! register-read budget; no wall-clock delay or actual MMIO is involved.

use crate::block::{sector_byte_range, BlockDevice, BlockError, Sector};
pub use crate::block::SECTOR_SIZE;

pub const CONTROLLER_BASE: u32 = 0x2020_2000;

pub const SDCMD: u32 = 0x00;
pub const SDARG: u32 = 0x04;
pub const SDTOUT: u32 = 0x08;
pub const SDCDIV: u32 = 0x0c;
pub const SDRSP0: u32 = 0x10;
pub const SDHSTS: u32 = 0x20;
pub const SDVDD: u32 = 0x30;
pub const SDEDM: u32 = 0x34;
pub const SDHCFG: u32 = 0x38;
pub const SDHBCT: u32 = 0x3c;
pub const SDDATA: u32 = 0x40;
pub const SDHBLC: u32 = 0x50;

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
pub const SDHSTS_TRANSFER_ERROR_MASK: u32 = SDHSTS_CRC7_ERROR
    | SDHSTS_CRC16_ERROR
    | SDHSTS_REW_TIME_OUT
    | SDHSTS_FIFO_ERROR;
pub const SDHSTS_ERROR_MASK: u32 = SDHSTS_CMD_TIME_OUT | SDHSTS_TRANSFER_ERROR_MASK;

pub const SDHCFG_WIDE_INT_BUS: u32 = 1 << 1;
pub const SDHCFG_SLOW_CARD: u32 = 1 << 3;
pub const SDEDM_THRESHOLD_MASK: u32 = 0x1f;
pub const SDEDM_WRITE_THRESHOLD_SHIFT: u32 = 9;
pub const SDEDM_READ_THRESHOLD_SHIFT: u32 = 14;

pub const CMD17: u32 = 17;
pub const CMD17_LAUNCH: u32 = SDCMD_NEW_FLAG | SDCMD_READ_CMD | CMD17;
pub const R1_ERROR_MASK: u32 = 0xfff9_a000;

const DEFAULT_SDTOUT: u32 = 0x00f0_0000;
const RESET_STATUS_CLEAR: u32 = 0x7f8;
const FIFO_THRESHOLD: u32 = 4;
const INITIAL_SDHCFG: u32 = SDHCFG_WIDE_INT_BUS | SDHCFG_SLOW_CARD;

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
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdHostError {
    RegisterFailed,
    NotInitialized,
    InvalidBufferLength,
    OutOfBounds,
    OffsetOverflow,
    AddressTooLarge,
    Timeout,
    CommandFailed(u32),
    StatusFailed(u32),
    ResponseFailed(u32),
    WriteUnsupported,
}

/// A read-only controller model. Initialization configures the controller
/// registers only; it does not perform card identification or any card write.
pub struct SdHost<T> {
    io: T,
    sector_count: u64,
    block_addressing: bool,
    max_polls: usize,
    initialized: bool,
}

impl<T: RegisterIo> SdHost<T> {
    pub fn new(io: T, sector_count: u64, block_addressing: bool, max_polls: usize) -> Self {
        Self {
            io,
            sector_count,
            block_addressing,
            max_polls,
            initialized: false,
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

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Performs the bounded controller reset/configuration sequence.
    ///
    /// The caller remains responsible for power, pin muxing, clock setup and
    /// any required settling delays. No card command is issued here.
    pub fn initialize(&mut self) -> Result<(), SdHostError> {
        self.initialized = false;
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
        write_register(&mut self.io, SDVDD, 1)?;
        write_register(&mut self.io, SDHCFG, INITIAL_SDHCFG)?;
        write_register(&mut self.io, SDCDIV, 0)?;

        self.initialized = true;
        Ok(())
    }

    /// Reads one 512-byte sector with CMD17, returning only after the block
    /// completion status. The output is staged and is unchanged on every error.
    pub fn read_sector(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), SdHostError> {
        let argument = self.validate_sector(lba, buffer.len())?;
        if !self.initialized {
            return Err(SdHostError::NotInitialized);
        }

        let mut poll = Poll::new(&mut self.io, self.max_polls);
        poll.wait_command_idle()?;
        let status = poll.read(SDHSTS)?;
        if status & SDHSTS_ERROR_MASK != 0 {
            return Err(status_error(0, status));
        }

        poll.write(SDARG, argument)?;
        poll.write(SDHBCT, SECTOR_SIZE as u32)?;
        poll.write(SDHBLC, 1)?;
        poll.write(SDCMD, CMD17_LAUNCH)?;

        let command = poll.wait_command()?;
        let status = poll.read(SDHSTS)?;
        if command & SDCMD_FAIL_FLAG != 0 || status & SDHSTS_ERROR_MASK != 0 {
            return Err(status_error(command, status));
        }
        let response = poll.read(SDRSP0)?;
        if response & R1_ERROR_MASK != 0 {
            return Err(SdHostError::ResponseFailed(response));
        }

        let mut staged = [0u8; SECTOR_SIZE];
        for word in staged.chunks_exact_mut(4) {
            poll.wait_status(SDHSTS_DATA_FLAG)?;
            let value = poll.read(SDDATA)?;
            word.copy_from_slice(&value.to_le_bytes());
        }
        poll.wait_status(SDHSTS_BLOCK_IRPT)?;

        buffer.copy_from_slice(&staged);
        Ok(())
    }

    /// Sector writes are deliberately unsupported; validation still occurs first.
    pub fn write_sector(&mut self, lba: u64, buffer: &[u8]) -> Result<(), SdHostError> {
        self.validate_sector(lba, buffer.len())?;
        Err(SdHostError::WriteUnsupported)
    }

    fn validate_sector(&self, lba: u64, buffer_len: usize) -> Result<u32, SdHostError> {
        if buffer_len != SECTOR_SIZE {
            return Err(SdHostError::InvalidBufferLength);
        }
        let range = sector_byte_range(lba, self.sector_count).map_err(map_block_error)?;
        let address = if self.block_addressing { lba } else { range.start };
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

    fn write_sector_data(&mut self, lba: u64, _buffer: &Sector) -> Result<(), BlockError> {
        self.validate_sector(lba, SECTOR_SIZE).map_err(map_host_error)?;
        Err(BlockError::WriteUnsupported)
    }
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

struct Poll<'a, T> {
    io: &'a mut T,
    remaining: usize,
}

impl<'a, T: RegisterIo> Poll<'a, T> {
    fn new(io: &'a mut T, max_polls: usize) -> Self {
        Self { io, remaining: max_polls }
    }

    fn read(&mut self, offset: u32) -> Result<u32, SdHostError> {
        if self.remaining == 0 {
            return Err(SdHostError::Timeout);
        }
        self.remaining -= 1;
        read_register(self.io, offset)
    }

    fn write(&mut self, offset: u32, value: u32) -> Result<(), SdHostError> {
        write_register(self.io, offset, value)
    }

    fn wait_command_idle(&mut self) -> Result<(), SdHostError> {
        self.wait_command().map(|_| ())
    }

    fn wait_command(&mut self) -> Result<u32, SdHostError> {
        loop {
            let command = self.read(SDCMD)?;
            if command & SDCMD_NEW_FLAG == 0 {
                return Ok(command);
            }
        }
    }

    fn wait_status(&mut self, flag: u32) -> Result<(), SdHostError> {
        loop {
            let status = self.read(SDHSTS)?;
            if status & SDHSTS_ERROR_MASK != 0 {
                return Err(status_error(0, status));
            }
            if status & flag != 0 {
                return Ok(());
            }
        }
    }
}
