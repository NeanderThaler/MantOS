//! Append-only MLGR records in a caller-owned, preallocated sector range.
//!
//! Each slot is one 512-byte sector. A slot contains either all zeroes or one
//! complete MLGR v1 record at offset zero followed only by zero padding. The
//! caller owns exclusive access to the range; this module does not allocate,
//! map MMIO, or connect the log to a filesystem.

use mantos_core::log::{EncodeError, Record, CHECKSUM_LEN, HEADER_LEN};

use crate::block::{Sector, SECTOR_SIZE};
use crate::sdhost::{
    CheckedWriteResult, RegisterIo, SdHost, SdHostError, StorageModification, WriteError,
    WritePhase,
};

pub const SLOT_SIZE: usize = SECTOR_SIZE;

/// The sector operations needed by [`PreallocatedLog`].
///
/// Implementations must return the checked-write result rather than hiding a
/// partial or unknown write behind an ordinary I/O error. The default write
/// hooks make it possible to implement either `write_sector` or
/// `write_sector_checked`; an implementation that provides neither reports an
/// unsupported, pre-launch write.
pub trait LogSectorIo {
    /// Total absolute device sector count used to bound the log range.
    /// Devices with an unknown count may retain the default; bounded devices
    /// should override it so invalid regions are rejected before I/O.
    fn sector_count(&self) -> u64 {
        u64::MAX
    }

    fn read_sector(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), SdHostError>;

    fn write_sector(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        let _ = (lba, buffer);
        Err(WriteError {
            phase: WritePhase::BeforeLaunch,
            error: SdHostError::WriteUnsupported,
            storage: StorageModification::NotModified,
        })
    }

    fn write_sector_checked(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        self.write_sector(lba, buffer)
    }
}

impl<T: RegisterIo> LogSectorIo for SdHost<T> {
    fn sector_count(&self) -> u64 {
        SdHost::sector_count(self)
    }

    fn read_sector(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), SdHostError> {
        SdHost::read_sector(self, lba, buffer)
    }

    fn write_sector(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        SdHost::write_sector_checked(self, lba, buffer)
    }

    fn write_sector_checked(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        SdHost::write_sector_checked(self, lba, buffer)
    }
}

impl<I: LogSectorIo> LogSectorIo for &mut I {
    fn sector_count(&self) -> u64 {
        LogSectorIo::sector_count(&**self)
    }

    fn read_sector(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), SdHostError> {
        LogSectorIo::read_sector(&mut **self, lba, buffer)
    }

    fn write_sector(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        LogSectorIo::write_sector(&mut **self, lba, buffer)
    }

    fn write_sector_checked(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        LogSectorIo::write_sector_checked(&mut **self, lba, buffer)
    }
}

/// The write gate for a recovered log.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreallocatedLogState {
    Ready,
    NeedsRecovery,
}

/// Recovery position and slot counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveryMetadata {
    pub next_slot: u64,
    pub valid_count: u64,
    pub damaged_count: u64,
}

/// Errors produced while recovering or appending to a preallocated log.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreallocatedLogError {
    InvalidGeometry,
    GeometryOverflow,
    OutsideDevice,
    Read(SdHostError),
    Write(WriteError),
    Readback(SdHostError),
    Encode(EncodeError),
    Full,
    NeedsRecovery,
    NonZeroSlot,
    ReadbackMismatch,
}

/// An append-only log over an exclusive range of 512-byte slots.
///
/// `new` validates geometry but does not perform I/O. Call [`recover`](Self::recover)
/// before appending. [`open`](Self::open) performs both steps in one call.
pub struct PreallocatedLog<I> {
    io: I,
    first_lba: u64,
    slot_count: u64,
    next_slot: u64,
    valid_count: u64,
    damaged_count: u64,
    state: PreallocatedLogState,
}

