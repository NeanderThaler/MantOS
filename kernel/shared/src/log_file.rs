//! Raw-sector write protection for a log file which was made on a card
//! beforehand.
//!
//! [`LogOnly`] wraps the card and refuses raw writes until a log file is found,
//! and then lets through only writes to the sectors of that file. Normal
//! filesystem updates use the separate filesystem write hook in [`BlockDevice::write_sector_for_filesystem`],
//! so they can change the FAT and directories without opening raw sector access.
//!
//! The file holds one run: [`MAGIC`], then the text, then zeros. [`LogFile`]
//! clears the text of the run before and accepts only a file which starts with
//! zeros or [`MAGIC`].

use crate::block::{validate_sectors, BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::volume::{Volume, VolumeError};

/// The first bytes of a log file that MantOS has written.
pub const MAGIC: &[u8] = b"MANTOS LOG\n";
/// Separate parts of the card that a log file may be made of.
pub const MAX_RUNS: usize = 64;
/// The smallest log file, in sectors.
const MIN_SECTORS: u64 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogError {
    Volume(VolumeError),
    Device(BlockError),
    TooSmall,
    TooFragmented,
    /// The file has other content.
    NotALog,
    /// A log file is in use already.
    Busy,
}

/// The sectors of a file, as ranges of the card.
#[derive(Clone, Copy)]
pub struct Runs {
    list: [(u64, u64); MAX_RUNS],
    count: usize,
}

impl Runs {
    pub const EMPTY: Self = Self {
        list: [(0, 0); MAX_RUNS],
        count: 0,
    };

    /// Appends a range. Returns `false` if there are too many or it overlaps.
    pub fn add(&mut self, first: u64, sectors: u64) -> bool {
        let overlaps = self.list[..self.count]
            .iter()
            .any(|&(start, length)| first < start + length && start < first + sectors);
        if overlaps || sectors == 0 {
            return false;
        }
        match self.list[..self.count].last_mut() {
            Some(last) if last.0 + last.1 == first => last.1 += sectors,
            _ if self.count < MAX_RUNS => {
                self.list[self.count] = (first, sectors);
                self.count += 1;
            }
            _ => return false,
        }
        true
    }

    /// Keeps the first `sectors` sectors.
    fn truncate(&mut self, mut sectors: u64) {
        for index in 0..self.count {
            let length = &mut self.list[index].1;
            *length = (*length).min(sectors);
            sectors -= *length;
            if sectors == 0 {
                self.count = index + 1;
            }
        }
    }

    pub fn ranges(&self) -> &[(u64, u64)] {
        &self.list[..self.count]
    }

    pub fn sectors(&self) -> u64 {
        self.ranges().iter().map(|run| run.1).sum()
    }

    pub fn contains(&self, lba: u64) -> bool {
        self.ranges()
            .iter()
            .any(|&(start, length)| lba >= start && lba - start < length)
    }

    /// The sector of the card which holds sector `index` of the file.
    pub fn sector(&self, mut index: u64) -> Option<u64> {
        for &(start, length) in self.ranges() {
            if index < length {
                return Some(start + index);
            }
            index -= length;
        }
        None
    }
}

/// Raw card access which is restricted to the log and other prepared files.
pub struct LogOnly<B> {
    device: B,
    allowed: Runs,
    /// Sectors of further prepared files, see [`LogOnly::allow_also`].
    also: Runs,
}

impl<B: BlockDevice> LogOnly<B> {
    pub fn new(device: B) -> Self {
        Self {
            device,
            allowed: Runs::EMPTY,
            also: Runs::EMPTY,
        }
    }

    /// Allows writes to the sectors of another prepared file, such as one which
    /// [`runs_of`] found. Returns `false` if there are too many ranges or one is
    /// allowed already.
    pub fn allow_also(&mut self, runs: &Runs) -> bool {
        runs.ranges()
            .iter()
            .all(|&(first, sectors)| self.also.add(first, sectors))
    }

    /// For messages; it cannot write.
    pub fn device(&self) -> &B {
        &self.device
    }

    /// Clears the raw-write permissions before the mounted files are inspected
    /// again after a filesystem update.
    pub fn reset_writes(&mut self) {
        self.allowed = Runs::EMPTY;
        self.also = Runs::EMPTY;
    }

    /// Opens the one explicit raw-flash operation. The guard is borrowed for
    /// that operation only; ordinary `LogOnly` writes remain restricted.
    #[doc(hidden)]
    pub fn flash_guard(&mut self) -> FlashGuard<'_, B> {
        FlashGuard { device: self }
    }
}

