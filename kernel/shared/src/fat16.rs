//! Read-only FAT16. Sector 0 of the device is the boot sector of the volume, and
//! sectors have 512 bytes. Names match as in [`crate::fat32`].

use crate::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::files::{directory_path, file_path, FileError};
use crate::lfn::{entry_matches, DirectoryDecoder, DirectoryEntryInfo};

const ATTRIBUTE_DIRECTORY: u8 = 0x10;
const END_OF_CHAIN: u16 = 0xfff8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fat16Error {
    Device(BlockError),
    Corrupt(&'static str),
    File(FileError),
}

impl From<FileError> for Fat16Error {
    fn from(error: FileError) -> Self {
        Self::File(error)
    }
}

impl From<BlockError> for Fat16Error {
    fn from(error: BlockError) -> Self {
        Self::Device(error)
    }
}

/// The root directory has a fixed place, others are chains of clusters.
#[derive(Clone, Copy)]
enum Directory {
    Root,
    Chain(u16),
}

pub struct Fat16<B> {
    device: B,
    sectors_per_cluster: u64,
    fat_start: u64,
    root_start: u64,
    root_sectors: u64,
    data_start: u64,
    cluster_count: u32,
    /// The last FAT sector read, to walk chains.
    fat_lba: u64,
    fat: Sector,
}

impl<B: BlockDevice> Fat16<B> {
    pub fn mount(mut device: B) -> Result<Self, Fat16Error> {
        let mut boot = [0; SECTOR_SIZE];
        device.read_sector(0, &mut boot)?;
        let word = |offset| u64::from(u16::from_le_bytes([boot[offset], boot[offset + 1]]));
        let sectors_per_cluster = u64::from(boot[13]);
        let reserved = word(14);
        let fats = u64::from(boot[16]);
        let root_entries = word(17);
        let total = match word(19) {
            0 => u64::from(u32::from_le_bytes([boot[32], boot[33], boot[34], boot[35]])),
            total => total,
        };
        let fat_size = word(22);
        let root_sectors = (root_entries * 32).div_ceil(SECTOR_SIZE as u64);
        let data_start = reserved + fats * fat_size + root_sectors;
        if boot[510..512] != [0x55, 0xaa]
            || word(11) != SECTOR_SIZE as u64
            || !sectors_per_cluster.is_power_of_two()
            || reserved == 0
            || !(1..=2).contains(&fats)
            || root_entries == 0
            || data_start >= total
            || total > device.sector_count()
        {
            return Err(Fat16Error::Corrupt("boot sector"));
        }
        let cluster_count = (total - data_start) / sectors_per_cluster;
        if !(4085..65525).contains(&cluster_count)
            || fat_size * (SECTOR_SIZE as u64 / 2) < cluster_count + 2
        {
            return Err(Fat16Error::Corrupt("cluster count"));
        }
        Ok(Self {
            device,
            sectors_per_cluster,
            fat_start: reserved,
            root_start: reserved + fats * fat_size,
            root_sectors,
            data_start,
            cluster_count: cluster_count as u32,
            fat_lba: 0,
            fat: [0; SECTOR_SIZE],
        })
    }

    pub fn device_mut(&mut self) -> &mut B {
        &mut self.device
    }

    pub fn sectors_per_cluster(&self) -> u64 {
        self.sectors_per_cluster
    }

    pub fn cluster_count(&self) -> u32 {
        self.cluster_count
    }

    pub fn list_metadata(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), Fat16Error> {
        let directory = self.directory(path)?;
        self.scan(directory, &mut |info, _| {
            let name = &info.name[..info.name_len];
            if name != b"." && name != b".." {
                entry(
                    name,
                    info.attributes & ATTRIBUTE_DIRECTORY != 0,
                    u64::from(info.file_size),
                    info.modified_time,
                );
            }
            false
        })
    }

    pub fn list(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool),
    ) -> Result<(), Fat16Error> {
        self.list_metadata(path, &mut |name, is_dir, _, _| entry(name, is_dir))
    }

    pub fn file_time(&mut self, path: &str) -> Option<u64> {
        self.file(path).ok().map(|info| info.modified_time)
    }

    pub fn is_directory(&mut self, path: &str) -> bool {
        self.directory(path).is_ok()
    }

    pub fn is_file(&mut self, path: &str) -> bool {
        self.file(path).is_ok()
    }

    /// Reads a whole file.
    pub fn file_size(&mut self, path: &str) -> Result<u64, Fat16Error> {
        Ok(u64::from(self.file(path)?.file_size))
    }

    pub fn read(&mut self, path: &str, output: &mut [u8]) -> Result<usize, Fat16Error> {
        let file = self.file(path)?;
        let length = usize::try_from(file.file_size)
            .ok()
            .filter(|&length| length <= output.len())
            .ok_or(FileError::BufferTooSmall)?;
        self.read_data(&file, 0, &mut output[..length])
    }

    /// Reads from an offset until the output is full or the file ends.
    pub fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, Fat16Error> {
        let file = self.file(path)?;
        self.read_data(&file, offset, output)
    }

    /// Calls `run` with the first sector and the number of sectors of each cluster
    /// of a file, in order. Returns the size of the file.
    pub fn runs(&mut self, path: &str, run: &mut dyn FnMut(u64, u64)) -> Result<u64, Fat16Error> {
        let file = self.file(path)?;
        let size = u64::from(file.file_size);
        let cluster_bytes = self.sectors_per_cluster * SECTOR_SIZE as u64;
        let mut cluster = file.first_cluster as u16;
        for index in 0..size.div_ceil(cluster_bytes) {
            if index != 0 {
                cluster = self.next(cluster)?;
            }
            run(self.cluster_sector(cluster)?, self.sectors_per_cluster);
            // A free cluster has no entry.
            if self.fat_entry(cluster)? == 0 {
                return Err(Fat16Error::Corrupt("file uses a free cluster"));
            }
        }
        Ok(size)
    }

    fn read_data(
        &mut self,
        file: &DirectoryEntryInfo,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, Fat16Error> {
        let size = u64::from(file.file_size);
        let count = size.saturating_sub(offset).min(output.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        let cluster_bytes = self.sectors_per_cluster * SECTOR_SIZE as u64;
        let mut cluster = file.first_cluster as u16;
        for _ in 0..offset / cluster_bytes {
            cluster = self.next(cluster)?;
        }
        let mut done = 0;
        while done < count {
            let position = offset + done as u64;
            if done != 0 && position % cluster_bytes == 0 {
                cluster = self.next(cluster)?;
            }
            let start = (position % SECTOR_SIZE as u64) as usize;
            let part = (SECTOR_SIZE - start).min(count - done);
            let lba = self.cluster_sector(cluster)?
                + position % cluster_bytes / SECTOR_SIZE as u64;
            let mut sector = [0; SECTOR_SIZE];
            self.device.read_sector(lba, &mut sector)?;
            output[done..done + part].copy_from_slice(&sector[start..start + part]);
            done += part;
        }
        Ok(count)
    }

    fn directory(&mut self, path: &str) -> Result<Directory, Fat16Error> {
        self.directory_result(path).map_err(|error| match error {
            FileError::NotFound => Fat16Error::File(FileError::NotFound),
            FileError::InvalidPath => Fat16Error::File(FileError::InvalidPath),
            FileError::NotDirectory => Fat16Error::File(FileError::NotDirectory),
            FileError::Io => Fat16Error::File(FileError::Io),
            FileError::Corrupt => Fat16Error::Corrupt("directory"),
            _ => Fat16Error::File(error),
        })
    }

    fn directory_result(&mut self, path: &str) -> Result<Directory, FileError> {
        let path = directory_path(path)?;
        let mut directory = Directory::Root;
        if !path.is_empty() {
            for component in path.split('/') {
                let info = self
                    .find(directory, component)
                    .map_err(|error| match error {
                        Fat16Error::File(error) => error,
                        Fat16Error::Device(_) => FileError::Io,
                        Fat16Error::Corrupt(_) => FileError::Corrupt,
                    })?;
                if info.attributes & ATTRIBUTE_DIRECTORY == 0 {
                    return Err(FileError::NotDirectory);
                }
                directory = Directory::Chain(info.first_cluster as u16);
            }
        }
        Ok(directory)
    }

    pub(crate) fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match self.directory_result(path) {
            Ok(_) => Ok(true),
            Err(FileError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn file(&mut self, path: &str) -> Result<DirectoryEntryInfo, Fat16Error> {
        let path = file_path(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let directory = self.directory(parent)?;
        let info = self.find(directory, name)?;
        if info.attributes & ATTRIBUTE_DIRECTORY != 0 {
            return Err(FileError::IsDirectory.into());
        }
        Ok(info)
    }

    fn find(
        &mut self,
        directory: Directory,
        name: &str,
    ) -> Result<DirectoryEntryInfo, Fat16Error> {
        let mut found = None;
        self.scan(directory, &mut |info, short| {
            if entry_matches(info, name, short) {
                found = Some(*info);
            }
            found.is_some()
        })?;
        found.ok_or(FileError::NotFound.into())
    }

    /// Calls `visit` with each entry and its short name until it returns `true`
    /// or the directory ends.
    fn scan(
        &mut self,
        directory: Directory,
        visit: &mut dyn FnMut(&DirectoryEntryInfo, &[u8]) -> bool,
    ) -> Result<(), Fat16Error> {
        let mut decoder = DirectoryDecoder::new();
        let mut index = 0u64;
        let mut cluster = match directory {
            Directory::Root => 0,
            Directory::Chain(first) => first,
        };
        loop {
            let lba = match directory {
                Directory::Root if index == self.root_sectors => return Ok(()),
                Directory::Root => self.root_start + index,
                Directory::Chain(_) => {
                    if index != 0 && index % self.sectors_per_cluster == 0 {
                        if self.fat_entry(cluster)? >= END_OF_CHAIN {
                            return Ok(());
                        }
                        cluster = self.next(cluster)?;
                        if index / self.sectors_per_cluster >= u64::from(self.cluster_count) {
                            return Err(Fat16Error::Corrupt("endless cluster chain"));
                        }
                    }
                    self.cluster_sector(cluster)? + index % self.sectors_per_cluster
                }
            };
            let mut sector = [0; SECTOR_SIZE];
            self.device.read_sector(lba, &mut sector)?;
            for entry in sector.chunks_exact(32) {
                if entry[0] == 0 {
                    return Ok(());
                }
                if let Some(info) = decoder.decode_entry(entry) {
                    if visit(&info, &entry[..11]) {
                        return Ok(());
                    }
                }
            }
            index += 1;
        }
    }

    fn cluster_sector(&self, cluster: u16) -> Result<u64, Fat16Error> {
        let cluster = u32::from(cluster);
        if cluster < 2 || cluster - 2 >= self.cluster_count {
            return Err(Fat16Error::Corrupt("cluster number"));
        }
        Ok(self.data_start + u64::from(cluster - 2) * self.sectors_per_cluster)
    }

    fn fat_entry(&mut self, cluster: u16) -> Result<u16, Fat16Error> {
        self.cluster_sector(cluster)?;
        let lba = self.fat_start + u64::from(cluster) / (SECTOR_SIZE as u64 / 2);
        if lba != self.fat_lba {
            self.fat_lba = 0;
            self.device.read_sector(lba, &mut self.fat)?;
            self.fat_lba = lba;
        }
        let offset = usize::from(cluster) % (SECTOR_SIZE / 2) * 2;
        Ok(u16::from_le_bytes([self.fat[offset], self.fat[offset + 1]]))
    }

    /// The cluster after this one, which must exist.
    fn next(&mut self, cluster: u16) -> Result<u16, Fat16Error> {
        let next = self.fat_entry(cluster)?;
        self.cluster_sector(next)?;
        Ok(next)
    }
}
