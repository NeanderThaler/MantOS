//! A USB stick with exactly one FAT32 MBR partition.
//!
//! FAT32 uses absolute device LBAs. This wrapper keeps those LBAs, but allows
//! access only to the selected partition after the MBR has been checked.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::block::{BlockDevice, BlockError, Sector};
use crate::fat32::{Fat32, Fat32Error};
use crate::partition::{read_mbr, Partition, PartitionError};

const PRESENT: u32 = 1 << 31;
const GENERATION: u32 = PRESENT - 1;
const USB_OWNER: u32 = 1 << 31;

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

/// One owner at a time. Cancellation releases the owner immediately; the USB
/// request mailbox keeps its own static buffer until that request has ended.
pub struct VolumeLock {
    owner: AtomicU32,
}

impl VolumeLock {
    pub const fn new() -> Self {
        Self {
            owner: AtomicU32::new(0),
        }
    }

    pub fn acquire(&self, owner: u32) -> bool {
        self.acquire_mode(owner, false)
    }

    /// Acquires the lock for an operation that may sleep in its driver.
    pub fn acquire_usb(&self, owner: u32) -> bool {
        self.acquire_mode(owner, true)
    }

    fn acquire_mode(&self, owner: u32, usb: bool) -> bool {
        if owner == 0 || owner & USB_OWNER != 0 {
            return false;
        }
        let requested = owner | if usb { USB_OWNER } else { 0 };
        let mut old = self.owner.load(Ordering::Acquire);
        loop {
            if old != 0 {
                return false;
            }
            match self.owner.compare_exchange_weak(
                old,
                requested,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => old = actual,
            }
        }
    }

    pub fn release(&self, owner: u32) {
        let _ = self.owner.compare_exchange(
            owner | USB_OWNER,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        let _ = self.owner.compare_exchange(
            owner,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Releases a killed USB owner without touching a newer owner's lock.
    pub fn cancel(&self, owner: u32) -> bool {
        self.owner
            .compare_exchange(owner | USB_OWNER, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn is_owned_by(&self, owner: u32) -> bool {
        owner != 0 && self.owner.load(Ordering::Acquire) & !USB_OWNER == owner
    }

    pub fn is_usb_owned_by(&self, owner: u32) -> bool {
        owner != 0 && self.owner.load(Ordering::Acquire) == owner | USB_OWNER
    }

    pub fn is_usb_owned(&self) -> bool {
        self.owner.load(Ordering::Acquire) & USB_OWNER != 0
    }
}

impl Default for VolumeLock {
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

    fn inside(&self, lba: u64) -> bool {
        let range = self.partition.range();
        lba >= range.start && lba < range.end
    }
}

impl<B: BlockDevice> BlockDevice for UsbVolume<'_, B> {
    /// The raw device size is needed for absolute-LBA validation.
    /// The partition hook below rejects every other LBA.
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.check(false)?;
        if !self.inside(lba) {
            return Err(BlockError::OutOfBounds);
        }
        // Do not expose data if removal happens during the transfer.
        let mut temporary = [0; crate::block::SECTOR_SIZE];
        self.device.read_sector(lba, &mut temporary)?;
        self.check(false)?;
        buffer.copy_from_slice(&temporary);
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.check(true)?;
        if !self.inside(lba) {
            return Err(BlockError::OutOfBounds);
        }
        self.device.write_sector(lba, buffer)?;
        self.check(true)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.check(false)?;
        self.device.flush()?;
        self.check(false)
    }
}