/// Raw writes for the single guarded flash engine, not for filesystem updates.
pub struct FlashGuard<'a, B> {
    device: &'a mut LogOnly<B>,
}

impl<B: BlockDevice> BlockDevice for FlashGuard<'_, B> {
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.device.flush()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.device.read_sector(lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        if count == 0 {
            return Err(BlockError::InvalidBufferLength);
        }
        self.device.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.device.device.write_sector(lba, buffer)
    }

    fn write_sector_for_filesystem(&mut self, _lba: u64, _buffer: &[u8]) -> Result<(), BlockError> {
        Err(BlockError::WriteUnsupported)
    }
}

impl<B: BlockDevice> BlockDevice for LogOnly<B> {
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.device.flush()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.device.read_sector(lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        if count == 0 {
            return Err(BlockError::InvalidBufferLength);
        }
        self.device.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        if !self.allowed.contains(lba) && !self.also.contains(lba) {
            return Err(BlockError::WriteUnsupported);
        }
        self.device.write_sector(lba, buffer)
    }

    fn write_sector_for_filesystem(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        self.device.write_sector(lba, buffer)
    }
}

/// The sectors of a file, the whole sectors of its written size, and how many
/// they are.
pub fn runs_of<B: BlockDevice>(volume: &mut Volume<B>, path: &str) -> Result<Runs, LogError> {
    let mut runs = Runs::EMPTY;
    let mut fits = true;
    let size = volume
        .file_runs(path, &mut |first, sectors| fits &= runs.add(first, sectors))
        .map_err(LogError::Volume)?;
    if !fits {
        return Err(LogError::TooFragmented);
    }
    let sectors = size / SECTOR_SIZE as u64;
    if sectors == 0 || sectors > runs.sectors() {
        return Err(LogError::TooSmall);
    }
    runs.truncate(sectors);
    Ok(runs)
}

/// The sectors of a prepared log file: the whole sectors of its written size.
pub fn find<B: BlockDevice>(volume: &mut Volume<B>, path: &str) -> Result<Runs, LogError> {
    let runs = runs_of(volume, path)?;
    if runs.sectors() < MIN_SECTORS {
        return Err(LogError::TooSmall);
    }
    Ok(runs)
}

/// The progress of writing the log.
pub struct LogFile {
    /// Bytes of [`MAGIC`] and text which are on the card.
    written: usize,
    /// The next sector which may still hold text of the run before.
    clear: Option<u64>,
}

impl LogFile {
    /// Allows writes to the file's sectors, if it is a log file.
    pub fn open<B: BlockDevice>(card: &mut LogOnly<B>, runs: Runs) -> Result<Self, LogError> {
        if card.allowed.count != 0 {
            return Err(LogError::Busy);
        }
        let first = runs.sector(0).ok_or(LogError::TooSmall)?;
        let mut sector = [0; SECTOR_SIZE];
        card.read_sector(first, &mut sector)
            .map_err(LogError::Device)?;
        if !sector.starts_with(MAGIC) && sector != [0; SECTOR_SIZE] {
            return Err(LogError::NotALog);
        }
        card.allowed = runs;
        Ok(Self {
            written: 0,
            clear: Some(1),
        })
    }

