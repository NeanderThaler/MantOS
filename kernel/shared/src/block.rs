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

pub fn validate_sectors(
    lba: u64,
    sector_count: u64,
    buffer_len: usize,
) -> Result<usize, BlockError> {
    if buffer_len % SECTOR_SIZE != 0 {
        return Err(BlockError::InvalidBufferLength);
    }
    let count = buffer_len / SECTOR_SIZE;
    if count == 0 {
        return if lba > sector_count {
            Err(BlockError::OutOfBounds)
        } else {
            Ok(0)
        };
    }
    let count_u64 = u64::try_from(count).map_err(|_| BlockError::OffsetOverflow)?;
    let end = lba
        .checked_add(count_u64)
        .ok_or(BlockError::OffsetOverflow)?;
    if end > sector_count {
        return Err(BlockError::OutOfBounds);
    }
    sector_byte_range(lba + count_u64 - 1, sector_count)?;
    Ok(count)
}

/// A 512-byte block device with explicit support and failure semantics.
///
/// Implementations provide the fixed-sector data hooks. The default hooks
/// reject operations as unsupported. Implementations must leave the output
/// buffer unchanged on a single-sector read error and storage unchanged on a
/// single-sector write error. A run may leave a read or write prefix when a
/// later sector fails. Written sectors may stay in a device cache until
/// [`flush`](Self::flush).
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

    /// Reads a run of neighbouring sectors. The default preserves the
    /// single-sector device contract.
    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        for index in 0..count {
            let offset = index * SECTOR_SIZE;
            self.read_sector(
                lba + index as u64,
                &mut buffer[offset..offset + SECTOR_SIZE],
            )?;
        }
        Ok(())
    }

    /// Writes a run of neighbouring sectors in order. The default preserves
    /// the single-sector device contract.
    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        for index in 0..count {
            let offset = index * SECTOR_SIZE;
            self.write_sector(lba + index as u64, &buffer[offset..offset + SECTOR_SIZE])?;
        }
        Ok(())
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

    /// Write hook for filesystem metadata and file updates. Raw device users
    /// continue to use [`BlockDevice::write_sector`], so a device can keep those
    /// operations restricted while allowing a mounted filesystem to grow.
    #[doc(hidden)]
    fn write_sector_for_filesystem(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.write_sector(lba, buffer)
    }
}
