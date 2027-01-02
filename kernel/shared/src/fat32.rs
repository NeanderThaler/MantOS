//! Allocation-free FAT32 access over [`BlockDevice`], for the PC and the Pi.
//!
//! All sector LBAs used by this type are absolute device LBAs. Unlike
//! `PartitionDevice`, this type does not accept partition-relative LBAs.
//!
//! Appends use copy-on-write staging. Existing file chains are not modified
//! until all replacement data has been written, and the directory sector is
//! the commit point. The new directory entry is written last. A failed
//! pre-commit operation attempts to free only the newly allocated chain.
//! [`Fat32Error::RollbackFailed`] means cleanup did not complete: storage may be
//! partially modified and allocated clusters may be leaked; it does not imply
//! that the previous storage state was restored. The BlockDevice unchanged-on-error
//! contract ensures that a failed final directory write cannot expose the new
//! entry. After a successful commit, failure to free the old chain is retained in
//! [`Fat32::take_cleanup_error`]; returning an error at that point would violate
//! the append trait's previous-contents guarantee.
//!
//! These are error-rollback guarantees for a `BlockDevice` that honors its
//! unchanged-on-error contract. A device that partially modifies a sector and
//! then returns an error violates that contract and is outside these guarantees.
//!
//! A power loss leaves the old or the new content, and may leak clusters: data
//! and FAT are flushed before the directory entry is written, and the entry
//! before old clusters are freed. This needs a device that writes a sector
//! completely or not at all, and that keeps what it has flushed. There is no
//! journal and no recovery pass. The copies of the FAT may differ afterwards, so only
//! the active one is read, and changes are written to all.

use crate::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::files::{directory_path, file_path, FileError, FileSystem, ReadOnlyFileSystem};
use crate::filesystem::WritableFileSystem;
pub use crate::lfn::DirectoryEntryInfo;
use crate::lfn::{
    entry_matches, long_entry_count, short_name_for_write, short_name_checksum,
    short_name_matches, write_long_entry, DirectoryDecoder, LFN_MAX_ENTRIES,
};
use crate::partition::{
    read_fat32_geometry, read_mbr, Fat32Geometry, Partition, PartitionError, MBR_PARTITION_COUNT,
    MBR_PARTITION_ENTRY_SIZE, MBR_PARTITION_TABLE_OFFSET, MBR_SIGNATURE,
};

const FAT32_EOC: u32 = 0x0fff_fff8;
const FAT32_ENTRY_MASK: u32 = 0x0fff_ffff;
const ATTR_DIRECTORY: u8 = 0x10;
const MAX_RUN_SECTORS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fat32Error {
    Partition(PartitionError),
    Device(BlockError),
    File(FileError),
    Corrupt,
    NoSpace,
    InvalidName,
    RollbackFailed,
}

impl From<BlockError> for Fat32Error {
    fn from(error: BlockError) -> Self {
        Self::Device(error)
    }
}

impl From<PartitionError> for Fat32Error {
    fn from(error: PartitionError) -> Self {
        Self::Partition(error)
    }
}

impl From<Fat32Error> for FileError {
    fn from(error: Fat32Error) -> Self {
        match error {
            Fat32Error::File(error) => error,
            Fat32Error::InvalidName => Self::InvalidPath,
            Fat32Error::Partition(_)
            | Fat32Error::Device(_)
            | Fat32Error::NoSpace
            | Fat32Error::RollbackFailed => Self::Io,
            Fat32Error::Corrupt => Self::Corrupt,
        }
    }
}

#[derive(Clone, Copy)]
struct DirectoryEntry {
    attributes: u8,
    first_cluster: u32,
    file_size: u32,
    modified_time: u64,
    directory_lba: u64,
    directory_offset: usize,
    long_slots: [DirectorySlot; 20],
    long_count: usize,
}

/// The longest path whose place is remembered.
const FOUND_PATH: usize = 128;

/// Where the file found last is. Reading a file piece by piece asks for it
/// again and again, and each search reads the folders on the way.
#[derive(Clone, Copy)]
struct Found {
    path: [u8; FOUND_PATH],
    length: usize,
    attributes: u8,
    first_cluster: u32,
    file_size: u32,
    modified_time: u64,
    directory_lba: u64,
    directory_offset: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct FolderPosition {
    cluster: u32,
    sector: u64,
    slot: usize,
}

impl FolderPosition {
    fn cursor(self) -> u64 {
        ((u64::from(self.cluster) + 1) << 17)
            | (self.sector << 9)
            | (self.slot as u64) << 5
    }

    fn decode(cursor: u64) -> Option<Self> {
        if cursor & 31 != 0 || cursor >> 47 != 0 {
            return None;
        }
        let slot = ((cursor >> 5) & 15) as usize;
        let sector = (cursor >> 9) & 255;
        let cluster = (cursor >> 17).checked_sub(1)? as u32;
        Some(Self { cluster, sector, slot })
    }
}

struct FolderCache {
    directory: u32,
    position: FolderPosition,
    decoder: DirectoryDecoder,
}

struct DirectoryRun {
    slots: [DirectorySlot; LFN_MAX_ENTRIES + 1],
    count: usize,
}

impl DirectoryRun {
    const EMPTY: Self = Self {
        slots: [DirectorySlot::EMPTY; LFN_MAX_ENTRIES + 1],
        count: 0,
    };
}

#[derive(Clone, Copy)]
struct DirectorySlot {
    lba: u64,
    offset: usize,
    end_of_directory: bool,
    next_lba: Option<u64>,
}

impl DirectorySlot {
    const EMPTY: Self = Self {
        lba: 0,
        offset: 0,
        end_of_directory: false,
        next_lba: None,
    };
}

#[derive(Clone, Copy)]
struct Allocation {
    first: u32,
    last: u32,
    count: usize,
}

struct FatWriteError {
    error: Fat32Error,
    may_have_written: bool,
}

/// The active FAT sector. Changes stay here until a sector switch or flush.
struct FatSector {
    index: u64,
    bytes: Sector,
    dirty: bool,
    free_delta: i32,
}

impl FatSector {
    const EMPTY: Self = Self {
        index: u64::MAX,
        bytes: [0; SECTOR_SIZE],
        dirty: false,
        free_delta: 0,
    };
}

/// Where the last ranged read ended, so that the next one need not walk the chain
/// from its start. Every change of the file system forgets it.
struct ReadPosition {
    directory_lba: u64,
    directory_offset: usize,
    first_cluster: u32,
    file_size: u32,
    offset: u64,
    cluster: u32,
    sector: u64,
}

/// The last cluster of the file that was appended to last, so that the next piece does
/// not follow its chain from the start. Everything that can free clusters forgets it.
#[derive(Clone, Copy)]
struct AppendPosition {
    first_cluster: u32,
    file_size: u32,
    last: u32,
}

struct FileRun {
    lba: u64,
    sectors: usize,
    next: Option<(u32, u64)>,
}

impl FatWriteError {
    fn before(error: Fat32Error) -> Self {
        Self {
            error,
            may_have_written: false,
        }
    }

    fn during(error: Fat32Error) -> Self {
        Self {
            error,
            may_have_written: true,
        }
    }
}

pub struct Fat32<B: BlockDevice> {
    device: B,
    geometry: Fat32Geometry,
    next_free_cluster: u32,
    allocation_end: Option<u32>,
    fat: FatSector,
    fat_generation: u64,
    read_position: Option<ReadPosition>,
    folder_cache: Option<FolderCache>,
    timestamp: u64,
    append_position: Option<AppendPosition>,
    /// Forgotten before anything is written, see [`Fat32::look_up`].
    found: Option<Found>,
    cleanup_error: Option<Fat32Error>,
    fsinfo: Option<Sector>,
    free_clusters: Option<u32>,
    fsinfo_dirty: bool,
}

impl<B: BlockDevice> Fat32<B> {
    fn new(mut device: B, geometry: Fat32Geometry) -> Self {
        let (fsinfo, free_clusters) = Self::read_fsinfo(&mut device, &geometry);
        Self {
            device,
            geometry,
            next_free_cluster: 2,
            allocation_end: None,
            fat: FatSector::EMPTY,
            fat_generation: 0,
            read_position: None,
            folder_cache: None,
            timestamp: 0,
            append_position: None,
            found: None,
            cleanup_error: None,
            fsinfo,
            free_clusters,
            fsinfo_dirty: false,
        }
    }

    fn read_fsinfo(
        device: &mut B,
        geometry: &Fat32Geometry,
    ) -> (Option<Sector>, Option<u32>) {
        let Some(relative) = geometry.fsinfo_lba() else {
            return (None, None);
        };
        let Ok(lba) = geometry.partition().absolute_lba(relative) else {
            return (None, None);
        };
        let mut sector = [0; SECTOR_SIZE];
        if device.read_sector(lba, &mut sector).is_err()
            || &sector[..4] != b"RRaA"
            || &sector[484..488] != b"rrAa"
            || &sector[510..512] != [0x55, 0xaa]
        {
            return (None, None);
        }
        let free = u32_at(&sector, 488);
        let free = (free != u32::MAX && u64::from(free) <= geometry.cluster_count())
            .then_some(free);
        (Some(sector), free)
    }

    /// Mounts the only FAT32 partition in the device's MBR.
    pub fn mount(mut device: B) -> Result<Self, Fat32Error> {
        let mbr = read_mbr(&mut device)?;
        let partition = mbr.fat32_partition()?;
        Self::mount_partition(device, partition)
    }

