//! Allocation-free, fixed-size block-device operations.
//!
//! The public operations accept byte slices and validate both the LBA and the
//! exact sector length before calling a device. Device hooks use fixed-size
//! arrays, so they cannot accidentally process a short or oversized buffer.

use core::ops::Range;

pub const SECTOR_SIZE: usize = 512;
pub type Sector = [u8; SECTOR_SIZE];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockError {
    InvalidBufferLength,
    OutOfBounds,
    OffsetOverflow,
    ReadUnsupported,
    WriteUnsupported,
    ReadFailed,
    WriteFailed,
}

/// Returns the checked byte range for one sector.
///
/// The LBA must be below `sector_count`, and both the offset and the end of the
/// sector must be representable as `u64`.
pub fn sector_byte_range(lba: u64, sector_count: u64) -> Result<Range<u64>, BlockError> {
    if lba >= sector_count {
        return Err(BlockError::OutOfBounds);
    }
    let start = lba
        .checked_mul(SECTOR_SIZE as u64)
        .ok_or(BlockError::OffsetOverflow)?;
    let end = start
        .checked_add(SECTOR_SIZE as u64)
        .ok_or(BlockError::OffsetOverflow)?;
    Ok(start..end)
}

fn validate_sector(lba: u64, sector_count: u64, buffer_len: usize) -> Result<(), BlockError> {
    if buffer_len != SECTOR_SIZE {
        return Err(BlockError::InvalidBufferLength);
    }
    sector_byte_range(lba, sector_count).map(|_| ())
}

/// A 512-byte block device with explicit support and failure semantics.
///
/// Implementations provide the fixed-sector data hooks. The default hooks
/// reject operations as unsupported. Implementations must leave the output
/// buffer unchanged on a read error and storage unchanged on a write error.
/// Written sectors may stay in a cache of the device until [`flush`](Self::flush).
pub trait BlockDevice {
    fn sector_count(&self) -> u64;

    /// Waits until everything written before is safe from a power loss.
    fn flush(&mut self) -> Result<(), BlockError> {
        Ok(())
    }

    /// Reads exactly one sector, or returns a validation/device error.
    fn read_sector(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        validate_sector(lba, self.sector_count(), buffer.len())?;
        let buffer: &mut Sector = buffer
            .try_into()
            .map_err(|_| BlockError::InvalidBufferLength)?;
        self.read_sector_data(lba, buffer)
    }

    /// Writes exactly one sector, or returns a validation/device error.
    fn write_sector(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        validate_sector(lba, self.sector_count(), buffer.len())?;
        let buffer: &Sector = buffer
            .try_into()
            .map_err(|_| BlockError::InvalidBufferLength)?;
        self.write_sector_data(lba, buffer)
    }

    /// Device-specific read hook called only with a validated sector slice.
    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        let _ = (lba, buffer);
        Err(BlockError::ReadUnsupported)
    }

    /// Device-specific write hook called only with a validated sector slice.
    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        let _ = (lba, buffer);
        Err(BlockError::WriteUnsupported)
    }
}
