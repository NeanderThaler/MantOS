//! The file system of a memory card behind an MBR or GPT partition table or on
//! the whole card. FAT32 supports writes; FAT16 and exFAT remain read-only.

use core::fmt;

use crate::block::{validate_sectors, BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::exfat::{ExFat, ExFatError};
use crate::fat16::{Fat16, Fat16Error};
use crate::fat32::{Fat32, Fat32Error};
use crate::files::{FileError, FileSystem};
use crate::partition::Partition;

/// Entries of a GPT which are looked at.
const GPT_ENTRIES: u32 = 256;
/// Partition types of Android's encrypted "internal storage" card, as on disk.
const ANDROID_EXPAND: [u8; 16] = [
    0xa4, 0x1e, 0x3d, 0x19, 0xca, 0xb3, 0xe4, 0x11, 0xb0, 0x75, 0x10, 0x60, 0x4b, 0x88, 0x9d, 0xcf,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Table {
    None,
    Mbr,
    Gpt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Fat32,
    Fat16,
    ExFat,
    Fat12,
    Ntfs,
    Ext,
    F2fs,
    Luks,
    AndroidEncrypted,
    Extended,
    Unknown,
}

impl Kind {
    pub fn is_supported(self) -> bool {
        matches!(self, Kind::Fat32 | Kind::Fat16 | Kind::ExFat)
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Kind::Fat32 => "FAT32",
            Kind::Fat16 => "FAT16",
            Kind::ExFat => "exFAT",
            Kind::Fat12 => "FAT12, not supported",
            Kind::Ntfs => "NTFS, not supported",
            Kind::Ext => "ext2/3/4, not supported",
            Kind::F2fs => "F2FS, not supported",
            Kind::Luks => "LUKS encrypted, not supported",
            Kind::AndroidEncrypted => "Android's encrypted storage, not supported",
            Kind::Extended => "extended partition, not supported",
            Kind::Unknown => "no known file system (perhaps encrypted)",
        })
    }
}

/// A partition, or the whole card without a table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VolumeInfo {
    pub table: Table,
    /// From 1, or 0 without a table.
    pub number: u32,
    pub start: u64,
    pub sectors: u64,
    /// The type byte of an MBR partition.
    pub type_code: u8,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VolumeError {
    Device(BlockError),
    BadGpt(&'static str),
    Unsupported(Kind),
    Fat32(Fat32Error),
    Fat16(Fat16Error),
    ExFat(ExFatError),
    /// A file claims sectors beyond its volume.
    OutsideVolume,
}

impl From<BlockError> for VolumeError {
    fn from(error: BlockError) -> Self {
        Self::Device(error)
    }
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(core::array::from_fn(|i| bytes[offset + i]))
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|i| bytes[offset + i]))
}

/// What a boot sector says it starts.
fn boot_sector_kind(sector: &Sector) -> Option<Kind> {
    if &sector[3..11] == b"EXFAT   " {
        return Some(Kind::ExFat);
    }
    if &sector[3..11] == b"NTFS    " {
        return Some(Kind::Ntfs);
    }
    if sector[..6] == *b"LUKS\xba\xbe" {
        return Some(Kind::Luks);
    }
    let bytes_per_sector = u16_at(sector, 11);
    let per_cluster = sector[13];
    let fat = sector[510..] == [0x55, 0xaa]
        && matches!(sector[0], 0xeb | 0xe9)
        && matches!(bytes_per_sector, 512 | 1024 | 2048 | 4096)
        && per_cluster.is_power_of_two()
        && u16_at(sector, 14) != 0
        && (1..=2).contains(&sector[16])
        && (&sector[54..57] == b"FAT" || &sector[82..85] == b"FAT");
    if !fat {
        return None;
    }
    // FAT32 has no fixed root directory; the others differ by their size.
    if u16_at(sector, 17) == 0 && u16_at(sector, 22) == 0 {
        return Some(Kind::Fat32);
    }
    let total = match u16_at(sector, 19) {
        0 => u32_at(sector, 32),
        total => u32::from(total),
    };
    let overhead = u32::from(u16_at(sector, 14))
        + u32::from(sector[16]) * u32::from(u16_at(sector, 22))
        + (u32::from(u16_at(sector, 17)) * 32).div_ceil(u32::from(bytes_per_sector));
    let clusters = total.saturating_sub(overhead) / u32::from(per_cluster);
    Some(match clusters {
        0..4085 => Kind::Fat12,
        4085..65525 => Kind::Fat16,
        _ => Kind::Unknown,
    })
}