impl<I: LogSectorIo> PreallocatedLog<I> {
    /// Validates a nonempty range without reading or writing storage.
    ///
    /// The returned log starts in [`PreallocatedLogState::NeedsRecovery`].
    pub fn new(io: I, first_lba: u64, slot_count: u64) -> Result<Self, PreallocatedLogError> {
        validate_geometry(first_lba, slot_count, io.sector_count())?;
        Ok(Self {
            io,
            first_lba,
            slot_count,
            next_slot: 0,
            valid_count: 0,
            damaged_count: 0,
            state: PreallocatedLogState::NeedsRecovery,
        })
    }

    /// Validates the range and recovers it before returning the log.
    pub fn open(io: I, first_lba: u64, slot_count: u64) -> Result<Self, PreallocatedLogError> {
        let mut log = Self::new(io, first_lba, slot_count)?;
        log.recover()?;
        Ok(log)
    }

    /// Scans every slot and establishes the append position.
    ///
    /// Valid records and damaged nonzero slots are both retained. The next
    /// slot is the first all-zero slot after the last nonzero slot, or zero for
    /// an entirely unused range. A full range returns
    /// [`Full`](PreallocatedLogError::Full) after updating the metadata, so the
    /// object remains available for
    /// inspection and subsequent appends report `Full` without writing.
    pub fn recover(&mut self) -> Result<RecoveryMetadata, PreallocatedLogError> {
        let mut valid_count = 0u64;
        let mut damaged_count = 0u64;
        let mut last_nonzero = None;

        for slot in 0..self.slot_count {
            let lba = self.lba_for_slot(slot)?;
            let mut sector = [0u8; SLOT_SIZE];
            if let Err(error) = self.io.read_sector(lba, &mut sector) {
                self.state = PreallocatedLogState::NeedsRecovery;
                return Err(PreallocatedLogError::Read(error));
            }

            if sector.iter().all(|byte| *byte == 0) {
                continue;
            }
            last_nonzero = Some(slot);
            if decode_slot(&sector).is_some() {
                valid_count = valid_count
                    .checked_add(1)
                    .ok_or(PreallocatedLogError::GeometryOverflow)?;
            } else {
                damaged_count = damaged_count
                    .checked_add(1)
                    .ok_or(PreallocatedLogError::GeometryOverflow)?;
            }
        }

        let next_slot = match last_nonzero {
            Some(last) => last
                .checked_add(1)
                .ok_or(PreallocatedLogError::GeometryOverflow)?,
            None => 0,
        };
        let metadata = RecoveryMetadata {
            next_slot,
            valid_count,
            damaged_count,
        };
        self.next_slot = next_slot;
        self.valid_count = valid_count;
        self.damaged_count = damaged_count;
        self.state = PreallocatedLogState::Ready;

        if next_slot == self.slot_count {
            Err(PreallocatedLogError::Full)
        } else {
            Ok(metadata)
        }
    }

    /// Appends one record to the recovered append slot.
    ///
    /// The target is read and required to be all zero before the checked write.
    /// A successful write is followed by a complete readback comparison. Any
    /// uncertain write or readback outcome latches `NeedsRecovery`; only a
    /// pre-launch `NotModified` write error leaves the log retryable.
    pub fn append(&mut self, record: Record<'_>) -> Result<(), PreallocatedLogError> {
        if self.state == PreallocatedLogState::NeedsRecovery {
            return Err(PreallocatedLogError::NeedsRecovery);
        }
        if self.next_slot >= self.slot_count {
            return Err(PreallocatedLogError::Full);
        }

        let mut encoded = [0u8; SLOT_SIZE];
        record
            .encode(&mut encoded)
            .map_err(PreallocatedLogError::Encode)?;

        let lba = self.lba_for_slot(self.next_slot)?;
        let mut target = [0u8; SLOT_SIZE];
        if let Err(error) = self.io.read_sector(lba, &mut target) {
            self.state = PreallocatedLogState::NeedsRecovery;
            return Err(PreallocatedLogError::Read(error));
        }
        if target.iter().any(|byte| *byte != 0) {
            self.state = PreallocatedLogState::NeedsRecovery;
            return Err(PreallocatedLogError::NonZeroSlot);
        }

        match self.io.write_sector_checked(lba, &encoded) {
            Ok(()) => {}
            Err(error) => {
                if error.phase != WritePhase::BeforeLaunch
                    || error.storage != StorageModification::NotModified
                {
                    self.state = PreallocatedLogState::NeedsRecovery;
                }
                return Err(PreallocatedLogError::Write(error));
            }
        }

        let mut readback = [0u8; SLOT_SIZE];
        if let Err(error) = self.io.read_sector(lba, &mut readback) {
            self.state = PreallocatedLogState::NeedsRecovery;
            return Err(PreallocatedLogError::Readback(error));
        }
        if readback != encoded {
            self.state = PreallocatedLogState::NeedsRecovery;
            return Err(PreallocatedLogError::ReadbackMismatch);
        }

        self.valid_count = self
            .valid_count
            .checked_add(1)
            .ok_or(PreallocatedLogError::GeometryOverflow)?;
        self.next_slot = self
            .next_slot
            .checked_add(1)
            .ok_or(PreallocatedLogError::GeometryOverflow)?;
        Ok(())
    }

