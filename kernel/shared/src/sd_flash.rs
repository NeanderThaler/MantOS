//! Guarded streaming writes to a raw SD card.
//!
//! The engine knows only a [`BlockDevice`] and an [`ImageSource`]. It hashes the
//! complete source before writing, then streams it through a caller-provided
//! fixed buffer for writing and verification. The target is always sector zero
//! and the image length, never an arbitrary sector command. A source on the
//! target card is refused using its actual filesystem runs.

use crate::block::{BlockDevice, BlockError, SECTOR_SIZE};
use crate::log_file::Runs;
use crate::sd_flash_abi::SdFlashReport;
use crate::sha256::Sha256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CardIdentity {
    pub serial: u32,
    pub sectors: u64,
}

/// A read-only source which can be streamed at byte offsets.
pub trait ImageSource {
    fn len(&self) -> u64;
    fn read(&mut self, offset: u64, output: &mut [u8]) -> Result<usize, FlashError>;
}

/// Authorization for one flash. `Some(runs)` means the source is on the target
/// card; those runs are checked before any source read or card write.
pub struct Authorization<'a> {
    actual: CardIdentity,
    supplied: CardIdentity,
    source: Option<&'a Runs>,
    active: bool,
}

impl<'a> Authorization<'a> {
    pub fn new(actual: CardIdentity, supplied: CardIdentity, source: Option<&'a Runs>) -> Self {
        Self {
            actual,
            supplied,
            source,
            active: true,
        }
    }

    pub fn denied(actual: CardIdentity, source: Option<&'a Runs>) -> Self {
        Self {
            actual,
            supplied: actual,
            source,
            active: false,
        }
    }