fn identify<B: BlockDevice>(device: &mut B, start: u64, sectors: u64) -> Result<Kind, BlockError> {
    let mut sector = [0; SECTOR_SIZE];
    device.read_sector(start, &mut sector)?;
    if let Some(kind) = boot_sector_kind(&sector) {
        return Ok(kind);
    }
    // Linux file systems have their superblock 1024 bytes in.
    if sectors > 2 {
        device.read_sector(start + 2, &mut sector)?;
        if u16_at(&sector, 56) == 0xef53 {
            return Ok(Kind::Ext);
        }
        if u32_at(&sector, 0) == 0xf2f5_2010 {
            return Ok(Kind::F2fs);
        }
    }
    Ok(Kind::Unknown)
}

/// Calls `found` with every volume of the card.
pub fn scan<B: BlockDevice>(
    device: &mut B,
    found: &mut dyn FnMut(&VolumeInfo),
) -> Result<(), VolumeError> {
    let count = device.sector_count();
    let mut first = [0; SECTOR_SIZE];
    device.read_sector(0, &mut first)?;
    let whole = boot_sector_kind(&first);
    let entries = (0..4).map(|index| &first[446 + 16 * index..462 + 16 * index]);
    let is_table = first[510..] == [0x55, 0xaa]
        && entries.clone().all(|entry| entry[0] & 0x7f == 0)
        && entries.clone().any(|entry| entry[4] != 0);
    if whole.is_some() || !is_table {
        found(&VolumeInfo {
            table: Table::None,
            number: 0,
            start: 0,
            sectors: count,
            type_code: 0,
            kind: match whole {
                Some(kind) => kind,
                None => identify(device, 0, count)?,
            },
        });
        return Ok(());
    }
    if entries.clone().any(|entry| entry[4] == 0xee) {
        return scan_gpt(device, found);
    }
    for (number, entry) in (1..).zip(entries) {
        let (type_code, start) = (entry[4], u64::from(u32_at(entry, 8)));
        let sectors = u64::from(u32_at(entry, 12));
        if type_code == 0 || start == 0 || sectors == 0 || start + sectors > count {
            continue;
        }
        let kind = match type_code {
            0x05 | 0x0f | 0x85 => Kind::Extended,
            _ => identify(device, start, sectors)?,
        };
        found(&VolumeInfo {
            table: Table::Mbr,
            number,
            start,
            sectors,
            type_code,
            kind,
        });
    }
    Ok(())
}

pub(crate) fn crc32(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ 0xedb8_8320 & 0u32.wrapping_sub(crc & 1);
        }
    }
    crc
}

pub(crate) fn read_gpt_header<B: BlockDevice>(
    device: &mut B,
    lba: u64,
) -> Result<Sector, VolumeError> {
    let mut header = [0; SECTOR_SIZE];
    device.read_sector(lba, &mut header)?;
    let length = u32_at(&header, 12) as usize;
    if &header[..8] != b"EFI PART" || !(92..=SECTOR_SIZE).contains(&length) {
        return Err(VolumeError::BadGpt("header"));
    }
    let expected = u32_at(&header, 16);
    let mut checked = header;
    checked[16..20].fill(0);
    if !crc32(u32::MAX, &checked[..length]) != expected {
        return Err(VolumeError::BadGpt("header checksum"));
    }
    Ok(header)
}

/// Visits primary GPT entries only, without reading their volume contents.
pub fn gpt_entries<B: BlockDevice>(
    device: &mut B,
    found: &mut dyn FnMut(&mut B, u32, &[u8]) -> Result<(), VolumeError>,
) -> Result<(), VolumeError> {
    let header = read_gpt_header(device, 1)?;
    let table = u64_at(&header, 72);
    let entries = u32_at(&header, 80);
    let size = u32_at(&header, 84) as usize;
    if size != 128 || entries > GPT_ENTRIES {
        return Err(VolumeError::BadGpt("entry size"));
    }
    if table < 2 || table.checked_add(u64::from(entries).div_ceil(4))
        .is_none_or(|end| end > device.sector_count())
    {
        return Err(VolumeError::BadGpt("entry bounds"));
    }
    // Checked first, so that nothing is taken from a damaged table.
    let mut crc = u32::MAX;
    let mut sector = [0; SECTOR_SIZE];
    for index in 0..entries as usize {
        if index % 4 == 0 {
            device.read_sector(table + index as u64 / 4, &mut sector)?;
        }
        crc = crc32(crc, &sector[index % 4 * size..][..size]);
    }
    if !crc != u32_at(&header, 88) {
        return Err(VolumeError::BadGpt("entry checksum"));
    }
    for index in 0..entries as usize {
        if index % 4 == 0 {
            device.read_sector(table + index as u64 / 4, &mut sector)?;
        }
        found(device, index as u32 + 1, &sector[index % 4 * size..][..size])?;
    }
    Ok(())
}