    pub const fn first_lba(&self) -> u64 {
        self.first_lba
    }

    /// Returns the exclusive end LBA of the log range.
    pub const fn end_lba(&self) -> u64 {
        self.first_lba + self.slot_count
    }

    pub const fn slot_count(&self) -> u64 {
        self.slot_count
    }

    pub const fn next_slot(&self) -> u64 {
        self.next_slot
    }

    pub const fn valid_count(&self) -> u64 {
        self.valid_count
    }

    pub const fn damaged_count(&self) -> u64 {
        self.damaged_count
    }

    pub const fn metadata(&self) -> RecoveryMetadata {
        RecoveryMetadata {
            next_slot: self.next_slot,
            valid_count: self.valid_count,
            damaged_count: self.damaged_count,
        }
    }

    pub const fn state(&self) -> PreallocatedLogState {
        self.state
    }

    pub const fn needs_recovery(&self) -> bool {
        matches!(self.state, PreallocatedLogState::NeedsRecovery)
    }

    pub fn device(&self) -> &I {
        &self.io
    }

    pub fn device_mut(&mut self) -> &mut I {
        &mut self.io
    }

    pub fn into_inner(self) -> I {
        self.io
    }

    fn lba_for_slot(&self, slot: u64) -> Result<u64, PreallocatedLogError> {
        if slot >= self.slot_count {
            return Err(PreallocatedLogError::Full);
        }
        self.first_lba
            .checked_add(slot)
            .ok_or(PreallocatedLogError::GeometryOverflow)
    }
}

fn validate_geometry(
    first_lba: u64,
    slot_count: u64,
    device_sector_count: u64,
) -> Result<(), PreallocatedLogError> {
    if first_lba == 0 || slot_count == 0 || device_sector_count == 0 {
        return Err(PreallocatedLogError::InvalidGeometry);
    }
    let end_lba = first_lba
        .checked_add(slot_count)
        .ok_or(PreallocatedLogError::GeometryOverflow)?;
    let last_lba = end_lba - 1;
    let last_byte = last_lba
        .checked_mul(SECTOR_SIZE as u64)
        .ok_or(PreallocatedLogError::GeometryOverflow)?;
    last_byte
        .checked_add(SECTOR_SIZE as u64)
        .ok_or(PreallocatedLogError::GeometryOverflow)?;
    if end_lba > device_sector_count {
        return Err(PreallocatedLogError::OutsideDevice);
    }
    Ok(())
}

/// Returns the record in a slot holding exactly one record and zero padding.
pub fn decode_slot(sector: &Sector) -> Option<Record<'_>> {
    let record_len = HEADER_LEN + usize::from(sector[5]) + CHECKSUM_LEN;
    let (record, padding) = sector.split_at_checked(record_len)?;
    if padding.iter().any(|byte| *byte != 0) {
        return None;
    }
    Record::decode(record).ok()
}