    fn check(&self) -> Result<(), FlashError> {
        if !self.active {
            return Err(FlashError::NotAuthorized);
        }
        if self.supplied != self.actual {
            return Err(FlashError::WrongConfirmation);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlashError {
    InvalidArgument,
    WrongConfirmation,
    SourceRead,
    InvalidLength,
    ImageTooLarge,
    SourceOverlap,
    CardUnavailable,
    Busy,
    WriteFailed,
    ReadFailed,
    FlushFailed,
    VerifyFailed,
    DigestMismatch,
    NotAuthorized,
    Unavailable,
}

impl FlashError {
    pub const fn code(self) -> i64 {
        match self {
            Self::InvalidArgument => -1,
            Self::WrongConfirmation => -2,
            Self::SourceRead => -3,
            Self::InvalidLength => -4,
            Self::ImageTooLarge => -5,
            Self::SourceOverlap => -6,
            Self::CardUnavailable => -7,
            Self::Busy => -8,
            Self::WriteFailed => -9,
            Self::ReadFailed => -10,
            Self::FlushFailed => -11,
            Self::VerifyFailed => -12,
            Self::DigestMismatch => -13,
            Self::NotAuthorized => -14,
            Self::Unavailable => -15,
        }
    }
}

/// Computes the report of an in-memory image, useful for tests and diagnostics.
pub fn report(image: &[u8]) -> SdFlashReport {
    let length = image.len() as u64;
    let mut hash = Sha256::new();
    hash.update(image);
    SdFlashReport {
        length,
        sectors: length / SECTOR_SIZE as u64,
        digest: hash.finish(),
    }
}

fn read_chunk<S: ImageSource>(
    source: &mut S,
    offset: u64,
    buffer: &mut [u8],
) -> Result<(), FlashError> {
    let read = source.read(offset, buffer)?;
    if read != buffer.len() {
        return Err(FlashError::SourceRead);
    }
    Ok(())
}

fn check_source(
    source: Option<&Runs>,
    card_sectors: u64,
    target_sectors: u64,
) -> Result<(), FlashError> {
    if let Some(source) = source {
        for &(first, sectors) in source.ranges() {
            let end = first
                .checked_add(sectors)
                .ok_or(FlashError::InvalidArgument)?;
            if sectors == 0 || end > card_sectors {
                return Err(FlashError::InvalidArgument);
            }
            if first < target_sectors && end > 0 {
                return Err(FlashError::SourceOverlap);
            }
        }
        // A card-backed source is forbidden even when its runs do not overlap.
        return Err(FlashError::SourceOverlap);
    }
    Ok(())
}

/// Hashes, writes, flushes, and verifies one complete streaming image.
/// `on_report` runs after the pre-write SHA-256 is available. `progress`
/// receives completed sectors in the hash, write, and verification phases.
/// `write_attempted` is reset at entry and set before the first write call,
/// including a failing one.
pub fn flash<D: BlockDevice, S: ImageSource>(
    device: &mut D,
    source: &mut S,
    authorization: &Authorization<'_>,
    buffer: &mut [u8],
    report: &mut SdFlashReport,
    on_report: &mut dyn FnMut(&SdFlashReport),
    progress: &mut dyn FnMut(u64),
    write_attempted: &mut bool,
) -> Result<(), FlashError> {
    *write_attempted = false;
    authorization.check()?;
    if authorization.actual.sectors == 0 || device.sector_count() != authorization.actual.sectors {
        return Err(FlashError::CardUnavailable);
    }
    let length = source.len();
    if length == 0 || length % SECTOR_SIZE as u64 != 0 {
        return Err(FlashError::InvalidLength);
    }
    let sectors = length / SECTOR_SIZE as u64;
    if sectors > authorization.actual.sectors {
        return Err(FlashError::ImageTooLarge);
    }
    check_source(authorization.source, authorization.actual.sectors, sectors)?;
    if buffer.len() < SECTOR_SIZE || buffer.len() % SECTOR_SIZE != 0 {
        return Err(FlashError::InvalidArgument);
    }

    let mut hash = Sha256::new();
    let mut offset = 0u64;
    while offset < length {
        let count = (buffer.len() as u64).min(length - offset) as usize;
        read_chunk(source, offset, &mut buffer[..count])?;
        hash.update(&buffer[..count]);
        offset += count as u64;
        progress(offset / SECTOR_SIZE as u64);
    }
    *report = SdFlashReport {
        length,
        sectors,
        digest: hash.finish(),
    };
    on_report(report);

    let mut written_hash = Sha256::new();
    offset = 0;
    while offset < length {
        let count = (buffer.len() as u64).min(length - offset) as usize;
        read_chunk(source, offset, &mut buffer[..count])?;
        written_hash.update(&buffer[..count]);
        let first = offset / SECTOR_SIZE as u64;
        for (index, chunk) in buffer[..count].chunks_exact(SECTOR_SIZE).enumerate() {
            *write_attempted = true;
            device
                .write_sector(first + index as u64, chunk)
                .map_err(|error| match error {
                    BlockError::WriteUnsupported => FlashError::NotAuthorized,
                    _ => FlashError::WriteFailed,
                })?;
            progress(first + index as u64 + 1);
        }
        offset += count as u64;
    }
    device.flush().map_err(|_| FlashError::FlushFailed)?;
    if written_hash.finish() != report.digest {
        return Err(FlashError::DigestMismatch);
    }

    offset = 0;
    while offset < length {
        let count = (buffer.len() as u64).min(length - offset) as usize;
        read_chunk(source, offset, &mut buffer[..count])?;
        let first = offset / SECTOR_SIZE as u64;
        for (index, expected) in buffer[..count].chunks_exact(SECTOR_SIZE).enumerate() {
            let mut sector = [0; SECTOR_SIZE];
            device
                .read_sector(first + index as u64, &mut sector)
                .map_err(|_| FlashError::ReadFailed)?;
            if sector[..] != expected[..] {
                return Err(FlashError::VerifyFailed);
            }
            progress(first + index as u64 + 1);
        }
        offset += count as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::block::Sector;
    use crate::log_file::{LogOnly, Runs};

    struct Ram {
        sectors: Vec<Sector>,
        writes: Vec<u64>,
        reads: Vec<u64>,
        flushes: usize,
        fail_write: Option<u64>,
        fail_read: Option<u64>,
        fail_flush: bool,
        corrupt_read: Option<u64>,
    }

    impl Ram {
        fn new(count: usize) -> Self {
            Self {
                sectors: std::vec![[0xee; SECTOR_SIZE]; count],
                writes: Vec::new(),
                reads: Vec::new(),
                flushes: 0,
                fail_write: None,
                fail_read: None,
                fail_flush: false,
                corrupt_read: None,
            }
        }
    }

    impl BlockDevice for Ram {
        fn sector_count(&self) -> u64 {
            self.sectors.len() as u64
        }

        fn flush(&mut self) -> Result<(), BlockError> {
            self.flushes += 1;
            if self.fail_flush {
                Err(BlockError::WriteFailed)
            } else {
                Ok(())
            }
        }

        fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            if self.fail_read == Some(lba) {
                return Err(BlockError::ReadFailed);
            }
            *buffer = self.sectors[lba as usize];
            self.reads.push(lba);
            if self.corrupt_read == Some(lba) {
                buffer[0] ^= 1;
            }
            Ok(())
        }

        fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
            if self.fail_write == Some(lba) {
                return Err(BlockError::WriteFailed);
            }
            self.writes.push(lba);
            self.sectors[lba as usize] = *buffer;
            Ok(())
        }
    }

    struct RamSource {
        bytes: Vec<u8>,
        reads: usize,
        fail_read: Option<u64>,
    }

    impl RamSource {
        fn new(bytes: &[u8]) -> Self {
            Self {
                bytes: bytes.to_vec(),
                reads: 0,
                fail_read: None,
            }
        }
    }

    impl ImageSource for RamSource {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }

        fn read(&mut self, offset: u64, output: &mut [u8]) -> Result<usize, FlashError> {
            self.reads += 1;
            if self.fail_read == Some(offset) {
                return Err(FlashError::SourceRead);
            }
            let start = offset as usize;
            if start >= self.bytes.len() {
                return Ok(0);
            }
            let count = output.len().min(self.bytes.len() - start);
            output[..count].copy_from_slice(&self.bytes[start..start + count]);
            Ok(count)
        }
    }

    fn identity(sectors: u64) -> CardIdentity {
        CardIdentity {
            serial: 0x1234_5678,
            sectors,
        }
    }

    fn image(sectors: usize) -> Vec<u8> {
        (0..sectors * SECTOR_SIZE)
            .map(|index| (index % 251) as u8)
            .collect()
    }

    fn authorized(sectors: u64) -> Authorization<'static> {
        Authorization::new(identity(sectors), identity(sectors), None)
    }