fn scan_gpt<B: BlockDevice>(
    device: &mut B,
    found: &mut dyn FnMut(&VolumeInfo),
) -> Result<(), VolumeError> {
    let count = device.sector_count();
    gpt_entries(device, &mut |device, number, entry| {
        let (start, last) = (u64_at(entry, 32), u64_at(entry, 40));
        if entry[..16] == [0; 16] || start < 2 || last < start || last >= count {
            return Ok(());
        }
        let sectors = last - start + 1;
        let kind = if entry[..16] == ANDROID_EXPAND {
            Kind::AndroidEncrypted
        } else {
            identify(device, start, sectors)?
        };
        found(&VolumeInfo {
            table: Table::Gpt,
            number,
            start,
            sectors,
            type_code: 0,
            kind,
        });
        Ok(())
    })
}

/// The sectors of one volume, translated to absolute device LBAs.
pub struct Window<B> {
    device: B,
    start: u64,
    sectors: u64,
    /// Where the volume begins here: the FAT32 code wants it behind sector 0.
    shift: u64,
}

impl<B: BlockDevice> BlockDevice for Window<B> {
    fn sector_count(&self) -> u64 {
        self.sectors + self.shift
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        let lba = lba.checked_sub(self.shift).ok_or(BlockError::OutOfBounds)?;
        if lba >= self.sectors {
            return Err(BlockError::OutOfBounds);
        }
        self.device.read_sector(self.start + lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        if count == 0 {
            return Err(BlockError::InvalidBufferLength);
        }
        let first = lba.checked_sub(self.shift).ok_or(BlockError::OutOfBounds)?;
        let count = u64::try_from(count).map_err(|_| BlockError::OffsetOverflow)?;
        if first >= self.sectors || count > self.sectors - first {
            return Err(BlockError::OutOfBounds);
        }
        let absolute = self
            .start
            .checked_add(first)
            .ok_or(BlockError::OffsetOverflow)?;
        validate_sectors(absolute, self.device.sector_count(), buffer.len())?;
        self.device.read_sectors(absolute, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        let lba = lba.checked_sub(self.shift).ok_or(BlockError::OutOfBounds)?;
        if lba >= self.sectors {
            return Err(BlockError::OutOfBounds);
        }
        let absolute = self
            .start
            .checked_add(lba)
            .ok_or(BlockError::OffsetOverflow)?;
        self.device.write_sector_for_filesystem(absolute, buffer)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.device.flush()
    }
}

enum Format<B: BlockDevice> {
    Fat32(Fat32<Window<B>>),
    Fat16(Fat16<Window<B>>),
    ExFat(ExFat<Window<B>>),
}

/// A mounted volume.
pub struct Volume<B: BlockDevice> {
    info: VolumeInfo,
    format: Format<B>,
}

impl<B: BlockDevice> Volume<B> {
    pub fn mount(device: B, info: VolumeInfo) -> Result<Self, VolumeError> {
        let window = |shift| Window {
            device,
            start: info.start,
            sectors: info.sectors,
            shift,
        };
        let format = match info.kind {
            Kind::Fat32 => {
                let partition = Partition::new(0, 0x0c, 1, info.sectors)
                    .map_err(|error| VolumeError::Fat32(error.into()))?;
                let fat = Fat32::mount_partition(window(1), partition);
                Format::Fat32(fat.map_err(VolumeError::Fat32)?)
            }
            Kind::Fat16 => Format::Fat16(Fat16::mount(window(0)).map_err(VolumeError::Fat16)?),
            Kind::ExFat => Format::ExFat(ExFat::mount(window(0)).map_err(VolumeError::ExFat)?),
            kind => return Err(VolumeError::Unsupported(kind)),
        };
        Ok(Self { info, format })
    }

    pub fn info(&self) -> &VolumeInfo {
        &self.info
    }

    pub fn device_mut(&mut self) -> &mut B {
        let window = match &mut self.format {
            Format::Fat32(fs) => fs.device_mut(),
            Format::Fat16(fs) => fs.device_mut(),
            Format::ExFat(fs) => fs.device_mut(),
        };
        &mut window.device
    }

    /// Sectors of a cluster and the number of clusters.
    pub fn clusters(&self) -> (u64, u64) {
        match &self.format {
            Format::Fat32(fs) => (
                fs.geometry().sectors_per_cluster(),
                fs.geometry().cluster_count(),
            ),
            Format::Fat16(fs) => (fs.sectors_per_cluster(), fs.cluster_count().into()),
            Format::ExFat(fs) => (fs.sectors_per_cluster(), fs.cluster_count().into()),
        }
    }

    /// Calls `run` with the first sector of the card and the number of sectors of
    /// each cluster of a file, in order. Returns the bytes of the file, on exFAT
    /// only those that were written.
    pub fn file_runs(
        &mut self,
        path: &str,
        run: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, VolumeError> {
        let VolumeInfo { start, sectors, .. } = self.info;
        let shift = match self.format {
            Format::Fat32(_) => 1,
            _ => 0,
        };
        let mut outside = false;
        let mut absolute = |lba: u64, count: u64| match lba.checked_sub(shift) {
            Some(lba) if lba.saturating_add(count) <= sectors => run(start + lba, count),
            _ => outside = true,
        };
        let size = match &mut self.format {
            Format::Fat32(fs) => fs
                .file_runs(path, &mut absolute)
                .map_err(VolumeError::Fat32)?,
            Format::Fat16(fs) => fs.runs(path, &mut absolute).map_err(VolumeError::Fat16)?,
            Format::ExFat(fs) => fs.runs(path, &mut absolute).map_err(VolumeError::ExFat)?,
        };
        if outside {
            return Err(VolumeError::OutsideVolume);
        }
        Ok(size)
    }
}

fn fat16_file_error(error: Fat16Error) -> FileError {
    match error {
        Fat16Error::File(error) => error,
        Fat16Error::Device(_) => FileError::Io,
        Fat16Error::Corrupt(_) => FileError::Corrupt,
    }
}

fn exfat_file_error(error: ExFatError) -> FileError {
    match error {
        ExFatError::File(error) => error,
        ExFatError::Device(_) | ExFatError::Unsupported(_) => FileError::Io,
        ExFatError::Corrupt(_) => FileError::Corrupt,
    }
}

impl<B: BlockDevice> FileSystem for Volume<B> {
    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::list_metadata_result(fs, path, entry),
            Format::Fat16(fs) => fs.list_metadata(path, entry).map_err(fat16_file_error),
            Format::ExFat(fs) => fs.list_metadata(path, entry).map_err(exfat_file_error),
        }
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::folder_read(fs, path, cursor, entry),
            _ => {
                if *cursor == crate::files::FOLDER_END {
                    return if self.is_directory(path) {
                        Ok((0, false))
                    } else {
                        Err(FileError::InvalidPath)
                    };
                }
                let start = *cursor;
                let mut index = 0u64;
                let mut count = 0usize;
                let mut full = false;
                let listed = self.list_metadata(path, &mut |name, is_dir, size, time| {
                    if full { return; }
                    if index < start { index += 1; return; }
                    if entry(name, is_dir, size, time) {
                        index += 1;
                        count += 1;
                    } else {
                        full = true;
                    }
                });
                if !listed || (!full && index < start) {
                    return Err(FileError::InvalidPath);
                }
                if full && count == 0 {
                    return Err(FileError::OutputTooSmall);
                }
                *cursor = if full { index } else { crate::files::FOLDER_END };
                Ok((count, full))
            }
        }
    }

    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => fs
                .visit_directory(path, &mut |info| {
                    let name = &info.name[..info.name_len];
                    if name != b"." && name != b".." {
                        entry(name, info.attributes & 0x10 != 0);
                    }
                })
                .is_ok(),
            Format::Fat16(fs) => fs.list(path, entry).is_ok(),
            Format::ExFat(fs) => fs.list(path, entry).is_ok(),
        }
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        match &mut self.format {
            Format::Fat32(fs) => fs.read_file(path, output).ok(),
            Format::Fat16(fs) => fs.read(path, output).ok(),
            Format::ExFat(fs) => fs.read(path, output).ok(),
        }
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.read_range_result(path, offset, output).ok()
    }

    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::read_range_result(fs, path, offset, output),
            Format::Fat16(fs) => fs
                .read_range(path, offset, output)
                .map_err(fat16_file_error),
            Format::ExFat(fs) => fs
                .read_range(path, offset, output)
                .map_err(exfat_file_error),
        }
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::file_size_result(fs, path),
            Format::Fat16(fs) => fs.file_size(path).map(Some).map_err(fat16_file_error),
            Format::ExFat(fs) => fs.file_size(path).map(Some).map_err(exfat_file_error),
        }
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::file_time(fs, path),
            Format::Fat16(fs) => fs.file_time(path),
            Format::ExFat(_) => None,
        }
    }

    fn set_time(&mut self, time: u64) {
        if let Format::Fat32(fs) = &mut self.format {
            FileSystem::set_time(fs, time);
        }
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::write(fs, path, input),
            _ => false,
        }
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::append(fs, path, input),
            _ => false,
        }
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::write_at(fs, path, offset, input),
            _ => false,
        }
    }

    fn delete(&mut self, path: &str) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::delete(fs, path),
            _ => false,
        }
    }

    fn create_directory(&mut self, path: &str) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::create_directory(fs, path),
            _ => false,
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::rename(fs, from, to),
            _ => false,
        }
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::set_length(fs, path, length),
            _ => false,
        }
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        if !self.is_file(path) {
            return None;
        }
        match &mut self.format {
            Format::Fat32(fs) => fs.identity(path),
            Format::Fat16(_) | Format::ExFat(_) => {
                let mut hash = 0xcbf2_9ce4_8222_6625u64;
                for &byte in path.as_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                }
                Some(hash)
            }
        }
    }

    fn is_file(&mut self, path: &str) -> bool {
        match &mut self.format {
            Format::Fat32(fs) => fs.file_exists(path),
            Format::Fat16(fs) => fs.is_file(path),
            Format::ExFat(fs) => fs.is_file(path),
        }
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match &mut self.format {
            Format::Fat32(fs) => FileSystem::is_directory_result(fs, path),
            Format::Fat16(fs) => fs.is_directory_result(path),
            Format::ExFat(fs) => fs.is_directory_result(path),
        }
    }
}

