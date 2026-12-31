//! A bounded FAT32 partition on a USB stick.
//!
//! FAT32 uses absolute device LBAs. This wrapper keeps those LBAs, but allows
//! access only to the selected partition after the MBR has been checked.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::block::{validate_sectors, BlockDevice, BlockError, Sector};
use crate::fat32::{Fat32, Fat32Error};
use crate::partition::{read_mbr, Partition, PartitionError};

const PRESENT: u32 = 1 << 31;
const GENERATION: u32 = PRESENT - 1;

/// The identity of the currently attached stick.
///
/// Removal clears `PRESENT` without losing the generation. A new attachment
/// increments it, so a mount of an old stick can never match a new one.
pub struct Generation {
    state: AtomicU32,
}

impl Generation {
    pub const fn new() -> Self {
        Self {
            state: AtomicU32::new(0),
        }
    }

    /// Marks a newly attached stick present and returns its new generation.
    pub fn attach(&self) -> u32 {
        let mut old = self.state.load(Ordering::Acquire);
        loop {
            let generation = ((old & GENERATION).wrapping_add(1)) & GENERATION;
            let generation = if generation == 0 { 1 } else { generation };
            let new = PRESENT | generation;
            match self.state.compare_exchange_weak(
                old,
                new,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return generation,
                Err(actual) => old = actual,
            }
        }
    }

    /// Makes every existing mount stale. The generation is retained for replug.
    pub fn remove(&self) {
        self.state.fetch_and(!PRESENT, Ordering::AcqRel);
    }

    pub fn is_present(&self) -> bool {
        self.state.load(Ordering::Acquire) & PRESENT != 0
    }

    /// The current generation, or `None` while no stick is attached.
    pub fn generation(&self) -> Option<u32> {
        let state = self.state.load(Ordering::Acquire);
        (state & PRESENT != 0).then_some(state & GENERATION)
    }

    fn is_current(&self, generation: u32) -> bool {
        self.state.load(Ordering::Acquire) == PRESENT | generation
    }
}

impl Default for Generation {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsbVolumeError {
    Partition(PartitionError),
    NotSinglePartition,
    Removed,
    Fat32(Fat32Error),
}

impl From<PartitionError> for UsbVolumeError {
    fn from(error: PartitionError) -> Self {
        Self::Partition(error)
    }
}

impl From<Fat32Error> for UsbVolumeError {
    fn from(error: Fat32Error) -> Self {
        Self::Fat32(error)
    }
}

/// A whole-device block device restricted to one validated FAT32 partition.
pub struct UsbVolume<'a, B: BlockDevice> {
    device: B,
    partition: Partition,
    state: &'a Generation,
    generation: u32,
}

impl<'a, B: BlockDevice> UsbVolume<'a, B> {
    /// Checks the MBR and mounts its only partition as FAT32.
    pub fn mount(mut device: B, state: &'a Generation) -> Result<Fat32<Self>, UsbVolumeError> {
        let generation = state.generation().ok_or(UsbVolumeError::Removed)?;
        let mbr = match read_mbr(&mut device) {
            Ok(mbr) => mbr,
            Err(_) if !state.is_current(generation) => return Err(UsbVolumeError::Removed),
            Err(error) => return Err(UsbVolumeError::Partition(error)),
        };
        if !state.is_current(generation) {
            return Err(UsbVolumeError::Removed);
        }
        let mut entries = mbr.entries().iter().flatten();
        let partition = entries.next().copied().ok_or(UsbVolumeError::NotSinglePartition)?;
        if entries.next().is_some() || !partition.is_fat32() {
            return Err(UsbVolumeError::NotSinglePartition);
        }
        Self::mount_at_generation(device, state, partition, generation)
    }

    /// Mounts one FAT32 entry obtained from a checked MBR on this attachment.
    pub fn mount_partition(
        device: B,
        state: &'a Generation,
        partition: Partition,
    ) -> Result<Fat32<Self>, UsbVolumeError> {
        let generation = state.generation().ok_or(UsbVolumeError::Removed)?;
        partition.require_fat32()?;
        Self::mount_at_generation(device, state, partition, generation)
    }

    fn mount_at_generation(
        device: B,
        state: &'a Generation,
        partition: Partition,
        generation: u32,
    ) -> Result<Fat32<Self>, UsbVolumeError> {
        let volume = Self {
            device,
            partition,
            state,
            generation,
        };
        match Fat32::mount_partition(volume, partition) {
            Ok(files) => Ok(files),
            Err(_) if !state.is_current(generation) => Err(UsbVolumeError::Removed),
            Err(error) => Err(UsbVolumeError::Fat32(error)),
        }
    }

    pub const fn partition(&self) -> &Partition {
        &self.partition
    }

    pub const fn generation(&self) -> u32 {
        self.generation
    }

    pub const fn device(&self) -> &B {
        &self.device
    }

    pub fn device_mut(&mut self) -> &mut B {
        &mut self.device
    }

    pub fn into_inner(self) -> B {
        self.device
    }

    fn check(&self, write: bool) -> Result<(), BlockError> {
        if self.state.is_current(self.generation) {
            return Ok(());
        }
        Err(if write {
            BlockError::WriteFailed
        } else {
            BlockError::ReadFailed
        })
    }

    fn check_range(&self, lba: u64, length: usize) -> Result<(), BlockError> {
        let sectors = validate_sectors(lba, self.device.sector_count(), length)? as u64;
        let range = self.partition.range();
        if lba < range.start || lba + sectors > range.end {
            return Err(BlockError::OutOfBounds);
        }
        Ok(())
    }
}

impl<B: BlockDevice> BlockDevice for UsbVolume<'_, B> {
    /// The raw device size, because FAT32 uses absolute places. Every sector outside
    /// of the partition is refused.
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_sectors(lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.check(false)?;
        self.check_range(lba, buffer.len())?;
        self.device.read_sectors(lba, buffer)?;
        self.check(false)
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.check(true)?;
        self.check_range(lba, buffer.len())?;
        self.device.write_sectors(lba, buffer)?;
        self.check(true)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.check(false)?;
        self.device.flush()?;
        self.check(false)
    }
}