    fn run_with_write_state<D: BlockDevice>(
        device: &mut D,
        bytes: &[u8],
        authorization: &Authorization<'_>,
        write_attempted: &mut bool,
    ) -> Result<(), FlashError> {
        let mut source = RamSource::new(bytes);
        let mut buffer = [0; SECTOR_SIZE];
        let mut report = SdFlashReport::empty();
        flash(
            device,
            &mut source,
            authorization,
            &mut buffer,
            &mut report,
            &mut |_| {},
            &mut |_| {},
            write_attempted,
        )
    }

    fn run<D: BlockDevice>(
        device: &mut D,
        bytes: &[u8],
        authorization: &Authorization<'_>,
    ) -> Result<(), FlashError> {
        let mut write_attempted = false;
        run_with_write_state(device, bytes, authorization, &mut write_attempted)
    }

    #[test]
    fn streams_bounded_writes_and_verifies_after_flush() {
        let mut card = LogOnly::new(Ram::new(6));
        let bytes = image(2);
        let mut source = RamSource::new(&bytes);
        let mut buffer = [0; SECTOR_SIZE];
        let mut report = SdFlashReport::empty();
        let mut reported = SdFlashReport::empty();
        let mut progress = Vec::new();
        let mut write_attempted = false;
        {
            let mut guard = card.flash_guard();
            assert_eq!(
                flash(
                    &mut guard,
                    &mut source,
                    &authorized(6),
                    &mut buffer,
                    &mut report,
                    &mut |value| reported = *value,
                    &mut |completed| progress.push(completed),
                    &mut write_attempted,
                ),
                Ok(())
            );
        }
        assert_eq!(report, super::report(&bytes));
        assert_eq!(reported, report);
        let ram = card.device();
        assert_eq!(ram.writes, std::vec![0, 1]);
        assert_eq!(ram.reads, std::vec![0, 1]);
        assert_eq!(ram.flushes, 1);
        assert_eq!(progress, std::vec![1, 2, 1, 2, 1, 2]);
        assert_eq!(source.reads, 6);
        assert!(write_attempted);
        assert_eq!(ram.sectors[0][..], bytes[..SECTOR_SIZE]);
        assert_eq!(ram.sectors[1][..], bytes[SECTOR_SIZE..]);
        assert!(ram.sectors[2..]
            .iter()
            .all(|sector| *sector == [0xee; SECTOR_SIZE]));
        assert!(card.write_sector(2, &[0; SECTOR_SIZE]).is_err());
    }