/// Whether a path was not found, rather than the volume being unreadable.
pub fn not_found(error: &VolumeError) -> bool {
    matches!(
        error,
        VolumeError::Fat32(Fat32Error::File(FileError::NotFound))
            | VolumeError::Fat16(Fat16Error::File(FileError::NotFound))
            | VolumeError::ExFat(ExFatError::File(FileError::NotFound))
    )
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
    fn window_forwards_a_translated_run_once() {
        let mock = Mock::new(16);
        let expected = expected_bytes(&mock, 11, 2);
        let mut window = Window {
            device: mock,
            start: 10,
            sectors: 4,
            shift: 1,
        };
        let mut buffer = [0; 2 * SECTOR_SIZE];

        assert_eq!(window.read_sectors(2, &mut buffer), Ok(()));
        assert_eq!(&buffer[..], &expected[..]);
        assert_eq!(window.device.calls.len(), 1);
        assert_eq!(window.device.calls[0], (11, 2 * SECTOR_SIZE));
        assert_eq!(window.device.single_reads, 0);
    }

    #[test]
    fn window_rejects_invalid_runs_without_forwarding() {
        let mut window = Window {
            device: Mock::new(16),
            start: 10,
            sectors: 4,
            shift: 1,
        };
        let mut run = [0; 2 * SECTOR_SIZE];

        assert_eq!(
            window.read_sectors(4, &mut run),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(window.read_sectors(0, &mut run), Err(BlockError::OutOfBounds));
        assert_eq!(
            window.read_sectors(1, &mut [0; 1]),
            Err(BlockError::InvalidBufferLength)
        );
        assert_eq!(
            window.read_sectors(1, &mut []),
            Err(BlockError::InvalidBufferLength)
        );
        assert!(window.device.calls.is_empty());
        assert_eq!(window.device.single_reads, 0);
    }
}