    /// Writes at most one sector: first clears the old log, then puts `text` there,
    /// which only grows between calls. Returns whether more is to be done. What
    /// does not fit into the file is left out.
    pub fn step<B: BlockDevice>(
        &mut self,
        card: &mut LogOnly<B>,
        text: &[u8],
    ) -> Result<bool, LogError> {
        let sectors = card.allowed.sectors();
        let lba = |index| card.allowed.sector(index).ok_or(LogError::TooSmall);
        let mut sector = [0; SECTOR_SIZE];
        if let Some(index) = self.clear {
            if index < sectors {
                let lba = lba(index)?;
                card.read_sector(lba, &mut sector)
                    .map_err(LogError::Device)?;
                if sector != [0; SECTOR_SIZE] {
                    card.write_sector(lba, &[0; SECTOR_SIZE])
                        .map_err(LogError::Device)?;
                    self.clear = Some(index + 1);
                    return Ok(true);
                }
            }
            self.clear = None;
        }
        let length = (MAGIC.len() + text.len()).min(sectors as usize * SECTOR_SIZE);
        if self.written >= length {
            return Ok(false);
        }
        let index = self.written / SECTOR_SIZE;
        let start = index * SECTOR_SIZE;
        sector = [0; SECTOR_SIZE];
        let bytes = MAGIC.iter().chain(text).skip(start).take(length - start);
        for (to, &from) in sector.iter_mut().zip(bytes) {
            // Zeros mark the end.
            *to = if from == 0 { b' ' } else { from };
        }
        let lba = card
            .allowed
            .sector(index as u64)
            .ok_or(LogError::TooSmall)?;
        card.write_sector(lba, &sector).map_err(LogError::Device)?;
        self.written = length.min(start + SECTOR_SIZE);
        Ok(self.written < length)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    struct Mock {
        sectors: Vec<Sector>,
        calls: Vec<(u64, usize)>,
        single_reads: usize,
    }

    impl Mock {
        fn new(count: usize) -> Self {
            let mut sectors = std::vec![[0; SECTOR_SIZE]; count];
            for (lba, sector) in sectors.iter_mut().enumerate() {
                for byte in sector.iter_mut() {
                    *byte = lba as u8;
                }
            }
            Self {
                sectors,
                calls: Vec::new(),
                single_reads: 0,
            }
        }
    }

    impl BlockDevice for Mock {
        fn sector_count(&self) -> u64 {
            self.sectors.len() as u64
        }

        fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            self.single_reads += 1;
            *buffer = self.sectors[lba as usize];
            Ok(())
        }

        fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
            self.calls.push((lba, buffer.len()));
            let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
            for index in 0..count {
                let offset = index * SECTOR_SIZE;
                buffer[offset..offset + SECTOR_SIZE]
                    .copy_from_slice(&self.sectors[lba as usize + index]);
            }
            Ok(())
        }
    }

    fn expected_bytes(mock: &Mock, first: usize, count: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(count * SECTOR_SIZE);
        for sector in &mock.sectors[first..first + count] {
            bytes.extend_from_slice(sector);
        }
        bytes
    }

    #[test]
    fn log_only_forwards_only_valid_runs() {
        let mock = Mock::new(8);
        let expected = expected_bytes(&mock, 2, 2);
        let mut card = LogOnly::new(mock);
        let mut buffer = [0; 2 * SECTOR_SIZE];

        assert_eq!(card.read_sectors(2, &mut buffer), Ok(()));
        assert_eq!(&buffer[..], &expected[..]);
        assert_eq!(card.device.calls.len(), 1);
        assert_eq!(card.device.calls[0], (2, 2 * SECTOR_SIZE));

        let mut invalid = [0; 2 * SECTOR_SIZE];
        assert_eq!(
            card.read_sectors(7, &mut invalid),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(
            card.read_sectors(2, &mut [0; 1]),
            Err(BlockError::InvalidBufferLength)
        );
        assert_eq!(
            card.read_sectors(2, &mut []),
            Err(BlockError::InvalidBufferLength)
        );
        assert_eq!(card.device.calls.len(), 1);
        assert_eq!(card.device.single_reads, 0);
    }

    #[test]
    fn flash_guard_forwards_only_valid_runs() {
        let mock = Mock::new(8);
        let expected = expected_bytes(&mock, 1, 2);
        let mut card = LogOnly::new(mock);
        let mut buffer = [0; 2 * SECTOR_SIZE];

        {
            let mut guard = card.flash_guard();
            assert_eq!(guard.read_sectors(1, &mut buffer), Ok(()));
        }
        assert_eq!(&buffer[..], &expected[..]);
        assert_eq!(card.device.calls.len(), 1);
        assert_eq!(card.device.calls[0], (1, 2 * SECTOR_SIZE));

        {
            let mut guard = card.flash_guard();
            assert_eq!(
                guard.read_sectors(7, &mut buffer),
                Err(BlockError::OutOfBounds)
            );
            assert_eq!(
                guard.read_sectors(1, &mut [0; 1]),
                Err(BlockError::InvalidBufferLength)
            );
            assert_eq!(
                guard.read_sectors(1, &mut []),
                Err(BlockError::InvalidBufferLength)
            );
        }
        assert_eq!(card.device.calls.len(), 1);
        assert_eq!(card.device.single_reads, 0);
    }
}