    /// Mounts the first FAT32 partition with a valid boot sector.
    ///
    /// Unlike [`Fat32::mount`], malformed or ambiguous candidates are skipped.
    pub fn mount_first_valid(mut device: B) -> Result<Self, Fat32Error> {
        let sector_count = device.sector_count();
        let mut mbr = [0u8; SECTOR_SIZE];
        device
            .read_sector(0, &mut mbr)
            .map_err(Fat32Error::Device)?;
        if mbr[510] != MBR_SIGNATURE[0] || mbr[511] != MBR_SIGNATURE[1] {
            return Err(Fat32Error::Partition(PartitionError::InvalidMbrSignature));
        }

        let mut last_error = None;
        for index in 0..MBR_PARTITION_COUNT {
            let offset = MBR_PARTITION_TABLE_OFFSET + index * MBR_PARTITION_ENTRY_SIZE;
            let boot_flag = mbr[offset];
            if boot_flag != 0 && boot_flag != 0x80 {
                continue;
            }
            let partition_type = mbr[offset + 4];
            if partition_type != 0x0b && partition_type != 0x0c {
                continue;
            }
            let start = u32_at(&mbr, offset + 8) as u64;
            let count = u32_at(&mbr, offset + 12) as u64;
            let partition =
                match Partition::new(index, partition_type, start, count).and_then(|partition| {
                    partition.validate_device(sector_count)?;
                    Ok(partition)
                }) {
                    Ok(partition) => partition,
                    Err(error) => {
                        last_error = Some(error);
                        continue;
                    }
                };
            match read_fat32_geometry(&mut device, partition) {
                Ok(geometry) => {
                    return Ok(Self::new(device, geometry));
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(Fat32Error::Partition(
            last_error.unwrap_or(PartitionError::NoFat32Partition),
        ))
    }

    /// Mounts a selected zero-based MBR slot, including when multiple FAT32
    /// partitions exist. Slot `2` selects the third partition (p3).
    pub fn mount_partition_at(mut device: B, index: usize) -> Result<Self, Fat32Error> {
        let mbr = read_mbr(&mut device)?;
        let partition = mbr.fat32_partition_at(index)?;
        Self::mount_partition(device, partition)
    }

    /// Mounts an already parsed MBR partition using absolute device LBAs.
    pub fn mount_partition(mut device: B, partition: Partition) -> Result<Self, Fat32Error> {
        let geometry = read_fat32_geometry(&mut device, partition)?;
        Ok(Self::new(device, geometry))
    }

    pub const fn geometry(&self) -> &Fat32Geometry {
        &self.geometry
    }

    pub const fn device(&self) -> &B {
        &self.device
    }

    pub fn device_mut(&mut self) -> &mut B {
        // The caller may change the volume behind our back.
        self.found = None;
        &mut self.device
    }

    /// Runs a sequence of allocations without extending the used prefix past
    /// `sectors` from the start of the partition. Refuses an already larger FAT.
    pub fn within_prefix<R>(
        &mut self, sectors: u64, operation: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, Fat32Error> {
        let overhead = self.geometry.data_start_lba();
        let clusters = sectors.checked_sub(overhead).ok_or(Fat32Error::NoSpace)?
            / self.geometry.sectors_per_cluster();
        let max = self.max_cluster()?;
        let last = (clusters + 1).min(u64::from(self.allocation_end.unwrap_or(max))) as u32;
        for cluster in (last + 1)..=max {
            if !self.cluster_is_free(cluster)? {
                return Err(Fat32Error::NoSpace);
            }
        }
        let previous = self.allocation_end.replace(last);
        let result = operation(self);
        self.allocation_end = previous;
        Ok(result)
    }

    pub fn into_inner(self) -> B {
        self.device
    }

    /// Returns and clears a post-commit old-chain cleanup failure.
    ///
    /// The append itself has already committed and therefore returns `Ok`.
    pub fn take_cleanup_error(&mut self) -> Option<Fat32Error> {
        self.cleanup_error.take()
    }

    pub fn read_file(&mut self, path: &str, output: &mut [u8]) -> Result<usize, FileError> {
        self.read_result(path, output).map_err(FileError::from)
    }

    pub fn file_size(&mut self, path: &str) -> Result<u64, Fat32Error> {
        Ok(u64::from(self.look_up(path)?.file_size))
    }

    pub fn list_directory(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Result<usize, FileError> {
        self.list_result(path, output).map_err(FileError::from)
    }

    /// Calls `visit` with each entry of a directory, in the order on the disk.
    pub fn visit_directory(
        &mut self,
        path: &str,
        visit: &mut dyn FnMut(&DirectoryEntryInfo),
    ) -> Result<(), FileError> {
        self.visit_result(path, &mut |info| {
            visit(info);
            Ok(())
        })
        .map_err(FileError::from)
    }

    /// Reads a directory from a raw slot. A full output leaves the cursor at
    /// the first entry that did not fit.
    #[inline(never)]
    pub fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        visit: &mut dyn FnMut(&DirectoryEntryInfo) -> bool,
    ) -> Result<(usize, bool), Fat32Error> {
        let path = directory_path(path).map_err(Fat32Error::File)?;
        let directory = self.find_directory(path)?;
        if *cursor == u64::MAX {
            self.folder_cache = None;
            return Ok((0, false));
        }
        let cached = self.folder_cache.as_ref().and_then(|cache| {
            (cache.directory == directory && cache.position.cursor() == *cursor)
                .then_some((cache.position, cache.decoder))
        });
        let (mut cluster, mut sector_index, mut entry_index, mut decoder) =
            if *cursor == 0 {
                (directory, 0, 0, DirectoryDecoder::new())
            } else if let Some((position, decoder)) = cached {
                (position.cluster, position.sector, position.slot, decoder)
            } else {
                let position = FolderPosition::decode(*cursor)
                    .ok_or(Fat32Error::File(FileError::InvalidPath))?;
                let decoder = self.restore_folder_position(directory, position)?;
                (position.cluster, position.sector, position.slot, decoder)
            };
        let mut count = 0usize;
        let mut chain_length = 0u64;
        loop {
            if chain_length >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;
            if sector_index >= self.geometry.sectors_per_cluster() || entry_index >= 16 {
                return Err(Fat32Error::Corrupt);
            }
            let lba = self.cluster_lba(cluster, sector_index)?;
            let mut sector = [0u8; SECTOR_SIZE];
            self.device.read_sector(lba, &mut sector)?;
            while entry_index < 16 {
                let offset = entry_index * 32;
                let bytes = &sector[offset..offset + 32];
                if bytes[0] == 0 {
                    self.folder_cache = None;
                    *cursor = u64::MAX;
                    return Ok((count, false));
                }
                let position = FolderPosition { cluster, sector: sector_index, slot: entry_index };
                let before = decoder;
                if let Some(info) = decoder.decode_entry(bytes) {
                    let name = &info.name[..info.name_len];
                    if name != b"." && name != b".." && !visit(&info) {
                        self.folder_cache = Some(FolderCache {
                            directory,
                            position,
                            decoder: before,
                        });
                        if count == 0 {
                            return Err(Fat32Error::File(FileError::OutputTooSmall));
                        }
                        *cursor = position.cursor();
                        return Ok((count, true));
                    }
                    if name != b"." && name != b".." {
                        count += 1;
                    }
                }
                entry_index += 1;
            }
            let Some((next_cluster, next_sector)) =
                self.advance_position(cluster, sector_index)?
            else {
                self.folder_cache = None;
                *cursor = u64::MAX;
                return Ok((count, false));
            };
            cluster = next_cluster;
            sector_index = next_sector;
            entry_index = 0;
        }
    }

    #[inline(never)]
    fn restore_folder_position(
        &mut self,
        directory: u32,
        wanted: FolderPosition,
    ) -> Result<DirectoryDecoder, Fat32Error> {
        if wanted.sector >= self.geometry.sectors_per_cluster() || wanted.slot >= 16 {
            return Err(Fat32Error::File(FileError::InvalidPath));
        }
        let mut decoder = DirectoryDecoder::new();
        let mut cluster = directory;
        let mut chain_length = 0u64;
        loop {
            if chain_length >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;
            for sector_index in 0..self.geometry.sectors_per_cluster() {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                self.device.read_sector(lba, &mut sector)?;
                for entry_index in 0..16 {
                    let bytes = &sector[entry_index * 32..entry_index * 32 + 32];
                    if bytes[0] == 0 {
                        return Err(Fat32Error::File(FileError::InvalidPath));
                    }
                    if cluster == wanted.cluster
                        && sector_index == wanted.sector
                        && entry_index == wanted.slot
                    {
                        if bytes[0] != 0xe5 && bytes[11] == 0x0f {
                            return Err(Fat32Error::File(FileError::InvalidPath));
                        }
                        return Ok(decoder);
                    }
                    let _ = decoder.decode_entry(bytes);
                }
            }
            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC || !self.is_valid_cluster(next) {
                return Err(Fat32Error::File(FileError::InvalidPath));
            }
            cluster = next;
        }
    }

    /// Calls `run` with the first sector and the number of sectors of each cluster
    /// of a file, in order. Returns the size of the file.
    pub fn file_runs(
        &mut self,
        path: &str,
        run: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, Fat32Error> {
        let entry = self.find_file(path)?;
        let size = entry.file_size as usize;
        if size == 0 {
            return Ok(0);
        }
        self.validate_file_chain(entry.first_cluster, size)?;
        let mut cluster = entry.first_cluster;
        for index in 0..self.required_clusters(size)? {
            if index != 0 {
                cluster = self.next_cluster(cluster)?;
            }
            run(self.cluster_lba(cluster, 0)?, self.geometry.sectors_per_cluster());
        }
        Ok(size as u64)
    }

    /// Replaces the first sector of an existing 512-byte file and flushes it.
    pub fn write_file_sector(&mut self, path: &str, input: &Sector) -> Result<(), Fat32Error> {
        self.replace_sector_data(path, input, true)
    }

    /// Updates an existing 512-byte file without rewriting its directory entry.
    pub fn overwrite_file_sector(&mut self, path: &str, input: &Sector) -> Result<(), Fat32Error> {
        self.replace_sector_data(path, input, false)
    }

    fn replace_sector_data(&mut self, path: &str, input: &Sector, touch: bool) -> Result<(), Fat32Error> {
        let (parent, component) = split_parent(path)?;
        let directory = self.find_directory(parent)?;
        let entry = self.find_entry(directory, component)?;
        if entry.attributes & ATTR_DIRECTORY != 0 || entry.file_size != SECTOR_SIZE as u32 {
            return Err(Fat32Error::File(FileError::Io));
        }
        self.validate_file_chain(entry.first_cluster, SECTOR_SIZE)?;
        let lba = self.cluster_lba(entry.first_cluster, 0)?;
        self.write_device(lba, input)?;
        if touch {
            self.touch(&entry)?;
        }
        self.flush()
    }

    /// Copies a file to a new path without modifying the source.
    pub fn copy_file(&mut self, source: &str, destination: &str) -> Result<(), Fat32Error> {
        let (source_parent, source_name) = split_parent(source)?;
        let (destination_parent, destination_name) = split_parent(destination)?;
        let source_directory = self.find_directory(source_parent)?;
        let source_entry = self.find_entry(source_directory, source_name)?;
        if source_entry.attributes & ATTR_DIRECTORY != 0 {
            return Err(Fat32Error::File(FileError::IsDirectory));
        }
        let destination_directory = self.find_directory(destination_parent)?;
        if self.find_entry(destination_directory, destination_name).is_ok() {
            return Err(Fat32Error::File(FileError::Io));
        }
        let size = source_entry.file_size as usize;
        self.validate_file_chain(source_entry.first_cluster, size)?;
        long_entry_count(destination_name).ok_or(Fat32Error::InvalidName)?;
        let prepared = self.prepare_named_entry(destination_directory, destination_name)?;
        let allocation = self.allocate_chain(self.required_clusters(size)?)?;
        let copied = (|| -> Result<(), Fat32Error> {
            let mut source = (source_entry.first_cluster, 0u64);
            let mut target = (allocation.first, 0u64);
            let mut logical = 0usize;
            while logical < size {
                let (cluster, sector_index) = source;
                let mut sector = [0u8; SECTOR_SIZE];
                let lba = self.cluster_lba(cluster, sector_index)?;
                self.device.read_sector(lba, &mut sector)?;
                let count = (size - logical).min(SECTOR_SIZE);
                let (target_cluster, target_sector) = target;
                let mut output = [0u8; SECTOR_SIZE];
                output[..count].copy_from_slice(&sector[..count]);
                let target_lba = self.cluster_lba(target_cluster, target_sector)?;
                self.write_device(target_lba, &output)?;
                logical += count;
                if logical < size {
                    source = self.advance_position(cluster, sector_index)?
                        .ok_or(Fat32Error::Corrupt)?;
                    target = self.advance_position(target_cluster, target_sector)?
                        .ok_or(Fat32Error::Corrupt)?;
                }
            }
            self.flush()
        })();
        if let Err(error) = copied {
            return self.rollback_append(allocation.first, error);
        }
        if let Err(error) = self.write_prepared_named_entry(
            destination_directory,
            destination_name,
            prepared,
            allocation.first,
            size as u32,
            0x20,
        ) {
            return self.rollback_append(allocation.first, error);
        }
        self.flush()
    }

    /// Creates a missing 8.3 file or appends to an existing file.
    pub fn append_file(&mut self, path: &str, input: &[u8]) -> Result<(), Fat32Error> {
        self.append_result(path, input)
    }

    /// Writes at a position without replacing an existing cluster chain.
    #[inline(never)]
    pub fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> Result<(), Fat32Error> {
        let end = offset.checked_add(input.len() as u64).ok_or(Fat32Error::NoSpace)?;
        if end > u64::from(u32::MAX) {
            return Err(Fat32Error::NoSpace);
        }
        let entry = self.find_file(path)?;
        let old_size = entry.file_size as usize;
        if offset > old_size as u64 {
            self.forget_positions();
            self.append_zeros(path, offset - old_size as u64)?;
        }
        let old_size = self.file_size(path)? as usize;
        if offset < old_size as u64 {
            let count = input.len().min(old_size - offset as usize);
            self.overwrite_existing(path, offset, &input[..count])?;
            if count == input.len() {
                return Ok(());
            }
            return self.append_file(path, &input[count..]);
        }
        self.append_file(path, input)
    }

    #[inline(never)]
    fn append_zeros(&mut self, path: &str, count: u64) -> Result<(), Fat32Error> {
        if count == 0 {
            return Ok(());
        }
        let count = usize::try_from(count).map_err(|_| Fat32Error::NoSpace)?;
        let entry = self.find_file(path)?;
        let old_size = entry.file_size as usize;
        let new_size = old_size.checked_add(count).ok_or(Fat32Error::NoSpace)?;
        let new_size_u32 = u32::try_from(new_size).map_err(|_| Fat32Error::NoSpace)?;
        if old_size == 0 {
            let allocation = self.allocate_chain(self.required_clusters(new_size)?)?;
            if let Err(error) = self
                .stage_file_data(0, 0, allocation.first, &[], allocation.count, new_size)
                .and_then(|()| self.flush())
            {
                return self.rollback_append(allocation.first, error);
            }
            if let Err(error) = self.update_directory_entry(
                &entry,
                allocation.first,
                new_size_u32,
            ) {
                return self.rollback_append(allocation.first, error);
            }
            self.flush()?;
            if entry.first_cluster != 0 {
                self.free_chain(entry.first_cluster)?;
                self.flush()?;
            }
            return Ok(());
        }
        let last = self
            .last_cluster(entry.first_cluster, old_size)?
            .ok_or(Fat32Error::Corrupt)?;
        let cluster_bytes = self.cluster_bytes()?;
        let used = match old_size % cluster_bytes {
            0 => cluster_bytes,
            used => used,
        };
        let inside = count.min(cluster_bytes - used);
        let behind = count - inside;
        let allocation = self.allocate_chain(self.required_clusters(behind)?)?;
        let staged = (|| {
            let zeros = [0u8; SECTOR_SIZE];
            let mut at = used;
            let mut left = inside;
            while left != 0 {
                let amount = left.min(SECTOR_SIZE);
                self.fill_cluster(last, at, &zeros[..amount])?;
                at += amount;
                left -= amount;
            }
            self.stage_file_data(0, 0, allocation.first, &[], allocation.count, behind)
        })()
        .and_then(|()| self.flush());
        if let Err(error) = staged {
            return self.rollback_append(allocation.first, error);
        }
        if allocation.count != 0 {
            let end = self.next_cluster(last)?;
            if let Err(failure) = self.set_fat_entry(last, end, allocation.first) {
                return self.rollback_append(allocation.first, failure.error);
            }
            if let Err(error) = self.flush() {
                return self.unlink_append(last, end, allocation.first, error);
            }
            if let Err(error) = self.update_directory_entry(
                &entry,
                entry.first_cluster,
                new_size_u32,
            ) {
                return self.unlink_append(last, end, allocation.first, error);
            }
        } else {
            self.update_directory_entry(&entry, entry.first_cluster, new_size_u32)?;
        }
        self.flush()
    }

    #[inline(never)]
    fn overwrite_existing(
        &mut self,
        path: &str,
        offset: u64,
        input: &[u8],
    ) -> Result<(), Fat32Error> {
        let entry = self.find_file(path)?;
        let old_size = u64::from(entry.file_size);
        let end = offset.checked_add(input.len() as u64).ok_or(Fat32Error::NoSpace)?;
        if end > old_size {
            return Err(Fat32Error::NoSpace);
        }
        let cluster_bytes = self.cluster_bytes()? as u64;
        let mut cluster = entry.first_cluster;
        for _ in 0..offset / cluster_bytes {
            cluster = self.next_cluster(cluster)?;
            if cluster >= FAT32_EOC || !self.is_valid_cluster(cluster) {
                return Err(Fat32Error::Corrupt);
            }
        }
        let mut sector = (offset % cluster_bytes) / SECTOR_SIZE as u64;
        let mut position = offset;
        let mut rest = input;
        while !rest.is_empty() {
            let start = (position % SECTOR_SIZE as u64) as usize;
            let count = rest.len().min(SECTOR_SIZE - start);
            let lba = self.cluster_lba(cluster, sector)?;
            let mut bytes = [0u8; SECTOR_SIZE];
            self.device.read_sector(lba, &mut bytes)?;
            bytes[start..start + count].copy_from_slice(&rest[..count]);
            self.write_device(lba, &bytes)?;
            position += count as u64;
            rest = &rest[count..];
            if !rest.is_empty() && position % SECTOR_SIZE as u64 == 0 {
                let Some((next_cluster, next_sector)) = self.advance_position(cluster, sector)?
                else {
                    return Err(Fat32Error::Corrupt);
                };
                cluster = next_cluster;
                sector = next_sector;
            }
        }
        self.touch(&entry)?;
        self.flush()
    }

    /// Creates a file or replaces its contents using copy-on-write.
    pub fn write_file(&mut self, path: &str, input: &[u8]) -> Result<(), Fat32Error> {
        self.write_result(path, input, true)
    }

    /// Creates a directory with an 8.3 name in one that exists. It is complete on
    /// the disk before its entry is written.
    pub fn create_directory(&mut self, path: &str) -> Result<(), Fat32Error> {
        self.forget_positions();
        let (parent, component) = split_parent(path)?;
        let directory = self.find_directory(parent)?;
        match self.find_entry(directory, component) {
            Ok(entry) if entry.attributes & ATTR_DIRECTORY != 0 => {
                return Err(Fat32Error::File(FileError::IsDirectory));
            }
            Ok(_) => return Err(Fat32Error::File(FileError::InvalidPath)),
            Err(Fat32Error::File(FileError::NotFound)) => {}
            Err(error) => return Err(error),
        }

        long_entry_count(component).ok_or(Fat32Error::InvalidName)?;
        let prepared = self.prepare_named_entry(directory, component)?;
        let allocation = self.allocate_chain(1)?;
        let first = allocation.first;
        // FAT32 marks the root directory as parent with zero.
        let parent = if directory == self.geometry.root_cluster() {
            0
        } else {
            directory
        };
        let mut sector = [0u8; SECTOR_SIZE];
        for (offset, name, cluster) in [(0, *b".          ", first), (32, *b"..         ", parent)]
        {
            sector[offset..offset + 11].copy_from_slice(&name);
            sector[offset + 11] = ATTR_DIRECTORY;
            sector[offset + 20..offset + 22]
                .copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
            sector[offset + 26..offset + 28].copy_from_slice(&(cluster as u16).to_le_bytes());
        }

        let written = self
            .write_directory_cluster(first, &sector)
            .and_then(|()| {
                self.write_prepared_named_entry(
                    directory,
                    component,
                    prepared,
                    first,
                    0,
                    ATTR_DIRECTORY,
                )
            });
        if let Err(error) = written {
            return self.rollback_append(first, error);
        }
        self.flush()
    }

    /// Resizes a file, copying its prefix and zero-filling an extension.
    pub fn set_length(&mut self, path: &str, length: u64) -> Result<(), Fat32Error> {
        self.forget_positions();
        let entry = self.find_file(path)?;
        let old_size = entry.file_size as usize;
        let new_size = usize::try_from(length).map_err(|_| Fat32Error::NoSpace)?;
        let new_size_u32 = u32::try_from(new_size).map_err(|_| Fat32Error::NoSpace)?;
        if old_size != 0 {
            self.validate_file_chain(entry.first_cluster, old_size)?;
        }
        let allocation = self.allocate_chain(self.required_clusters(new_size)?)?;
        let copied_size = old_size.min(new_size);
        if let Err(error) = self
            .stage_file_data(
                entry.first_cluster,
                copied_size,
                allocation.first,
                &[],
                allocation.count,
                new_size,
            )
            .and_then(|()| self.flush())
        {
            return self.rollback_append(allocation.first, error);
        }
        if let Err(error) = self.update_directory_entry(&entry, allocation.first, new_size_u32) {
            return self.rollback_append(allocation.first, error);
        }
        self.flush()?;
        if entry.first_cluster != 0 {
            if let Err(error) = self
                .free_chain(entry.first_cluster)
                .and_then(|()| self.flush())
            {
                if self.cleanup_error.is_none() {
                    self.cleanup_error = Some(error);
                }
            }
        }
        Ok(())
    }

    /// Deletes a file or an empty directory, invalidating entries before freeing clusters.
    pub fn delete_file(&mut self, path: &str) -> Result<(), Fat32Error> {
        self.forget_positions();
        let (parent, component) = split_parent(path)?;
        let directory = self.find_directory(parent)?;
        let entry = self.find_entry(directory, component)?;
        if entry.attributes & ATTR_DIRECTORY != 0 {
            let mut empty = true;
            self.visit_result(path, &mut |info| {
                if info.name[..info.name_len] != *b"." && info.name[..info.name_len] != *b".." {
                    empty = false;
                }
                Ok(())
            })?;
            if !empty {
                return Err(Fat32Error::File(FileError::IsDirectory));
            }
        }
        if entry.file_size != 0 {
            self.validate_file_chain(entry.first_cluster, entry.file_size as usize)?;
        }
        self.remove_directory_entry(&entry)?;
        self.flush()?;
        if entry.first_cluster != 0 {
            if let Err(error) = self
                .free_chain(entry.first_cluster)
                .and_then(|()| self.flush())
            {
                if self.cleanup_error.is_none() {
                    self.cleanup_error = Some(error);
                }
            }
        }
        Ok(())
    }

    /// Moves an entry without overwriting an existing destination.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Fat32Error> {
        self.forget_positions();
        let (source_parent, source_name) = split_parent(from)?;
        let (destination_parent, destination_name) = split_parent(to)?;
        long_entry_count(source_name).ok_or(Fat32Error::InvalidName)?;
        long_entry_count(destination_name).ok_or(Fat32Error::InvalidName)?;
        let source_directory = self.find_directory(source_parent)?;
        let source = self.find_entry(source_directory, source_name)?;
        if from == to {
            return Ok(());
        }
        let destination_directory = self.find_directory(destination_parent)?;
        let same_entry = match self.find_entry(destination_directory, destination_name) {
            Ok(target)
                if target.directory_lba == source.directory_lba
                    && target.directory_offset == source.directory_offset =>
            {
                true
            }
            Ok(_) => return Err(Fat32Error::File(FileError::Io)),
            Err(Fat32Error::File(FileError::NotFound)) => false,
            Err(error) => return Err(error),
        };
        if same_entry {
            if source.long_count == 0 {
                if let Some((name, flags)) = short_name_for_write(destination_name) {
                    self.update_short_name(&source, name, flags)?;
                    return self.flush();
                }
            }
            self.write_named_entry(
                destination_directory,
                destination_name,
                source.first_cluster,
                source.file_size,
                source.attributes,
            )?;
            self.flush()?;
            self.remove_directory_entry(&source)?;
            return self.flush();
        }
        if source.attributes & ATTR_DIRECTORY != 0
            && self.directory_contains(source.first_cluster, destination_parent)?
        {
            return Err(Fat32Error::File(FileError::InvalidPath));
        }

        self.write_named_entry(
            destination_directory,
            destination_name,
            source.first_cluster,
            source.file_size,
            source.attributes,
        )?;
        self.flush()?;
        if source.attributes & ATTR_DIRECTORY != 0 {
            let parent = if destination_directory == self.geometry.root_cluster() {
                0
            } else {
                destination_directory
            };
            self.set_directory_parent(source.first_cluster, parent)?;
        }
        self.remove_directory_entry(&source)?;
        self.flush()
    }

    fn update_short_name(
        &mut self,
        entry: &DirectoryEntry,
        name: [u8; 11],
        flags: u8,
    ) -> Result<(), Fat32Error> {
        self.flush_if_dirty()?;
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(entry.directory_lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        let offset = entry.directory_offset;
        sector[offset..offset + 11].copy_from_slice(&name);
        sector[offset + 12] = flags;
        self.write_device(entry.directory_lba, &sector)
            .map_err(Fat32Error::Device)
    }

    fn directory_contains(&mut self, ancestor: u32, path: &str) -> Result<bool, Fat32Error> {
        let mut directory = self.geometry.root_cluster();
        if !path.is_empty() {
            for component in path.split('/') {
                if directory == ancestor {
                    return Ok(true);
                }
                let entry = self.find_entry(directory, component)?;
                if entry.attributes & ATTR_DIRECTORY == 0 {
                    return Err(Fat32Error::File(FileError::NotDirectory));
                }
                directory = entry.first_cluster;
            }
        }
        Ok(directory == ancestor)
    }

    fn set_directory_parent(&mut self, directory: u32, parent: u32) -> Result<(), Fat32Error> {
        let lba = self.cluster_lba(directory, 0)?;
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        if sector[32] != b'.' || sector[33] != b'.' {
            return Err(Fat32Error::Corrupt);
        }
        sector[52..54].copy_from_slice(&((parent >> 16) as u16).to_le_bytes());
        sector[58..60].copy_from_slice(&(parent as u16).to_le_bytes());
        self.write_device(lba, &sector)
            .map_err(Fat32Error::Device)?;
        self.flush()
    }

    fn remove_directory_entry(&mut self, entry: &DirectoryEntry) -> Result<(), Fat32Error> {
        self.flush_if_dirty()?;
        // Long-name entries go first. The short entry is the commit point: if
        // an earlier write is interrupted, its clusters have not been freed.
        for slot in &entry.long_slots[..entry.long_count] {
            let mut sector = [0u8; SECTOR_SIZE];
            self.device
                .read_sector(slot.lba, &mut sector)
                .map_err(Fat32Error::Device)?;
            sector[slot.offset] = 0xe5;
            self.write_device(slot.lba, &sector)
                .map_err(Fat32Error::Device)?;
        }
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(entry.directory_lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        sector[entry.directory_offset] = 0xe5;
        self.write_device(entry.directory_lba, &sector)
            .map_err(Fat32Error::Device)
    }

    /// Reads at most `output.len()` bytes starting at `offset`.
    pub fn read_file_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        self.read_range_result(path, offset, output)
            .map_err(FileError::from)
    }

    pub fn file_exists(&mut self, path: &str) -> bool {
        match self.look_up(path) {
            Ok(entry) => entry.attributes & ATTR_DIRECTORY == 0,
            Err(_) => false,
        }
    }

    pub fn directory_exists(&mut self, path: &str) -> bool {
        let path = match directory_path(path) {
            Ok(path) => path,
            Err(_) => return false,
        };
        self.find_directory(path).is_ok()
    }

    fn read_result(&mut self, path: &str, output: &mut [u8]) -> Result<usize, Fat32Error> {
        self.read_position = None;
        let entry = self.find_file(path)?;
        let file_size = usize::try_from(entry.file_size).map_err(|_| Fat32Error::Corrupt)?;
        if file_size > output.len() {
            return Err(Fat32Error::File(FileError::BufferTooSmall));
        }
        self.validate_file_chain(entry.first_cluster, file_size)?;
        self.read_entry_range(entry, 0, &mut output[..file_size], false, None)
    }

    /// [`Fat32::find_file`] for reading: the file found last is not searched
    /// again. The entry comes without the places of its long name, which only
    /// changes to the folder need.
    fn look_up(&mut self, path: &str) -> Result<DirectoryEntry, Fat32Error> {
        if let Some(found) = self.found {
            if found.path.get(..found.length) == Some(path.as_bytes()) {
                return Ok(DirectoryEntry {
                    attributes: found.attributes,
                    first_cluster: found.first_cluster,
                    file_size: found.file_size,
                    modified_time: found.modified_time,
                    directory_lba: found.directory_lba,
                    directory_offset: found.directory_offset,
                    long_slots: [DirectorySlot::EMPTY; 20],
                    long_count: 0,
                });
            }
        }
        let entry = self.find_file(path)?;
        if path.len() <= FOUND_PATH {
            let mut name = [0; FOUND_PATH];
            name[..path.len()].copy_from_slice(path.as_bytes());
            self.found = Some(Found {
                path: name,
                length: path.len(),
                attributes: entry.attributes,
                first_cluster: entry.first_cluster,
                file_size: entry.file_size,
                modified_time: entry.modified_time,
                directory_lba: entry.directory_lba,
                directory_offset: entry.directory_offset,
            });
        }
        Ok(entry)
    }

    /// Every write goes through here, so that nothing stale is remembered.
    fn write_device(&mut self, lba: u64, sector: &Sector) -> Result<(), BlockError> {
        self.found = None;
        self.device.write_sector(lba, sector)
    }

    fn find_file(&mut self, path: &str) -> Result<DirectoryEntry, Fat32Error> {
        let path = file_path(path).map_err(Fat32Error::File)?;
        let mut directory_cluster = self.geometry.root_cluster();
        let mut components = path.split('/').peekable();
        while let Some(component) = components.next() {
            let entry = self.find_entry(directory_cluster, component)?;
            if components.peek().is_none() {
                if entry.attributes & ATTR_DIRECTORY != 0 {
                    return Err(Fat32Error::File(FileError::IsDirectory));
                }
                return Ok(entry);
            }
            if entry.attributes & ATTR_DIRECTORY == 0 {
                return Err(Fat32Error::File(FileError::NotDirectory));
            }
            directory_cluster = entry.first_cluster;
        }
        Err(Fat32Error::File(FileError::InvalidPath))
    }

    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, Fat32Error> {
        let previous = self.read_position.take();
        let entry = self.look_up(path)?;
        let file_size = u64::from(entry.file_size);
        if offset >= file_size || output.is_empty() {
            return Ok(0);
        }
        let end = file_size.min(offset.saturating_add(output.len() as u64));
        let count = usize::try_from(end - offset).map_err(|_| Fat32Error::Corrupt)?;
        let initial = previous
            .filter(|last| {
                last.directory_lba == entry.directory_lba
                    && last.directory_offset == entry.directory_offset
                    && last.first_cluster == entry.first_cluster
                    && last.file_size == entry.file_size
                    && last.offset == offset
            })
            .map(|last| (last.cluster, last.sector));
        self.read_entry_range(entry, offset, &mut output[..count], true, initial)
    }

    fn list_result(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Result<usize, Fat32Error> {
        let mut count = 0usize;
        self.visit_result(path, &mut |info| {
            if count >= output.len() {
                return Err(Fat32Error::File(FileError::OutputTooSmall));
            }
            output[count] = *info;
            count += 1;
            Ok(())
        })?;
        Ok(count)
    }

    fn visit_result(
        &mut self,
        path: &str,
        visit: &mut dyn FnMut(&DirectoryEntryInfo) -> Result<(), Fat32Error>,
    ) -> Result<(), Fat32Error> {
        let path = directory_path(path).map_err(Fat32Error::File)?;
        let mut directory_cluster = self.geometry.root_cluster();
        if !path.is_empty() {
            for component in path.split('/') {
                let entry = self.find_entry(directory_cluster, component)?;
                if entry.attributes & ATTR_DIRECTORY == 0 {
                    return Err(Fat32Error::File(FileError::NotDirectory));
                }
                directory_cluster = entry.first_cluster;
            }
        }

        let mut decoder = DirectoryDecoder::new();
        let mut cluster = directory_cluster;
        let mut chain_length = 0u64;
        loop {
            if chain_length >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;

            for sector_index in 0..self.geometry.sectors_per_cluster() {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                self.device
                    .read_sector(lba, &mut sector)
                    .map_err(Fat32Error::Device)?;
                for entry_bytes in sector.chunks_exact(32) {
                    if entry_bytes[0] == 0x00 {
                        return Ok(());
                    }
                    if let Some(info) = decoder.decode_entry(entry_bytes) {
                        visit(&info)?;
                    }
                }
            }

            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC {
                return Ok(());
            }
            if !self.is_valid_cluster(next) {
                return Err(Fat32Error::Corrupt);
            }
            cluster = next;
        }
    }

    fn append_result(&mut self, path: &str, input: &[u8]) -> Result<(), Fat32Error> {
        self.write_result(path, input, false)
    }

    fn write_result(&mut self, path: &str, input: &[u8], replace: bool) -> Result<(), Fat32Error> {
        let end = self.append_position.take();
        if replace {
            self.read_position = None;
        }
        let (parent, component) = split_parent(path)?;
        let directory = self.find_directory(parent)?;
        let existing = match self.find_entry(directory, component) {
            Ok(entry) => Some(entry),
            Err(Fat32Error::File(FileError::NotFound)) => None,
            Err(error) => return Err(error),
        };

        if let Some(entry) = existing {
            if entry.attributes & ATTR_DIRECTORY != 0 {
                return Err(Fat32Error::File(FileError::IsDirectory));
            }
            if input.is_empty() && !replace {
                return Ok(());
            }

            let previous_size =
                usize::try_from(entry.file_size).map_err(|_| Fat32Error::NoSpace)?;
            let old_size = if replace { 0 } else { previous_size };
            let new_size = if replace {
                input.len()
            } else {
                previous_size
                    .checked_add(input.len())
                    .ok_or(Fat32Error::NoSpace)?
            };
            let new_size_u32 = u32::try_from(new_size).map_err(|_| Fat32Error::NoSpace)?;
            let known = end.filter(|end| {
                end.first_cluster == entry.first_cluster && end.file_size == entry.file_size
            });
            if let Some(end) = known.filter(|_| !replace && previous_size != 0) {
                return self.append_behind(&entry, end.last, input, new_size_u32);
            }
            if previous_size != 0 {
                self.validate_file_chain(entry.first_cluster, previous_size)?;
            } else if entry.first_cluster != 0 {
                self.validate_chain(entry.first_cluster)?;
            }

            if !replace && previous_size != 0 {
                if let Some(last) = self.last_cluster(entry.first_cluster, previous_size)? {
                    return self.append_behind(&entry, last, input, new_size_u32);
                }
            }

            let required = self.required_clusters(new_size)?;
            let allocation = self.allocate_chain(required)?;
            if let Err(error) = self
                .stage_file_data(
                    entry.first_cluster,
                    old_size,
                    allocation.first,
                    input,
                    allocation.count,
                    new_size,
                )
                .and_then(|()| self.flush())
            {
                return self.rollback_append(allocation.first, error);
            }
            if let Err(error) = self.update_directory_entry(&entry, allocation.first, new_size_u32)
            {
                return self.rollback_append(allocation.first, error);
            }
            // If this fails, nobody knows which content a power loss would leave.
            // Both are complete, so neither may be freed.
            self.flush()?;

            if entry.first_cluster != 0 {
                if let Err(error) = self
                    .free_chain(entry.first_cluster)
                    .and_then(|()| self.flush())
                {
                    // Keep the first pending diagnostic until the caller takes
                    // it; a later append must not erase an earlier cleanup
                    // failure after its own directory commit succeeded.
                    if self.cleanup_error.is_none() {
                        self.cleanup_error = Some(error);
                    }
                }
            }
            return Ok(());
        }

        long_entry_count(component).ok_or(Fat32Error::InvalidName)?;
        let prepared = self.prepare_named_entry(directory, component)?;
        if input.is_empty() {
            return self.write_prepared_named_entry(
                directory,
                component,
                prepared,
                0,
                0,
                0x20,
            );
        }

        let size = u32::try_from(input.len()).map_err(|_| Fat32Error::NoSpace)?;
        let required = self.required_clusters(input.len())?;
        let allocation = self.allocate_chain(required)?;
        if let Err(error) = self
            .stage_file_data(0, 0, allocation.first, input, allocation.count, input.len())
            .and_then(|()| self.flush())
        {
            return self.rollback_append(allocation.first, error);
        }
        if let Err(error) = self.write_prepared_named_entry(
            directory,
            component,
            prepared,
            allocation.first,
            size,
            0x20,
        ) {
            return self.rollback_append(allocation.first, error);
        }
        self.flush()
    }

    fn forget_positions(&mut self) {
        self.read_position = None;
        self.append_position = None;
        self.folder_cache = None;
    }

    /// Gives a file the present time after a change of its content only.
    fn touch(&mut self, entry: &DirectoryEntry) -> Result<(), Fat32Error> {
        if self.timestamp == 0 {
            return Ok(());
        }
        self.update_directory_entry(entry, entry.first_cluster, entry.file_size)
    }

    /// The last cluster of a file, or `None` if its chain is longer than the file.
    fn last_cluster(&mut self, first: u32, size: usize) -> Result<Option<u32>, Fat32Error> {
        let mut cluster = first;
        for _ in 1..self.required_clusters(size)? {
            cluster = self.next_cluster(cluster)?;
        }
        Ok((self.next_cluster(cluster)? >= FAT32_EOC).then_some(cluster))
    }

    /// Appends without copying the file. The new data goes behind its end and into new
    /// clusters, which are then linked, and at last the entry gets the new size. So the
    /// file has its old content until everything else is on the disk.
    fn append_behind(
        &mut self,
        entry: &DirectoryEntry,
        last: u32,
        input: &[u8],
        new_size: u32,
    ) -> Result<(), Fat32Error> {
        let cluster_bytes = self.cluster_bytes()?;
        let used = match entry.file_size as usize % cluster_bytes {
            0 => cluster_bytes,
            used => used,
        };
        let (inside, behind) = input.split_at(input.len().min(cluster_bytes - used));
        let required = self.required_clusters(behind.len())?;
        let allocation = self.allocate_chain(required)?;
        let staged = self
            .fill_cluster(last, used, inside)
            .and_then(|()| {
                let count = behind.len();
                self.stage_file_data(0, 0, allocation.first, behind, allocation.count, count)
            })
            .and_then(|()| self.flush());
        if let Err(error) = staged {
            return self.rollback_append(allocation.first, error);
        }
        if allocation.count != 0 {
            let end = self.next_cluster(last)?;
            if let Err(failure) = self.set_fat_entry(last, end, allocation.first) {
                return self.rollback_append(allocation.first, failure.error);
            }
            if let Err(error) = self.flush() {
                return self.unlink_append(last, end, allocation.first, error);
            }
            if let Err(error) = self.update_directory_entry(entry, entry.first_cluster, new_size) {
                return self.unlink_append(last, end, allocation.first, error);
            }
        } else {
            self.update_directory_entry(entry, entry.first_cluster, new_size)?;
        }
        // If this fails, nobody knows which size a power loss would leave. Both are right.
        self.flush()?;
        self.append_position = Some(AppendPosition {
            first_cluster: entry.first_cluster,
            file_size: new_size,
            last: if allocation.count == 0 { last } else { allocation.last },
        });
        Ok(())
    }

    /// Takes new clusters off a file again whose entry still has the old size.
    fn unlink_append(
        &mut self,
        last: u32,
        end: u32,
        first: u32,
        error: Fat32Error,
    ) -> Result<(), Fat32Error> {
        let linked = self.next_cluster(last).map_err(|_| Fat32Error::RollbackFailed)?;
        if linked == first {
            self.set_fat_entry(last, first, end)
                .map_err(|_| Fat32Error::RollbackFailed)?;
        }
        // The clusters may only be reused once nothing on the disk points to them.
        self.flush().map_err(|_| Fat32Error::RollbackFailed)?;
        self.rollback_append(first, error)
    }

    /// Writes data into the unused end of a cluster.
    fn fill_cluster(&mut self, cluster: u32, used: usize, data: &[u8]) -> Result<(), Fat32Error> {
        let mut at = used;
        let mut rest = data;
        while !rest.is_empty() {
            let lba = self.cluster_lba(cluster, (at / SECTOR_SIZE) as u64)?;
            let offset = at % SECTOR_SIZE;
            let count = rest.len().min(SECTOR_SIZE - offset);
            let mut sector = [0u8; SECTOR_SIZE];
            if offset != 0 {
                self.device
                    .read_sector(lba, &mut sector)
                    .map_err(Fat32Error::Device)?;
                sector[offset..].fill(0);
            }
            sector[offset..offset + count].copy_from_slice(&rest[..count]);
            self.write_device(lba, &sector)
                .map_err(Fat32Error::Device)?;
            at += count;
            rest = &rest[count..];
        }
        Ok(())
    }

    /// Everything written before is on the disk before anything that follows. A
    /// directory entry must never point to clusters that a power loss can undo,
    /// and clusters must not be reused while an entry on the disk points to them.
    pub fn flush(&mut self) -> Result<(), Fat32Error> {
        self.write_fat_sector().map_err(|failure| failure.error)?;
        self.write_fsinfo()?;
        self.device.flush().map_err(Fat32Error::Device)
    }

    fn write_fsinfo(&mut self) -> Result<(), Fat32Error> {
        if !self.fsinfo_dirty {
            return Ok(());
        }
        let (Some(sector), Some(free), Some(relative)) = (
            self.fsinfo.as_mut(),
            self.free_clusters,
            self.geometry.fsinfo_lba(),
        ) else {
            self.fsinfo_dirty = false;
            return Ok(());
        };
        sector[488..492].copy_from_slice(&free.to_le_bytes());
        sector[492..496].copy_from_slice(&self.next_free_cluster.to_le_bytes());
        let lba = self
            .geometry
            .partition()
            .absolute_lba(relative)
            .map_err(Fat32Error::Partition)?;
        let sector = *sector;
        self.write_device(lba, &sector)?;
        self.fsinfo_dirty = false;
        Ok(())
    }

    fn flush_if_dirty(&mut self) -> Result<(), Fat32Error> {
        if self.fat.dirty {
            self.flush()
        } else {
            Ok(())
        }
    }

    fn rollback_append(&mut self, first: u32, error: Fat32Error) -> Result<(), Fat32Error> {
        match self.free_chain(first) {
            Ok(()) => Err(error),
            Err(_) => Err(Fat32Error::RollbackFailed),
        }
    }

    fn find_directory(&mut self, path: &str) -> Result<u32, Fat32Error> {
        if path.is_empty() {
            return Ok(self.geometry.root_cluster());
        }
        let mut directory = self.geometry.root_cluster();
        for component in path.split('/') {
            if component.is_empty() || component == "." || component == ".." {
                return Err(Fat32Error::File(FileError::InvalidPath));
            }
            let entry = self.find_entry(directory, component)?;
            if entry.attributes & ATTR_DIRECTORY == 0 {
                return Err(Fat32Error::File(FileError::NotDirectory));
            }
            directory = entry.first_cluster;
        }
        Ok(directory)
    }

    fn find_entry(
        &mut self,
        directory_cluster: u32,
        component: &str,
    ) -> Result<DirectoryEntry, Fat32Error> {
        if component.is_empty() {
            return Err(Fat32Error::File(FileError::InvalidPath));
        }
        let mut decoder = DirectoryDecoder::new();
        let mut cluster = directory_cluster;
        let mut chain_length = 0u64;
        let mut long_slots = [DirectorySlot::EMPTY; 20];
        let mut long_count = 0usize;
        loop {
            if chain_length >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;
            for sector_index in 0..self.geometry.sectors_per_cluster() {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                self.device
                    .read_sector(lba, &mut sector)
                    .map_err(Fat32Error::Device)?;
                for (entry_index, entry_bytes) in sector.chunks_exact(32).enumerate() {
                    if entry_bytes[0] == 0x00 {
                        return Err(Fat32Error::File(FileError::NotFound));
                    }
                    let is_long = entry_bytes[0] != 0xe5 && entry_bytes[11] == 0x0f;
                    let info = decoder.decode_entry(entry_bytes);
                    if is_long {
                        if long_count < long_slots.len() {
                            long_slots[long_count] = DirectorySlot {
                                lba,
                                offset: entry_index * 32,
                                end_of_directory: false,
                                next_lba: None,
                            };
                            long_count += 1;
                        }
                        continue;
                    }
                    if let Some(info) = info {
                        if entry_matches(&info, component, &entry_bytes[..11]) {
                            return Ok(DirectoryEntry {
                                attributes: info.attributes,
                                first_cluster: info.first_cluster,
                                file_size: info.file_size,
                                modified_time: info.modified_time,
                                directory_lba: lba,
                                directory_offset: entry_index * 32,
                                long_slots,
                                long_count,
                            });
                        }
                    }
                    long_count = 0;
                }
            }
            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC {
                return Err(Fat32Error::File(FileError::NotFound));
            }
            if !self.is_valid_cluster(next) {
                return Err(Fat32Error::Corrupt);
            }
            cluster = next;
        }
    }

    /// Fills a new cluster of a directory: the given sector, then empty ones.
    fn write_directory_cluster(&mut self, cluster: u32, first: &Sector) -> Result<(), Fat32Error> {
        self.flush_if_dirty()?;
        for index in 0..self.geometry.sectors_per_cluster() {
            let lba = self.cluster_lba(cluster, index)?;
            let sector = if index == 0 { first } else { &[0; SECTOR_SIZE] };
            self.write_device(lba, sector)
                .map_err(Fat32Error::Device)?;
        }
        self.flush()
    }

    /// Adds an empty cluster after the last one of a full directory. It stays there
    /// if the entry for which it was needed cannot be written.
    fn grow_directory(&mut self, last: u32) -> Result<u32, Fat32Error> {
        let end = self.next_cluster(last)?;
        let first = self.allocate_chain(1)?.first;
        if let Err(error) = self.write_directory_cluster(first, &[0; SECTOR_SIZE]) {
            return match self.free_chain(first) {
                Ok(()) => Err(error),
                Err(_) => Err(Fat32Error::RollbackFailed),
            };
        }
        if let Err(failure) = self.set_fat_entry(last, end, first) {
            // A linked directory cluster must not be freed by this rollback.
            if failure.may_have_written || self.reload_fat().is_err() {
                return Err(Fat32Error::RollbackFailed);
            }
            return match self.free_chain(first) {
                Ok(()) => Err(failure.error),
                Err(_) => Err(Fat32Error::RollbackFailed),
            };
        }
        self.flush()?;
        Ok(first)
    }

    /// Finds a place for a new entry. A full directory gets another cluster.
    fn find_free_directory_slot(&mut self, directory: u32) -> Result<DirectorySlot, Fat32Error> {
        let mut cluster = directory;
        let mut chain_length = 0u64;
        loop {
            if chain_length >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;
            for sector_index in 0..self.geometry.sectors_per_cluster() {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                self.device
                    .read_sector(lba, &mut sector)
                    .map_err(Fat32Error::Device)?;
                for (entry_index, entry) in sector.chunks_exact(32).enumerate() {
                    if entry[0] == 0xe5 {
                        return Ok(DirectorySlot {
                            lba,
                            offset: entry_index * 32,
                            end_of_directory: false,
                            next_lba: None,
                        });
                    }
                    if entry[0] == 0x00 {
                        let next_lba = if entry_index + 1 < SECTOR_SIZE / 32 {
                            Some(lba)
                        } else if sector_index + 1 < self.geometry.sectors_per_cluster() {
                            Some(self.cluster_lba(cluster, sector_index + 1)?)
                        } else {
                            let next = self.next_cluster(cluster)?;
                            if next >= FAT32_EOC {
                                None
                            } else {
                                if !self.is_valid_cluster(next) {
                                    return Err(Fat32Error::Corrupt);
                                }
                                Some(self.cluster_lba(next, 0)?)
                            }
                        };
                        return Ok(DirectorySlot {
                            lba,
                            offset: entry_index * 32,
                            end_of_directory: true,
                            next_lba,
                        });
                    }
                }
            }
            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC {
                let first = self.grow_directory(cluster)?;
                return Ok(DirectorySlot {
                    lba: self.cluster_lba(first, 0)?,
                    offset: 0,
                    end_of_directory: true,
                    next_lba: None,
                });
            }
            if !self.is_valid_cluster(next) {
                return Err(Fat32Error::Corrupt);
            }
            cluster = next;
        }
    }

    fn next_directory_position(
        &mut self,
        cluster: u32,
        sector: u64,
        entry: usize,
    ) -> Result<Option<(u32, u64, usize, u64)>, Fat32Error> {
        if entry + 1 < SECTOR_SIZE / 32 {
            let lba = self.cluster_lba(cluster, sector)?;
            return Ok(Some((cluster, sector, entry + 1, lba)));
        }
        if sector + 1 < self.geometry.sectors_per_cluster() {
            let lba = self.cluster_lba(cluster, sector + 1)?;
            return Ok(Some((cluster, sector + 1, 0, lba)));
        }
        let next = self.next_cluster(cluster)?;
        if next >= FAT32_EOC {
            return Ok(None);
        }
        if !self.is_valid_cluster(next) {
            return Err(Fat32Error::Corrupt);
        }
        let lba = self.cluster_lba(next, 0)?;
        Ok(Some((next, 0, 0, lba)))
    }

    fn find_free_directory_run(
        &mut self,
        directory: u32,
        needed: usize,
    ) -> Result<DirectoryRun, Fat32Error> {
        if needed == 0 || needed > LFN_MAX_ENTRIES + 1 {
            return Err(Fat32Error::InvalidName);
        }
        let mut run = DirectoryRun::EMPTY;
        let mut position = (directory, 0u64, 0usize, self.cluster_lba(directory, 0)?);
        let mut chain_length = 0u64;
        let maximum_steps = self.geometry.cluster_count().saturating_mul(
            (SECTOR_SIZE / 32) as u64 * self.geometry.sectors_per_cluster(),
        );
        let mut bytes = [0u8; SECTOR_SIZE];
        let mut loaded = None;
        loop {
            if chain_length >= maximum_steps {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            let (cluster, sector, entry, lba) = position;
            self.validate_cluster(cluster)?;
            if loaded != Some(lba) {
                self.device
                    .read_sector(lba, &mut bytes)
                    .map_err(Fat32Error::Device)?;
                loaded = Some(lba);
            }
            let offset = entry * 32;
            let first = bytes[offset];
            let next = self.next_directory_position(cluster, sector, entry)?;
            if first != 0 && first != 0xe5 {
                run = DirectoryRun::EMPTY;
            } else {
                run.slots[run.count] = DirectorySlot {
                    lba,
                    offset,
                    end_of_directory: first == 0,
                    next_lba: next.map(|position| position.3),
                };
                run.count += 1;
            }
            if run.count == needed {
                return Ok(run);
            }
            position = match next {
                Some(position) => position,
                None => {
                    let first = self.grow_directory(cluster)?;
                    (first, 0, 0, self.cluster_lba(first, 0)?)
                }
            };
        }
    }

    fn short_name_in_use(&mut self, directory: u32, wanted: &[u8; 11]) -> Result<bool, Fat32Error> {
        let mut position = (directory, 0u64, 0usize, self.cluster_lba(directory, 0)?);
        let mut chain_length = 0u64;
        let maximum_steps = self.geometry.cluster_count().saturating_mul(
            (SECTOR_SIZE / 32) as u64 * self.geometry.sectors_per_cluster(),
        );
        let mut bytes = [0u8; SECTOR_SIZE];
        let mut loaded = None;
        loop {
            if chain_length >= maximum_steps {
                return Err(Fat32Error::Corrupt);
            }
            chain_length += 1;
            let (cluster, sector, entry, lba) = position;
            self.validate_cluster(cluster)?;
            if loaded != Some(lba) {
                self.device
                    .read_sector(lba, &mut bytes)
                    .map_err(Fat32Error::Device)?;
                loaded = Some(lba);
            }
            let offset = entry * 32;
            let first = bytes[offset];
            if first == 0 {
                return Ok(false);
            }
            if first != 0xe5 && bytes[offset + 11] != 0x0f
                && bytes[offset + 11] & 0x08 == 0
                && short_name_matches(&bytes[offset..offset + 11], wanted)
            {
                return Ok(true);
            }
            position = match self.next_directory_position(cluster, sector, entry)? {
                Some(position) => position,
                None => return Ok(false),
            };
        }
    }

    fn make_short_alias(
        &mut self,
        directory: u32,
        component: &str,
    ) -> Result<[u8; 11], Fat32Error> {
        let mut base = [0u8; 8];
        let mut base_length = 0usize;
        let mut extension = [0u8; 3];
        let mut extension_length = 0usize;
        let mut dot = false;
        for byte in component.bytes() {
            if byte == b'.' {
                dot = true;
                continue;
            }
            if !byte.is_ascii() || !valid_alias_byte(byte) {
                continue;
            }
            let byte = byte.to_ascii_uppercase();
            if dot {
                if extension_length < extension.len() {
                    extension[extension_length] = byte;
                    extension_length += 1;
                }
            } else if base_length < base.len() {
                base[base_length] = byte;
                base_length += 1;
            }
        }
        if base_length == 0 {
            base[..4].copy_from_slice(b"FILE");
            base_length = 4;
        }
        // Like Windows: a few numbers first, then a hash, so that many similar names do not
        // need one search of the directory each.
        for number in 0u32..64 {
            let mut candidate = [b' '; 11];
            let mut length = base_length.min(6);
            candidate[..length].copy_from_slice(&base[..length]);
            if number >= 4 {
                length = length.min(2);
                let mut hash = 0x811c_9dc5u32.wrapping_add(number / 9);
                for byte in component.bytes() {
                    hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
                }
                for index in 0..4 {
                    let digit = (hash >> (index * 4)) as usize & 15;
                    candidate[length + index] = b"0123456789ABCDEF"[digit];
                }
                length += 4;
            }
            candidate[length] = b'~';
            candidate[length + 1] = b'1' + (number % 9) as u8;
            candidate[length + 2..8].fill(b' ');
            candidate[8..8 + extension_length].copy_from_slice(&extension[..extension_length]);
            if !self.short_name_in_use(directory, &candidate)? {
                return Ok(candidate);
            }
        }
        Err(Fat32Error::NoSpace)
    }

    fn prepare_named_entry(
        &mut self,
        directory: u32,
        component: &str,
    ) -> Result<Option<(DirectorySlot, [u8; 11], u8)>, Fat32Error> {
        let Some((name, flags)) = short_name_for_write(component) else {
            return Ok(None);
        };
        let slot = self.find_free_directory_slot(directory)?;
        Ok(Some((slot, name, flags)))
    }

    fn write_prepared_named_entry(
        &mut self,
        directory: u32,
        component: &str,
        prepared: Option<(DirectorySlot, [u8; 11], u8)>,
        first_cluster: u32,
        size: u32,
        attributes: u8,
    ) -> Result<(), Fat32Error> {
        if let Some((slot, name, flags)) = prepared {
            return self.write_new_entry_flags(
                &slot,
                name,
                flags,
                first_cluster,
                size,
                attributes,
            );
        }
        self.write_named_entry(directory, component, first_cluster, size, attributes)
    }

    fn write_named_entry(
        &mut self,
        directory: u32,
        component: &str,
        first_cluster: u32,
        size: u32,
        attributes: u8,
    ) -> Result<(), Fat32Error> {
        let long_count = long_entry_count(component).ok_or(Fat32Error::InvalidName)?;
        if let Some((name, flags)) = short_name_for_write(component) {
            let slot = self.find_free_directory_slot(directory)?;
            return self.write_new_entry_flags(
                &slot,
                name,
                flags,
                first_cluster,
                size,
                attributes,
            );
        }
        let name = self.make_short_alias(directory, component)?;
        let run = self.find_free_directory_run(directory, long_count + 1)?;
        self.write_long_run(&run, component, name, first_cluster, size, attributes)
    }

    fn write_long_run(
        &mut self,
        run: &DirectoryRun,
        component: &str,
        name: [u8; 11],
        first_cluster: u32,
        size: u32,
        attributes: u8,
    ) -> Result<(), Fat32Error> {
        let total = run.count - 1;
        let checksum = short_name_checksum(&name);
        let last = &run.slots[run.count - 1];

        // The first zero hides every staged entry. Keep the short entry deleted
        // until all long-name slots and their data are flushed.
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(last.lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        sector[last.offset..last.offset + 32].fill(0);
        sector[last.offset] = 0xe5;
        if last.end_of_directory {
            // What lies behind the end may be old rubbish.
            match last.next_lba {
                Some(next) if next == last.lba => sector[last.offset + 32..last.offset + 64].fill(0),
                Some(next) => self.end_directory_at(next)?,
                None => {}
            }
        }
        self.write_device(last.lba, &sector)
            .map_err(Fat32Error::Device)?;
        for sequence in 1..total {
            self.write_long_slot(run, component, total - sequence, sequence, total, checksum)?;
        }
        self.flush()?;
        self.write_long_slot(run, component, 0, total, total, checksum)?;
        self.flush()?;
        self.write_new_entry_flags(
            last,
            name,
            0,
            first_cluster,
            size,
            attributes,
        )?;
        self.flush()
    }

    /// Makes a sector of a directory begin with the end of the directory.
    fn end_directory_at(&mut self, lba: u64) -> Result<(), Fat32Error> {
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        if sector[0] != 0 {
            sector[..32].fill(0);
            self.write_device(lba, &sector)
                .map_err(Fat32Error::Device)?;
        }
        Ok(())
    }

    fn write_long_slot(
        &mut self,
        run: &DirectoryRun,
        component: &str,
        slot_index: usize,
        sequence: usize,
        total: usize,
        checksum: u8,
    ) -> Result<(), Fat32Error> {
        let slot = &run.slots[slot_index];
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(slot.lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        let mut entry = [0u8; 32];
        if !write_long_entry(component, sequence, total, checksum, &mut entry) {
            return Err(Fat32Error::InvalidName);
        }
        sector[slot.offset..slot.offset + 32].copy_from_slice(&entry);
        self.write_device(slot.lba, &sector)
            .map_err(Fat32Error::Device)
    }

    fn write_new_entry_flags(
        &mut self,
        slot: &DirectorySlot,
        name: [u8; 11],
        flags: u8,
        first_cluster: u32,
        size: u32,
        attributes: u8,
    ) -> Result<(), Fat32Error> {
        self.folder_cache = None;
        self.flush_if_dirty()?;
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(slot.lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        let mut entry = [0u8; 32];
        entry[..11].copy_from_slice(&name);
        entry[11] = attributes;
        entry[12] = flags;
        entry[20..22].copy_from_slice(&((first_cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(first_cluster as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&size.to_le_bytes());
        let (date, time) = crate::time::fat_datetime(self.timestamp).unwrap_or((0, 0));
        entry[22..24].copy_from_slice(&time.to_le_bytes());
        entry[24..26].copy_from_slice(&date.to_le_bytes());
        sector[slot.offset..slot.offset + 32].copy_from_slice(&entry);

        if !slot.end_of_directory {
            return self.write_device(slot.lba, &sector)
                .map_err(Fat32Error::Device);
        }
        let Some(next_lba) = slot.next_lba else {
            // A full final directory sector needs no following end marker.
            return self.write_device(slot.lba, &sector)
                .map_err(Fat32Error::Device);
        };
        if next_lba == slot.lba {
            if slot.offset + 64 > SECTOR_SIZE {
                return Err(Fat32Error::Corrupt);
            }
            sector[slot.offset + 32..slot.offset + 64].fill(0);
            return self.write_device(slot.lba, &sector)
                .map_err(Fat32Error::Device);
        }

        // Prepare the following sector's end marker before publishing the new
        // entry. If this write fails, the device contract leaves it unchanged,
        // so the original end-of-directory slot still hides the new entry.
        let mut next_sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(next_lba, &mut next_sector)
            .map_err(Fat32Error::Device)?;
        let original_next_sector = next_sector;
        let mut marker_written = false;
        if next_sector[0] != 0 {
            next_sector[..32].fill(0);
            self.write_device(next_lba, &next_sector)
                .map_err(Fat32Error::Device)?;
            self.flush()?;
            marker_written = true;
        }

        // This is the commit write. Under the BlockDevice contract, an error
        // leaves the original end marker intact and exposes no new file. The
        // next sector was prepared earlier, however, so put its original bytes
        // back before rolling back the new chain. If that restoration fails,
        // report the incomplete rollback explicitly.
        if let Err(error) = self.write_device(slot.lba, &sector) {
            if marker_written
                && self.write_device(next_lba, &original_next_sector)
                    .is_err()
            {
                return Err(Fat32Error::RollbackFailed);
            }
            return Err(Fat32Error::Device(error));
        }
        Ok(())
    }

    fn update_directory_entry(
        &mut self,
        entry: &DirectoryEntry,
        first_cluster: u32,
        size: u32,
    ) -> Result<(), Fat32Error> {
        self.folder_cache = None;
        self.flush_if_dirty()?;
        if entry.directory_offset + 32 > SECTOR_SIZE {
            return Err(Fat32Error::Corrupt);
        }
        let mut sector = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(entry.directory_lba, &mut sector)
            .map_err(Fat32Error::Device)?;
        let offset = entry.directory_offset;
        sector[offset + 20..offset + 22]
            .copy_from_slice(&((first_cluster >> 16) as u16).to_le_bytes());
        sector[offset + 26..offset + 28].copy_from_slice(&(first_cluster as u16).to_le_bytes());
        sector[offset + 28..offset + 32].copy_from_slice(&size.to_le_bytes());
        if self.timestamp != 0 {
            let (date, time) = crate::time::fat_datetime(self.timestamp).unwrap_or((0, 0));
            sector[offset + 22..offset + 24].copy_from_slice(&time.to_le_bytes());
            sector[offset + 24..offset + 26].copy_from_slice(&date.to_le_bytes());
        }
        self.write_device(entry.directory_lba, &sector)
            .map_err(Fat32Error::Device)
    }

    fn read_entry_range(
        &mut self,
        entry: DirectoryEntry,
        offset: u64,
        output: &mut [u8],
        track: bool,
        initial: Option<(u32, u64)>,
    ) -> Result<usize, Fat32Error> {
        let file_size = u64::from(entry.file_size);
        if offset >= file_size || output.is_empty() {
            return Ok(0);
        }
        let end = file_size.min(offset.saturating_add(output.len() as u64));
        let cluster_bytes = self.cluster_bytes()? as u64;
        let (mut cluster, mut sector) = if let Some(position) = initial {
            position
        } else {
            let mut cluster = entry.first_cluster;
            let mut visited = 0u64;
            for _ in 0..offset / cluster_bytes {
                if visited >= self.geometry.cluster_count() {
                    return Err(Fat32Error::Corrupt);
                }
                visited += 1;
                cluster = self.next_cluster(cluster)?;
                if cluster >= FAT32_EOC || !self.is_valid_cluster(cluster) {
                    return Err(Fat32Error::Corrupt);
                }
            }
            (cluster, (offset % cluster_bytes) / SECTOR_SIZE as u64)
        };
        let mut position = offset;
        let mut written = 0usize;
        let mut advanced = false;
        while position < end {
            advanced = false;
            let start = (position % SECTOR_SIZE as u64) as usize;
            let remaining = usize::try_from(end - position).map_err(|_| Fat32Error::Corrupt)?;
            if start != 0 || remaining < SECTOR_SIZE {
                let lba = self.cluster_lba(cluster, sector)?;
                let mut bytes = [0u8; SECTOR_SIZE];
                self.device
                    .read_sector(lba, &mut bytes)
                    .map_err(Fat32Error::Device)?;
                let count = (SECTOR_SIZE - start).min(remaining);
                output[written..written + count].copy_from_slice(&bytes[start..start + count]);
                position += count as u64;
                written += count;
                if position < end && position % SECTOR_SIZE as u64 == 0 {
                    let Some((next_cluster, next_sector)) =
                        self.advance_position(cluster, sector)?
                    else {
                        return Err(Fat32Error::Corrupt);
                    };
                    cluster = next_cluster;
                    sector = next_sector;
                    advanced = true;
                }
                continue;
            }
            let maximum = ((end - position) / SECTOR_SIZE as u64) as usize;
            let run = self.file_run(cluster, sector, maximum.min(MAX_RUN_SECTORS))?;
            let bytes = run.sectors * SECTOR_SIZE;
            self.device
                .read_sectors(run.lba, &mut output[written..written + bytes])
                .map_err(Fat32Error::Device)?;
            position += bytes as u64;
            written += bytes;
            match run.next {
                Some((next_cluster, next_sector)) => {
                    cluster = next_cluster;
                    sector = next_sector;
                    advanced = true;
                }
                None if position < end => return Err(Fat32Error::Corrupt),
                None => {}
            }
        }
        if track {
            let (cluster, sector) = if !advanced && position < file_size && position % SECTOR_SIZE as u64 == 0 {
                self.advance_position(cluster, sector)?
                    .ok_or(Fat32Error::Corrupt)?
            } else {
                (cluster, sector)
            };
            self.read_position = Some(ReadPosition {
                directory_lba: entry.directory_lba,
                directory_offset: entry.directory_offset,
                first_cluster: entry.first_cluster,
                file_size: entry.file_size,
                offset: position,
                cluster,
                sector,
            });
        }
        Ok(written)
    }

    fn advance_position(
        &mut self,
        cluster: u32,
        sector: u64,
    ) -> Result<Option<(u32, u64)>, Fat32Error> {
        self.validate_cluster(cluster)?;
        if sector >= self.geometry.sectors_per_cluster() {
            return Err(Fat32Error::Corrupt);
        }
        if sector + 1 < self.geometry.sectors_per_cluster() {
            return Ok(Some((cluster, sector + 1)));
        }
        let next = self.next_cluster(cluster)?;
        if next >= FAT32_EOC {
            return Ok(None);
        }
        if !self.is_valid_cluster(next) {
            return Err(Fat32Error::Corrupt);
        }
        Ok(Some((next, 0)))
    }

    fn file_run(
        &mut self,
        cluster: u32,
        sector: u64,
        maximum: usize,
    ) -> Result<FileRun, Fat32Error> {
        if maximum == 0 {
            return Err(Fat32Error::Corrupt);
        }
        let lba = self.cluster_lba(cluster, sector)?;
        let mut count = 1usize;
        let mut cluster = cluster;
        let mut sector = sector;
        let mut after = self.advance_position(cluster, sector)?;
        while count < maximum {
            let Some((next_cluster, next_sector)) = after else {
                break;
            };
            let next_lba = self.cluster_lba(next_cluster, next_sector)?;
            let expected = lba.checked_add(count as u64).ok_or(Fat32Error::Corrupt)?;
            if next_lba != expected {
                break;
            }
            count += 1;
            cluster = next_cluster;
            sector = next_sector;
            after = self.advance_position(cluster, sector)?;
        }
        Ok(FileRun {
            lba,
            sectors: count,
            next: after,
        })
    }

    fn validate_file_chain(&mut self, first: u32, size: usize) -> Result<(), Fat32Error> {
        if size == 0 {
            return Ok(());
        }
        self.validate_chain(first)?;
        let cluster_bytes = self.cluster_bytes()? as u64;
        let required = (size as u64)
            .checked_add(cluster_bytes - 1)
            .ok_or(Fat32Error::Corrupt)?
            / cluster_bytes;
        let mut cluster = first;
        for index in 0..required {
            self.validate_cluster(cluster)?;
            if index + 1 < required {
                let next = self.next_cluster(cluster)?;
                if next >= FAT32_EOC || !self.is_valid_cluster(next) {
                    return Err(Fat32Error::Corrupt);
                }
                cluster = next;
            }
        }
        Ok(())
    }

    fn validate_chain(&mut self, first: u32) -> Result<(), Fat32Error> {
        self.validate_cluster(first)?;
        let mut cluster = first;
        let mut steps = 0u64;
        loop {
            if steps >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            steps += 1;
            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC {
                return Ok(());
            }
            if !self.is_valid_cluster(next) {
                return Err(Fat32Error::Corrupt);
            }
            cluster = next;
        }
    }

    fn required_clusters(&self, size: usize) -> Result<usize, Fat32Error> {
        if size == 0 {
            return Ok(0);
        }
        let cluster_bytes = self.cluster_bytes()? as u64;
        let required = (size as u64)
            .checked_add(cluster_bytes - 1)
            .ok_or(Fat32Error::NoSpace)?
            / cluster_bytes;
        if required > self.geometry.cluster_count() {
            return Err(Fat32Error::NoSpace);
        }
        usize::try_from(required).map_err(|_| Fat32Error::NoSpace)
    }

    fn cluster_bytes(&self) -> Result<usize, Fat32Error> {
        let bytes = self
            .geometry
            .sectors_per_cluster()
            .checked_mul(SECTOR_SIZE as u64)
            .ok_or(Fat32Error::Corrupt)?;
        usize::try_from(bytes).map_err(|_| Fat32Error::Corrupt)
    }

    /// Allocates forwards, linking each new cluster after its predecessor.
    fn allocate_chain(&mut self, count: usize) -> Result<Allocation, Fat32Error> {
        if count as u64 > self.geometry.cluster_count() {
            return Err(Fat32Error::NoSpace);
        }
        if count == 0 {
            return Ok(Allocation { first: 0, last: 0, count: 0 });
        }
        self.flush_if_dirty()?;
        let generation = self.fat_generation;
        let mut first = 0u32;
        let mut previous = 0u32;
        for _ in 0..count {
            let candidate = match self.find_free_cluster() {
                Ok(candidate) => candidate,
                Err(error) => return Err(self.allocation_error(first, error, generation)),
            };
            let result = self.set_fat_entry(candidate, 0, FAT32_EOC).and_then(|()| {
                if previous == 0 {
                    Ok(())
                } else {
                    self.set_fat_entry(previous, FAT32_EOC, candidate)
                }
            });
            if let Err(failure) = result {
                return Err(self.allocation_error(first, failure.error, generation));
            }
            if first == 0 {
                first = candidate;
            }
            previous = candidate;
            self.note_allocation(candidate);
        }
        Ok(Allocation { first, last: previous, count })
    }

    fn allocation_error(&mut self, first: u32, error: Fat32Error, generation: u64) -> Fat32Error {
        let may_have_written = self.fat_generation != generation;
        if self.reload_fat().is_err() {
            return Fat32Error::RollbackFailed;
        }
        if !may_have_written {
            return error;
        }
        match self.free_chain(first) {
            Ok(()) => error,
            Err(_) => Fat32Error::RollbackFailed,
        }
    }

    fn find_free_cluster(&mut self) -> Result<u32, Fat32Error> {
        let max = self.allocation_end.map_or(self.max_cluster()?, |end| end);
        let end = max.checked_add(1).ok_or(Fat32Error::Corrupt)?;
        let mut start = self.next_free_cluster.max(2);
        if start > end {
            start = end;
        }
        if let Some(cluster) = self.find_free_in_range(start, end)? {
            return Ok(cluster);
        }
        if start > 2 {
            if let Some(cluster) = self.find_free_in_range(2, start)? {
                return Ok(cluster);
            }
        }
        Err(Fat32Error::NoSpace)
    }

    fn find_free_in_range(&mut self, start: u32, end: u32) -> Result<Option<u32>, Fat32Error> {
        let mut cluster = start;
        while cluster < end {
            if self.cluster_is_free(cluster)? {
                return Ok(Some(cluster));
            }
            cluster = cluster.checked_add(1).ok_or(Fat32Error::Corrupt)?;
        }
        Ok(None)
    }

    fn cluster_is_free(&mut self, cluster: u32) -> Result<bool, Fat32Error> {
        Ok(self.next_cluster(cluster)? == 0)
    }

    fn note_allocation(&mut self, last: u32) {
        let max = self
            .geometry
            .cluster_count()
            .checked_add(1)
            .and_then(|value| u32::try_from(value).ok());
        self.next_free_cluster = match (last.checked_add(1), max) {
            (Some(next), Some(max)) if next <= max => next,
            _ => 2,
        };
    }

    fn fat_location(&self, cluster: u32) -> Result<(u64, usize), Fat32Error> {
        self.validate_cluster(cluster)?;
        let offset = (cluster as u64).checked_mul(4).ok_or(Fat32Error::Corrupt)?;
        let index = offset / SECTOR_SIZE as u64;
        if index >= self.geometry.fat_size_sectors() {
            return Err(Fat32Error::Corrupt);
        }
        Ok((index, (offset % SECTOR_SIZE as u64) as usize))
    }

    fn set_fat_entry(
        &mut self,
        cluster: u32,
        expected: u32,
        value: u32,
    ) -> Result<(), FatWriteError> {
        let (index, offset) = self.fat_location(cluster).map_err(FatWriteError::before)?;
        self.load_fat_sector(index)?;
        let old = u32_at(&self.fat.bytes, offset);
        if old & FAT32_ENTRY_MASK != expected {
            return Err(FatWriteError::before(Fat32Error::Corrupt));
        }
        let new = (old & 0xf000_0000) | (value & FAT32_ENTRY_MASK);
        if old & FAT32_ENTRY_MASK == 0 && new & FAT32_ENTRY_MASK != 0 {
            self.fat.free_delta -= 1;
        } else if old & FAT32_ENTRY_MASK != 0 && new & FAT32_ENTRY_MASK == 0 {
            self.fat.free_delta += 1;
        }
        self.fat.bytes[offset..offset + 4].copy_from_slice(&new.to_le_bytes());
        self.fat.dirty = true;
        Ok(())
    }

    fn load_fat_sector(&mut self, index: u64) -> Result<(), FatWriteError> {
        if self.fat.index == index {
            return Ok(());
        }
        if self.fat.dirty {
            self.write_fat_sector()?;
        }
        let lba = self
            .fat_lba(self.geometry.active_fat(), index)
            .map_err(FatWriteError::before)?;
        self.fat.dirty = false;
        self.fat.free_delta = 0;
        let mut bytes = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(lba, &mut bytes)
            .map_err(|error| FatWriteError::before(Fat32Error::Device(error)))?;
        self.fat = FatSector {
            index,
            bytes,
            dirty: false,
            free_delta: 0,
        };
        Ok(())
    }

    fn reload_fat(&mut self) -> Result<(), Fat32Error> {
        let index = self.fat.index;
        self.fat.dirty = false;
        self.fat.free_delta = 0;
        if index == u64::MAX {
            return Err(Fat32Error::Corrupt);
        }
        let lba = self.fat_lba(self.geometry.active_fat(), index)?;
        let mut bytes = [0u8; SECTOR_SIZE];
        self.device
            .read_sector(lba, &mut bytes)
            .map_err(Fat32Error::Device)?;
        self.fat = FatSector {
            index,
            bytes,
            dirty: false,
            free_delta: 0,
        };
        Ok(())
    }

    fn write_fat_sector(&mut self) -> Result<(), FatWriteError> {
        if !self.fat.dirty {
            return Ok(());
        }
        self.fat_generation = self.fat_generation.wrapping_add(1);
        match self.write_fat_sector_data() {
            Ok(()) => {
                self.fat.dirty = false;
                if let (Some(free), delta) = (self.free_clusters, self.fat.free_delta) {
                    if delta != 0 {
                        let count = i64::from(free) + i64::from(delta);
                        self.free_clusters = Some(count.clamp(0, i64::from(u32::MAX)) as u32);
                        self.fsinfo_dirty = true;
                    }
                }
                self.fat.free_delta = 0;
                Ok(())
            }
            Err(error) => {
                self.fat.dirty = false;
                if self.reload_fat().is_err() {
                    Err(FatWriteError::during(Fat32Error::RollbackFailed))
                } else {
                    Err(FatWriteError::during(error))
                }
            }
        }
    }

    fn write_fat_sector_data(&mut self) -> Result<(), Fat32Error> {
        let index = self.fat.index;
        let (first_fat, end_fat) = self.fat_write_range()?;
        for fat in first_fat..end_fat {
            let lba = self.fat_lba(fat, index)?;
            let sector = self.fat.bytes;
            self.write_device(lba, &sector)
                .map_err(Fat32Error::Device)?;
        }
        Ok(())
    }

    fn free_chain(&mut self, first: u32) -> Result<(), Fat32Error> {
        if first == 0 {
            return Ok(());
        }
        let mut cluster = first;
        let mut steps = 0u64;
        loop {
            if steps >= self.geometry.cluster_count() {
                return Err(Fat32Error::Corrupt);
            }
            steps += 1;
            self.validate_cluster(cluster)?;
            let next = self.next_cluster(cluster)?;
            if next == 0 {
                // A half-written rollback chain can already end in a free entry.
                return self.write_fat_sector().map_err(|failure| failure.error);
            }
            if next < FAT32_EOC && !self.is_valid_cluster(next) {
                return Err(Fat32Error::Corrupt);
            }
            if let Err(failure) = self.set_fat_entry(cluster, next, 0) {
                if self.reload_fat().is_err() {
                    return Err(Fat32Error::RollbackFailed);
                }
                return Err(failure.error);
            }
            if next >= FAT32_EOC {
                return self.write_fat_sector().map_err(|failure| failure.error);
            }
            cluster = next;
        }
    }

    fn fat_write_range(&self) -> Result<(u64, u64), Fat32Error> {
        if self.geometry.fat_mirror() {
            Ok((0, self.geometry.fat_count()))
        } else {
            let active = self.geometry.active_fat();
            let end = active.checked_add(1).ok_or(Fat32Error::Corrupt)?;
            if end > self.geometry.fat_count() {
                return Err(Fat32Error::Corrupt);
            }
            Ok((active, end))
        }
    }

    fn fat_lba(&self, fat: u64, fat_sector: u64) -> Result<u64, Fat32Error> {
        let relative = self
            .geometry
            .fat_start_lba()
            .checked_add(
                fat.checked_mul(self.geometry.fat_size_sectors())
                    .ok_or(Fat32Error::Corrupt)?,
            )
            .and_then(|value| value.checked_add(fat_sector))
            .ok_or(Fat32Error::Corrupt)?;
        if relative >= self.geometry.data_start_lba() || relative >= self.geometry.volume_end_lba()
        {
            return Err(Fat32Error::Corrupt);
        }
        self.geometry
            .partition()
            .absolute_offset(relative)
            .map_err(Fat32Error::Partition)
    }

    fn next_cluster(&mut self, cluster: u32) -> Result<u32, Fat32Error> {
        let (index, offset) = self.fat_location(cluster)?;
        self.load_fat_sector(index)
            .map_err(|failure| failure.error)?;
        Ok(u32_at(&self.fat.bytes, offset) & FAT32_ENTRY_MASK)
    }

    fn validate_cluster(&self, cluster: u32) -> Result<(), Fat32Error> {
        if self.is_valid_cluster(cluster) {
            Ok(())
        } else {
            Err(Fat32Error::Corrupt)
        }
    }

    fn is_valid_cluster(&self, cluster: u32) -> bool {
        cluster >= 2
            && self
                .geometry
                .cluster_count()
                .checked_add(1)
                .map(|max| cluster as u64 <= max)
                .unwrap_or(false)
    }

    fn max_cluster(&self) -> Result<u32, Fat32Error> {
        let max = self
            .geometry
            .cluster_count()
            .checked_add(1)
            .ok_or(Fat32Error::Corrupt)?;
        u32::try_from(max).map_err(|_| Fat32Error::Corrupt)
    }

    fn cluster_lba(&self, cluster: u32, sector_index: u64) -> Result<u64, Fat32Error> {
        self.validate_cluster(cluster)?;
        if sector_index >= self.geometry.sectors_per_cluster() {
            return Err(Fat32Error::Corrupt);
        }
        let cluster_offset = (cluster as u64 - 2)
            .checked_mul(self.geometry.sectors_per_cluster())
            .ok_or(Fat32Error::Corrupt)?;
        let relative = self
            .geometry
            .data_start_lba()
            .checked_add(cluster_offset)
            .and_then(|value| value.checked_add(sector_index))
            .ok_or(Fat32Error::Corrupt)?;
        if relative >= self.geometry.volume_end_lba() {
            return Err(Fat32Error::Corrupt);
        }
        self.geometry
            .partition()
            .absolute_offset(relative)
            .map_err(Fat32Error::Partition)
    }

    /// Copies old bytes and appends new bytes into a newly allocated chain.
    fn stage_file_data(
        &mut self,
        old_first: u32,
        old_size: usize,
        new_first: u32,
        input: &[u8],
        expected_clusters: usize,
        new_size: usize,
    ) -> Result<(), Fat32Error> {
        if new_size == 0 {
            return Ok(());
        }
        let mut destination = (new_first, 0u64);
        let mut source = (old_first, 0u64);
        let mut logical = 0usize;
        while logical < new_size {
            let count = core::cmp::min(new_size - logical, SECTOR_SIZE);
            let input_offset = logical.saturating_sub(old_size);
            if logical >= old_size && count == SECTOR_SIZE && !input.is_empty() {
                let maximum = ((new_size - logical) / SECTOR_SIZE).min(MAX_RUN_SECTORS);
                let run = self.file_run(destination.0, destination.1, maximum)?;
                let bytes = run.sectors * SECTOR_SIZE;
                self.found = None;
                self.device
                    .write_sectors(run.lba, &input[input_offset..input_offset + bytes])
                    .map_err(Fat32Error::Device)?;
                logical += bytes;
                if logical < new_size {
                    destination = run.next.ok_or(Fat32Error::Corrupt)?;
                }
                continue;
            }

            let old_count = if logical < old_size {
                core::cmp::min(count, old_size - logical)
            } else {
                0
            };
            let input_count = count - old_count;
            let mut sector = [0u8; SECTOR_SIZE];
            if old_count != 0 {
                let (source_cluster, source_sector) = source;
                let lba = self.cluster_lba(source_cluster, source_sector)?;
                let mut source_bytes = [0u8; SECTOR_SIZE];
                self.device
                    .read_sector(lba, &mut source_bytes)
                    .map_err(Fat32Error::Device)?;
                sector[..old_count].copy_from_slice(&source_bytes[..old_count]);
            }
            if input_count != 0 && !input.is_empty() {
                sector[old_count..count]
                    .copy_from_slice(&input[input_offset..input_offset + input_count]);
            }
            let lba = self.cluster_lba(destination.0, destination.1)?;
            self.write_device(lba, &sector)
                .map_err(Fat32Error::Device)?;
            logical += count;
            if logical < old_size && logical < new_size {
                let (source_cluster, source_sector) = source;
                source = self
                    .advance_position(source_cluster, source_sector)?
                    .ok_or(Fat32Error::Corrupt)?;
            }
            if logical < new_size {
                destination = self
                    .advance_position(destination.0, destination.1)?
                    .ok_or(Fat32Error::Corrupt)?;
            }
        }
        if self.required_clusters(new_size)? != expected_clusters {
            return Err(Fat32Error::Corrupt);
        }
        Ok(())
    }
}

impl<B: BlockDevice> ReadOnlyFileSystem for Fat32<B> {
    type Entry = DirectoryEntryInfo;

    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<usize, FileError> {
        Fat32::read_file(self, path, output)
    }

    fn list(&mut self, path: &str, output: &mut [Self::Entry]) -> Result<usize, FileError> {
        Fat32::list_directory(self, path, output)
    }
}

impl<B: BlockDevice> WritableFileSystem for Fat32<B> {
    type Error = Fat32Error;

    fn append_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), Self::Error> {
        Fat32::append_file(self, path, bytes)
    }
}

impl<B: BlockDevice> FileSystem for Fat32<B> {
    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        self.visit_directory(path, &mut |info| {
            let name = &info.name[..info.name_len];
            if name != b"." && name != b".." {
                entry(
                    name,
                    info.attributes & ATTR_DIRECTORY != 0,
                    u64::from(info.file_size),
                    info.modified_time,
                );
            }
        })
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        Fat32::folder_read(self, path, cursor, &mut |info| {
            entry(
                &info.name[..info.name_len],
                info.attributes & ATTR_DIRECTORY != 0,
                u64::from(info.file_size),
                info.modified_time,
            )
        })
        .map_err(FileError::from)
    }

    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        self.visit_directory(path, &mut |info| {
            let name = &info.name[..info.name_len];
            if name != b"." && name != b".." {
                entry(name, info.attributes & ATTR_DIRECTORY != 0);
            }
        })
        .is_ok()
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.read_file(path, output).ok()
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
        self.read_file_range(path, offset, output)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        Fat32::file_size(self, path)
            .map(Some)
            .map_err(FileError::from)
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        if matches!(path, "" | "/") {
            return Some(0);
        }
        let path = path.strip_suffix('/').unwrap_or(path);
        let path = file_path(path).ok()?;
        let (parent, component) = split_parent(path).ok()?;
        let directory = self.find_directory(parent).ok()?;
        Some(self.find_entry(directory, component).ok()?.modified_time)
    }

    fn set_time(&mut self, time: u64) {
        self.timestamp = time;
        self.folder_cache = None;
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.write_file(path, input).is_ok()
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        self.append_file(path, input).is_ok()
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        Fat32::write_at(self, path, offset, input).is_ok()
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        let entry = self.look_up(path).ok()?;
        Some(entry.directory_lba.wrapping_mul(SECTOR_SIZE as u64) + entry.directory_offset as u64)
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.file_exists(path)
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        let path = directory_path(path)?;
        match self.find_directory(path) {
            Ok(_) => Ok(true),
            Err(Fat32Error::File(FileError::NotFound)) => Ok(false),
            Err(error) => Err(FileError::from(error)),
        }
    }

    fn delete(&mut self, path: &str) -> bool {
        self.delete_file(path).is_ok()
    }

    fn create_directory(&mut self, path: &str) -> bool {
        Fat32::create_directory(self, path).is_ok()
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        Fat32::rename(self, from, to).is_ok()
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        Fat32::set_length(self, path, length).is_ok()
    }
}

fn valid_alias_byte(byte: u8) -> bool {
    byte >= 0x21
        && byte <= 0x7e
        && !matches!(
            byte,
            b'"' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'<' | b'=' | b'>' | b'?'
                | b'[' | b'\\' | b']' | b'|' | b'~'
        )
}

fn split_parent(path: &str) -> Result<(&str, &str), Fat32Error> {
    let path = file_path(path).map_err(Fat32Error::File)?;
    let (parent, component) = match path.rfind('/') {
        Some(index) => (&path[..index], &path[index + 1..]),
        None => ("", path),
    };
    if component.is_empty() || component == "." || component == ".." {
        return Err(Fat32Error::File(FileError::InvalidPath));
    }
    Ok((parent, component))
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}