    #[test]
    fn wrong_or_missing_authorization_writes_nothing() {
        let bytes = image(1);
        let mut ram = Ram::new(3);
        let wrong = Authorization::new(
            identity(3),
            CardIdentity {
                serial: 0,
                sectors: 3,
            },
            None,
        );
        let mut write_attempted = false;
        assert_eq!(
            run_with_write_state(&mut ram, &bytes, &wrong, &mut write_attempted),
            Err(FlashError::WrongConfirmation)
        );
        assert!(!write_attempted);
        assert!(ram.writes.is_empty());
        let mut wrong_capacity = identity(3);
        wrong_capacity.sectors = 4;
        assert_eq!(
            run(
                &mut ram,
                &bytes,
                &Authorization::new(identity(3), wrong_capacity, None),
            ),
            Err(FlashError::WrongConfirmation)
        );
        assert!(ram.writes.is_empty());
        assert_eq!(
            run(&mut ram, &bytes, &Authorization::denied(identity(3), None)),
            Err(FlashError::NotAuthorized)
        );
        assert!(ram.writes.is_empty());

        let mut restricted = LogOnly::new(Ram::new(3));
        assert_eq!(
            run(&mut restricted, &bytes, &authorized(3)),
            Err(FlashError::NotAuthorized)
        );
        assert!(restricted.device().writes.is_empty());
    }

    #[test]
    fn rejects_oversize_images_and_invalid_lengths() {
        let mut ram = Ram::new(2);
        let bytes = image(3);
        assert_eq!(
            run(&mut ram, &bytes, &authorized(2)),
            Err(FlashError::ImageTooLarge)
        );
        for bytes in [Vec::new(), std::vec![0; SECTOR_SIZE - 1]] {
            let mut write_attempted = false;
            assert_eq!(
                run_with_write_state(&mut ram, &bytes, &authorized(2), &mut write_attempted),
                Err(FlashError::InvalidLength)
            );
            assert!(!write_attempted);
        }
        assert!(ram.writes.is_empty());
    }

    #[test]
    fn rejects_source_target_overlap_before_reading() {
        let bytes = image(2);
        let mut runs = Runs::EMPTY;
        assert!(runs.add(1, 2));
        let authorization = Authorization::new(identity(6), identity(6), Some(&runs));
        let mut ram = Ram::new(6);
        let mut source = RamSource::new(&bytes);
        let mut buffer = [0; SECTOR_SIZE];
        let mut report = SdFlashReport::empty();
        assert_eq!(
            flash(
                &mut ram,
                &mut source,
                &authorization,
                &mut buffer,
                &mut report,
                &mut |_| {},
                &mut |_| {},
                &mut false,
            ),
            Err(FlashError::SourceOverlap)
        );
        assert!(ram.writes.is_empty());
        assert_eq!(source.reads, 0);

        let mut separate = Runs::EMPTY;
        assert!(separate.add(4, 1));
        let authorization = Authorization::new(identity(6), identity(6), Some(&separate));
        assert_eq!(
            flash(
                &mut ram,
                &mut source,
                &authorization,
                &mut buffer,
                &mut report,
                &mut |_| {},
                &mut |_| {},
                &mut false,
            ),
            Err(FlashError::SourceOverlap)
        );
        assert_eq!(source.reads, 0);
    }

    #[test]
    fn distinguishes_source_write_read_flush_and_verify_failures() {
        let bytes = image(2);

        let mut ram = Ram::new(3);
        ram.fail_write = Some(1);
        let mut write_attempted = false;
        assert_eq!(
            run_with_write_state(&mut ram, &bytes, &authorized(3), &mut write_attempted),
            Err(FlashError::WriteFailed)
        );
        assert!(write_attempted);
        assert_eq!(ram.writes, std::vec![0]);
        assert_eq!(ram.flushes, 0);

        let mut ram = Ram::new(3);
        ram.fail_read = Some(0);
        assert_eq!(
            run(&mut ram, &bytes, &authorized(3)),
            Err(FlashError::ReadFailed)
        );
        assert_eq!(ram.flushes, 1);

        let mut ram = Ram::new(3);
        ram.fail_flush = true;
        assert_eq!(
            run(&mut ram, &bytes, &authorized(3)),
            Err(FlashError::FlushFailed)
        );
        assert!(ram.reads.is_empty());

        let mut ram = Ram::new(3);
        ram.corrupt_read = Some(1);
        assert_eq!(
            run(&mut ram, &bytes, &authorized(3)),
            Err(FlashError::VerifyFailed)
        );

        let mut ram = Ram::new(3);
        let mut source = RamSource::new(&bytes);
        source.fail_read = Some(0);
        let mut buffer = [0; SECTOR_SIZE];
        let mut report = SdFlashReport::empty();
        assert_eq!(
            flash(
                &mut ram,
                &mut source,
                &authorized(3),
                &mut buffer,
                &mut report,
                &mut |_| {},
                &mut |_| {},
                &mut false,
            ),
            Err(FlashError::SourceRead)
        );
        assert!(ram.writes.is_empty());
    }
}
