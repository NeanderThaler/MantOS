//! Allocation-free BCM2835 SD command/response operations over a mockable SPI transport.
//!
//! This is a protocol model, not a BCM2835 hardware driver. It does not access
//! MMIO. The caller supplies nonblocking transport operations and a poll budget;
//! consequently, `Timeout` means the budget was exhausted, not a wall-clock deadline.

use crate::block::{sector_byte_range, BlockDevice, BlockError, Sector, SECTOR_SIZE};

pub const CMD17: u8 = 17;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportError {
    Failed,
}

/// Nonblocking byte I/O supplied by the caller.
///
/// `Ok(None)` from `try_read` means that no byte is currently available. Both
/// operations must return rather than wait for hardware or a wall-clock delay.
pub trait SdTransport {
    fn try_write(&mut self, byte: u8) -> Result<(), TransportError>;
    fn try_read(&mut self) -> Result<Option<u8>, TransportError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdError {
    InvalidCommand,
    InvalidBufferLength,
    OutOfBounds,
    OffsetOverflow,
    AddressTooLarge,
    TransportFailed,
    Timeout,
    MalformedResponse,
    CommandFailed(u8),
    DataError(u8),
    CrcMismatch,
    WriteUnsupported,
}

/// Encodes one six-byte SPI SD command, including its CRC-7 byte.
pub fn command_frame(command: u8, argument: u32) -> Result<[u8; 6], SdError> {
    if command > 63 {
        return Err(SdError::InvalidCommand);
    }
    let mut frame = [0u8; 6];
    frame[0] = 0x40 | command;
    frame[1..5].copy_from_slice(&argument.to_be_bytes());
    frame[5] = crc7(&frame[..5]);
    Ok(frame)
}

/// Parses an R1 response byte. `0xff` is a wait state and is rejected here;
/// the command loop handles it before calling this parser.
pub fn parse_r1(response: u8) -> Result<u8, SdError> {
    if response & 0x80 != 0 {
        return Err(SdError::MalformedResponse);
    }
    Ok(response)
}

/// A read-only SD command/response model using caller-provided transport.
pub struct SdCard<T> {
    transport: T,
    sector_count: u64,
    block_addressing: bool,
    max_polls: usize,
}

impl<T: SdTransport> SdCard<T> {
    pub fn new(transport: T, sector_count: u64, block_addressing: bool, max_polls: usize) -> Self {
        Self {
            transport,
            sector_count,
            block_addressing,
            max_polls,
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

    pub fn sector_count(&self) -> u64 {
        self.sector_count
    }

    /// Sends a command and returns its R1 byte, including command error flags.
    pub fn command(&mut self, command: u8, argument: u32) -> Result<u8, SdError> {
        let frame = command_frame(command, argument)?;
        let mut remaining = self.max_polls;
        let mut exchange = Exchange::new(&mut self.transport, &mut remaining);
        exchange.command(&frame)
    }

    /// Reads exactly one sector, leaving `buffer` unchanged on every error.
    pub fn read_sector(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), SdError> {
        let range = self.validate_sector(lba, buffer.len())?;
        let argument = self.command_argument(lba, range.start)?;
        let frame = command_frame(CMD17, argument)?;
        let mut staged = [0u8; SECTOR_SIZE];
        let mut remaining = self.max_polls;
        let mut exchange = Exchange::new(&mut self.transport, &mut remaining);

        let response = exchange.command(&frame)?;
        if response != 0 {
            return Err(SdError::CommandFailed(response));
        }

        loop {
            match exchange.read_optional()? {
                Some(0xff) | None => continue,
                Some(0xfe) => break,
                Some(token) => return Err(SdError::DataError(token)),
            }
        }

        for byte in staged.iter_mut() {
            *byte = exchange.read_byte()?;
        }
        let crc_high = exchange.read_byte()?;
        let crc_low = exchange.read_byte()?;
        let received_crc = u16::from_be_bytes([crc_high, crc_low]);
        if received_crc != crc16(&staged) {
            return Err(SdError::CrcMismatch);
        }

        buffer.copy_from_slice(&staged);
        Ok(())
    }

    /// Writes are deliberately unsupported; validation still occurs first.
    pub fn write_sector(&mut self, lba: u64, buffer: &[u8]) -> Result<(), SdError> {
        self.validate_sector(lba, buffer.len())?;
        Err(SdError::WriteUnsupported)
    }

    fn validate_sector(
        &self,
        lba: u64,
        buffer_len: usize,
    ) -> Result<core::ops::Range<u64>, SdError> {
        if buffer_len != SECTOR_SIZE {
            return Err(SdError::InvalidBufferLength);
        }
        sector_byte_range(lba, self.sector_count).map_err(|error| match error {
            BlockError::OutOfBounds => SdError::OutOfBounds,
            BlockError::OffsetOverflow => SdError::OffsetOverflow,
            _ => SdError::OutOfBounds,
        })
    }

    fn command_argument(&self, lba: u64, byte_offset: u64) -> Result<u32, SdError> {
        let address = if self.block_addressing {
            lba
        } else {
            byte_offset
        };
        u32::try_from(address).map_err(|_| SdError::AddressTooLarge)
    }
}

impl<T: SdTransport> BlockDevice for SdCard<T> {
    fn sector_count(&self) -> u64 {
        self.sector_count
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_sector(lba, buffer).map_err(block_error)
    }
}

fn block_error(error: SdError) -> BlockError {
    match error {
        SdError::InvalidBufferLength => BlockError::InvalidBufferLength,
        SdError::OutOfBounds => BlockError::OutOfBounds,
        SdError::OffsetOverflow => BlockError::OffsetOverflow,
        SdError::WriteUnsupported => BlockError::WriteUnsupported,
        _ => BlockError::ReadFailed,
    }
}

struct Exchange<'a, T> {
    transport: &'a mut T,
    remaining: &'a mut usize,
}

impl<'a, T: SdTransport> Exchange<'a, T> {
    fn new(transport: &'a mut T, remaining: &'a mut usize) -> Self {
        Self {
            transport,
            remaining,
        }
    }

    fn command(&mut self, frame: &[u8; 6]) -> Result<u8, SdError> {
        for &byte in frame {
            self.write_byte(byte)?;
        }
        loop {
            match self.read_optional()? {
                Some(0xff) | None => continue,
                Some(response) => return parse_r1(response),
            }
        }
    }

    fn write_byte(&mut self, byte: u8) -> Result<(), SdError> {
        if *self.remaining == 0 {
            return Err(SdError::Timeout);
        }
        *self.remaining -= 1;
        self.transport
            .try_write(byte)
            .map_err(|_| SdError::TransportFailed)
    }

    fn read_optional(&mut self) -> Result<Option<u8>, SdError> {
        if *self.remaining == 0 {
            return Err(SdError::Timeout);
        }
        *self.remaining -= 1;
        self.transport
            .try_read()
            .map_err(|_| SdError::TransportFailed)
    }

    fn read_byte(&mut self) -> Result<u8, SdError> {
        loop {
            if let Some(byte) = self.read_optional()? {
                return Ok(byte);
            }
        }
    }
}

fn crc7(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x12
            } else {
                crc << 1
            };
        }
    }
    (crc & 0xfe) | 1
}

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in bytes {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}
