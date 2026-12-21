pub use super::lfn::DirectoryEntryInfo;
use super::lfn::{entry_matches, short_name, DirectoryDecoder};
use crate::drivers::block::BlockDevice;
use mantos_core::files::{directory_path, file_path, FileError, ReadOnlyFileSystem};

const SECTOR_SIZE: usize = 512;
const MBR_PARTITION_TABLE: usize = 446;
const PARTITION_ENTRY_SIZE: usize = 16;
const FAT32_EOC: u32 = 0x0fff_fff8;
const FAT32_MAX_CLUSTER: u64 = 0x0fff_ffef;
const ATTR_DIRECTORY: u8 = 0x10;

pub struct Fat32<B: BlockDevice> {
    device: B,
    sectors_per_cluster: u64,
    fat_start_lba: u64,
    data_start_lba: u64,
    volume_end_lba: u64,
    fat_size_sectors: u64,
    fat_count: u64,
    active_fat: u64,
    fat_mirror: bool,
    cluster_count: u64,
    root_cluster: u32,
    next_free_cluster: u32,
}

struct Bpb {
    sectors_per_cluster: u64,
    fat_start_lba: u64,
    data_start_lba: u64,
    volume_end_lba: u64,
    fat_size_sectors: u64,
    fat_count: u64,
    active_fat: u64,
    fat_mirror: bool,
    cluster_count: u64,
    root_cluster: u32,
}

#[derive(Clone, Copy)]
struct DirectoryEntry {
    attributes: u8,
    first_cluster: u32,
    file_size: u32,
    directory_lba: u64,
    directory_offset: usize,
}

impl<B: BlockDevice> Fat32<B> {
    pub fn mount(mut device: B) -> Option<Self> {
        let mut sector = [0u8; SECTOR_SIZE];
        if !device.read_sector(0, &mut sector) || sector[510] != 0x55 || sector[511] != 0xaa {
            return None;
        }

        for index in 0..4 {
            let offset = MBR_PARTITION_TABLE + index * PARTITION_ENTRY_SIZE;
            let entry = &sector[offset..offset + PARTITION_ENTRY_SIZE];
            let partition_type = entry[4];
            if partition_type != 0x0b && partition_type != 0x0c {
                continue;
            }
            if entry[0] != 0x00 && entry[0] != 0x80 {
                continue;
            }

            let partition_lba = u32_at(entry, 8) as u64;
            let partition_sectors = u32_at(entry, 12) as u64;
            if partition_lba == 0 || partition_sectors == 0 {
                continue;
            }
            let partition_end = match partition_lba.checked_add(partition_sectors) {
                Some(end) => end,
                None => continue,
            };

            if let Some(bpb) =
                Self::read_bpb(&mut device, partition_lba, partition_sectors, partition_end)
            {
                return Some(Self {
                    device,
                    sectors_per_cluster: bpb.sectors_per_cluster,
                    fat_start_lba: bpb.fat_start_lba,
                    data_start_lba: bpb.data_start_lba,
                    volume_end_lba: bpb.volume_end_lba,
                    fat_size_sectors: bpb.fat_size_sectors,
                    fat_count: bpb.fat_count,
                    active_fat: bpb.active_fat,
                    fat_mirror: bpb.fat_mirror,
                    cluster_count: bpb.cluster_count,
                    root_cluster: bpb.root_cluster,
                    next_free_cluster: 2,
                });
            }
        }

        None
    }

    pub fn read_file(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.read_result(path, output).ok()
    }

    fn read_result(&mut self, path: &str, output: &mut [u8]) -> Result<usize, FileError> {
        let path = file_path(path)?;

        let mut directory_cluster = self.root_cluster;
        let mut components = path.split('/').peekable();
        while let Some(component) = components.next() {
            let entry = self
                .find_entry(directory_cluster, component)
                .ok_or(FileError::NotFound)?;
            let is_last = components.peek().is_none();

            if is_last {
                if entry.attributes & ATTR_DIRECTORY != 0 {
                    return Err(FileError::IsDirectory);
                }
                if entry.file_size as u64 > output.len() as u64 {
                    return Err(FileError::BufferTooSmall);
                }
                return self.read_file_data(entry, output).ok_or(FileError::Io);
            }

            if entry.attributes & ATTR_DIRECTORY == 0 {
                return Err(FileError::NotDirectory);
            }
            directory_cluster = entry.first_cluster;
        }
        Err(FileError::InvalidPath)
    }

    pub fn list_directory(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Option<usize> {
        self.list_result(path, output).ok()
    }

    fn list_result(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Result<usize, FileError> {
        let path = directory_path(path)?;
        let mut directory_cluster = self.root_cluster;
        if !path.is_empty() {
            let mut components = path.split('/').peekable();
            while let Some(component) = components.next() {
                let entry = self
                    .find_entry(directory_cluster, component)
                    .ok_or(FileError::NotFound)?;
                if entry.attributes & ATTR_DIRECTORY == 0 {
                    return Err(FileError::NotDirectory);
                }
                directory_cluster = entry.first_cluster;
            }
        }

        self.validate_chain(directory_cluster)
            .ok_or(FileError::Corrupt)?;
        let mut decoder = DirectoryDecoder::new();
        let mut cluster = directory_cluster;
        let mut chain_length = 0u64;
        let mut count = 0usize;
        loop {
            if chain_length >= self.cluster_count {
                return Err(FileError::Corrupt);
            }
            chain_length += 1;
            self.validate_cluster(cluster).ok_or(FileError::Corrupt)?;

            for sector_index in 0..self.sectors_per_cluster {
                let lba = self.cluster_lba(cluster, sector_index).ok_or(FileError::Corrupt)?;
                let mut sector = [0u8; SECTOR_SIZE];
                if !self.device.read_sector(lba, &mut sector) {
                    return Err(FileError::Io);
                }

                for entry_bytes in sector.chunks_exact(32) {
                    if entry_bytes[0] == 0x00 {
                        return Ok(count);
                    }
                    if let Some(info) = decoder.decode_entry(entry_bytes) {
                        if count >= output.len() {
                            return Err(FileError::OutputTooSmall);
                        }
                        output[count] = info;
                        count += 1;
                    }
                }
            }

            let next = self.next_cluster(cluster).ok_or(FileError::Corrupt)?;
            if next >= FAT32_EOC {
                return Ok(count);
            }
            if !self.is_valid_cluster(next) {
                return Err(FileError::Corrupt);
            }
            cluster = next;
        }
    }

    pub fn directory_exists(&mut self, path: &str) -> bool {
        let path_bytes = path.as_bytes();
        let mut position = 0usize;
        if path_bytes.first() == Some(&b'/') {
            position = 1;
        }
        if position == path_bytes.len() {
            return true;
        }

        let mut directory_cluster = self.root_cluster;
        loop {
            let component_start = position;
            while position < path_bytes.len() && path_bytes[position] != b'/' {
                position += 1;
            }
            if position == component_start {
                return false;
            }
            let entry = match self.find_entry(directory_cluster, &path[component_start..position]) {
                Some(entry) => entry,
                None => return false,
            };
            if position == path_bytes.len() {
                return entry.attributes & ATTR_DIRECTORY != 0;
            }
            if entry.attributes & ATTR_DIRECTORY == 0 {
                return false;
            }
            directory_cluster = entry.first_cluster;
            position += 1;
            if position == path_bytes.len() {
                return true;
            }
        }
    }

    pub fn file_exists(&mut self, path: &str) -> bool {
        let (parent, component) = match split_parent(path) {
            Some(parts) => parts,
            None => return false,
        };
        let directory = match self.find_directory(parent) {
            Some(directory) => directory,
            None => return false,
        };
        self.find_entry(directory, component)
            .map(|entry| entry.attributes & ATTR_DIRECTORY == 0)
            .unwrap_or(false)
    }

    pub fn write_file(&mut self, path: &str, input: &[u8]) -> bool {
        let (parent, component) = match split_parent(path) {
            Some(parts) => parts,
            None => return false,
        };
        let directory = match self.find_directory(parent) {
            Some(directory) => directory,
            None => return false,
        };

        if let Some(entry) = self.find_entry(directory, component) {
            if entry.attributes & ATTR_DIRECTORY != 0 {
                return false;
            }
            let old_first = entry.first_cluster;
            let (new_first, size) = match self.write_new_data(input) {
                Some(data) => data,
                None => return false,
            };
            if !self.update_directory_entry(&entry, new_first, size) {
                let _ = self.free_chain(new_first);
                return false;
            }
            if old_first != 0 && self.free_chain(old_first).is_none() {
                let _ = self.free_chain(old_first);
            }
            return true;
        }

        let short_name = match short_name(component) {
            Some(name) => name,
            None => return false,
        };
        let slot = match self.find_free_directory_slot(directory) {
            Some(slot) => slot,
            None => return false,
        };
        let (new_first, size) = match self.write_new_data(input) {
            Some(data) => data,
            None => return false,
        };
        if !self.write_new_directory_entry(slot, short_name, new_first, size) {
            let _ = self.free_chain(new_first);
            return false;
        }
        true
    }

    fn find_directory(&mut self, path: &str) -> Option<u32> {
        let path = path.strip_prefix('/').unwrap_or(path);
        if path.is_empty() {
            return Some(self.root_cluster);
        }
        let mut directory = self.root_cluster;
        for component in path.split('/') {
            if component.is_empty() || component == "." || component == ".." {
                return None;
            }
            let entry = self.find_entry(directory, component)?;
            if entry.attributes & ATTR_DIRECTORY == 0 {
                return None;
            }
            directory = entry.first_cluster;
        }
        Some(directory)
    }

    fn find_free_directory_slot(
        &mut self,
        directory: u32,
    ) -> Option<(u64, usize, bool, Option<u64>)> {
        self.validate_chain(directory)?;
        let mut cluster = directory;
        let mut chain_length = 0u64;
        loop {
            if chain_length >= self.cluster_count {
                return None;
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;
            for sector_index in 0..self.sectors_per_cluster {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                if !self.device.read_sector(lba, &mut sector) {
                    return None;
                }
                for (entry_index, entry) in sector.chunks_exact(32).enumerate() {
                    if entry[0] == 0xe5 {
                        return Some((lba, entry_index * 32, false, None));
                    }
                    if entry[0] == 0x00 {
                        let next_lba = if entry_index + 1 < SECTOR_SIZE / 32 {
                            Some(lba)
                        } else if sector_index + 1 < self.sectors_per_cluster {
                            self.cluster_lba(cluster, sector_index + 1)
                        } else {
                            let next = self.next_cluster(cluster)?;
                            if next >= FAT32_EOC || !self.is_valid_cluster(next) {
                                None
                            } else {
                                self.cluster_lba(next, 0)
                            }
                        };
                        return Some((lba, entry_index * 32, true, next_lba));
                    }
                }
            }
            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC {
                return None;
            }
            if !self.is_valid_cluster(next) {
                return None;
            }
            cluster = next;
        }
    }

    fn write_new_directory_entry(
        &mut self,
        slot: (u64, usize, bool, Option<u64>),
        name: [u8; 11],
        first_cluster: u32,
        size: u32,
    ) -> bool {
        let (lba, offset, end_of_directory, next_lba) = slot;
        let mut sector = [0u8; SECTOR_SIZE];
        if !self.device.read_sector(lba, &mut sector) {
            return false;
        }
        let mut entry = [0u8; 32];
        entry[..11].copy_from_slice(&name);
        entry[11] = 0x20;
        entry[20..22].copy_from_slice(&((first_cluster >> 16) as u16).to_le_bytes());
        entry[26..28].copy_from_slice(&(first_cluster as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&size.to_le_bytes());
        sector[offset..offset + 32].copy_from_slice(&entry);
        if end_of_directory {
            let Some(next_lba) = next_lba else {
                return self.device.write_sector(lba, &sector);
            };
            if next_lba == lba {
                if offset + 64 > SECTOR_SIZE {
                    return false;
                }
                sector[offset + 32..offset + 64].fill(0);
            } else {
                let mut next_sector = [0u8; SECTOR_SIZE];
                if !self.device.read_sector(next_lba, &mut next_sector) {
                    return false;
                }
                next_sector[..32].fill(0);
                if !self.device.write_sector(next_lba, &next_sector) {
                    return false;
                }
            }
        }
        self.device.write_sector(lba, &sector)
    }

    fn update_directory_entry(
        &mut self,
        entry: &DirectoryEntry,
        first_cluster: u32,
        size: u32,
    ) -> bool {
        let mut sector = [0u8; SECTOR_SIZE];
        if !self.device.read_sector(entry.directory_lba, &mut sector) {
            return false;
        }
        let offset = entry.directory_offset;
        sector[offset + 20..offset + 22]
            .copy_from_slice(&((first_cluster >> 16) as u16).to_le_bytes());
        sector[offset + 26..offset + 28]
            .copy_from_slice(&(first_cluster as u16).to_le_bytes());
        sector[offset + 28..offset + 32].copy_from_slice(&size.to_le_bytes());
        self.device.write_sector(entry.directory_lba, &sector)
    }

    fn write_new_data(&mut self, input: &[u8]) -> Option<(u32, u32)> {
        let size = u32::try_from(input.len()).ok()?;
        if input.is_empty() {
            return Some((0, 0));
        }
        let cluster_bytes = self.sectors_per_cluster.checked_mul(SECTOR_SIZE as u64)? as usize;
        let required = input
            .len()
            .checked_add(cluster_bytes - 1)?
            / cluster_bytes;
        let first = self.allocate_chain(required)?;
        if self.write_chain_data(first, input).is_none() {
            return None;
        }
        Some((first, size))
    }

    fn allocate_chain(&mut self, count: usize) -> Option<u32> {
        let mut first = 0;
        let mut previous = 0;
        for _ in 0..count {
            let cluster = match self.allocate_cluster() {
                Some(cluster) => cluster,
                None => {
                    if first != 0 {
                        let _ = self.free_chain(first);
                    }
                    return None;
                }
            };
            if first == 0 {
                first = cluster;
            } else if self.set_cluster(previous, cluster).is_none() {
                let _ = self.set_cluster(cluster, 0);
                let _ = self.free_chain(first);
                return None;
            }
            previous = cluster;
        }
        Some(first)
    }

    fn allocate_cluster(&mut self) -> Option<u32> {
        let max_cluster = self.cluster_count as u32 + 1;
        let start = self.next_free_cluster.max(2);
        for cluster in start..=max_cluster {
            if self.next_cluster(cluster)? == 0 {
                self.set_cluster(cluster, FAT32_EOC)?;
                self.next_free_cluster = cluster + 1;
                return Some(cluster);
            }
        }
        for cluster in 2..start {
            if self.next_cluster(cluster)? == 0 {
                self.set_cluster(cluster, FAT32_EOC)?;
                self.next_free_cluster = cluster + 1;
                return Some(cluster);
            }
        }
        None
    }

    fn set_cluster(&mut self, cluster: u32, value: u32) -> Option<()> {
        self.validate_cluster(cluster)?;
        let fat_offset = (cluster as u64).checked_mul(4)?;
        let fat_sector = fat_offset / SECTOR_SIZE as u64;
        let offset = (fat_offset % SECTOR_SIZE as u64) as usize;
        if fat_sector >= self.fat_size_sectors {
            return None;
        }
        let fat_base = self.fat_start_lba.checked_sub(
            self.active_fat.checked_mul(self.fat_size_sectors)?,
        )?;
        let first_fat = if self.fat_mirror { 0 } else { self.active_fat };
        let fat_end = if self.fat_mirror {
            self.fat_count
        } else {
            self.active_fat + 1
        };
        for fat_index in first_fat..fat_end {
            let fat_offset = fat_index
                .checked_mul(self.fat_size_sectors)?
                .checked_add(fat_sector)?;
            let lba = fat_base.checked_add(fat_offset)?;
            if lba >= self.data_start_lba || lba >= self.volume_end_lba {
                return None;
            }
            let mut sector = [0u8; SECTOR_SIZE];
            if !self.device.read_sector(lba, &mut sector) {
                return None;
            }
            let old = u32::from_le_bytes([
                sector[offset],
                sector[offset + 1],
                sector[offset + 2],
                sector[offset + 3],
            ]);
            let new = (old & 0xf000_0000) | (value & 0x0fff_ffff);
            sector[offset..offset + 4].copy_from_slice(&new.to_le_bytes());
            if !self.device.write_sector(lba, &sector) {
                return None;
            }
        }
        Some(())
    }

    fn free_chain(&mut self, first: u32) -> Option<()> {
        let mut cluster = first;
        let mut count = 0u64;
        loop {
            if cluster == 0 {
                return Some(());
            }
            self.validate_cluster(cluster)?;
            if count >= self.cluster_count {
                return None;
            }
            count += 1;
            let next = self.next_cluster(cluster)?;
            if next != 0 && next < FAT32_EOC && !self.is_valid_cluster(next) {
                return None;
            }
            self.set_cluster(cluster, 0)?;
            if next >= FAT32_EOC {
                return Some(());
            }
            cluster = next;
        }
    }

    fn write_chain_data(&mut self, first: u32, input: &[u8]) -> Option<()> {
        let result = (|| {
            let mut cluster = first;
            let mut written = 0usize;
            let mut chain_length = 0u64;
            while written < input.len() {
                if chain_length >= self.cluster_count {
                    return None;
                }
                chain_length += 1;
                self.validate_cluster(cluster)?;
                let sectors_in_cluster = self.sectors_per_cluster;
                for sector_index in 0..sectors_in_cluster {
                    let lba = self.cluster_lba(cluster, sector_index)?;
                    let mut sector = [0u8; SECTOR_SIZE];
                    if written < input.len() {
                        let count = core::cmp::min(SECTOR_SIZE, input.len() - written);
                        sector[..count].copy_from_slice(&input[written..written + count]);
                        written += count;
                    }
                    let last_sector = sector_index + 1 == sectors_in_cluster
                        || written == input.len();
                    if last_sector {
                        for following in sector_index + 1..sectors_in_cluster {
                            let following_lba = self.cluster_lba(cluster, following)?;
                            let zeros = [0u8; SECTOR_SIZE];
                            if !self.device.write_sector(following_lba, &zeros) {
                                return None;
                            }
                        }
                    }
                    if !self.device.write_sector(lba, &sector) {
                        return None;
                    }
                    if written == input.len() {
                        return Some(());
                    }
                }
                let next = self.next_cluster(cluster)?;
                if next >= FAT32_EOC || !self.is_valid_cluster(next) {
                    return None;
                }
                cluster = next;
            }
            Some(())
        })();
        if result.is_none() {
            let _ = self.free_chain(first);
        }
        result
    }

    fn read_bpb(
        device: &mut B,
        partition_lba: u64,
        partition_sectors: u64,
        partition_end: u64,
    ) -> Option<Bpb> {
        let mut sector = [0u8; SECTOR_SIZE];
        if !device.read_sector(partition_lba, &mut sector)
            || sector[510] != 0x55
            || sector[511] != 0xaa
        {
            return None;
        }

        let bytes_per_sector = u16_at(&sector, 11);
        let sectors_per_cluster = sector[13] as u64;
        let reserved_sectors = u16_at(&sector, 14) as u64;
        let fat_count = sector[16] as u64;
        let root_entry_count = u16_at(&sector, 17);
        let total_sectors_16 = u16_at(&sector, 19);
        let total_sectors_32 = u32_at(&sector, 32);
        let fat_size_16 = u16_at(&sector, 22);
        let fat_size_32 = u32_at(&sector, 36);
        let extended_flags = u16_at(&sector, 40);
        let fs_version = u16_at(&sector, 42);
        let root_cluster = u32_at(&sector, 44);

        if bytes_per_sector as usize != SECTOR_SIZE
            || sectors_per_cluster == 0
            || !sectors_per_cluster.is_power_of_two()
            || sectors_per_cluster > 128
            || reserved_sectors == 0
            || fat_count == 0
            || root_entry_count != 0
            || fat_size_16 != 0
            || fat_size_32 == 0
            || fs_version != 0
            || extended_flags & 0xff70 != 0
        {
            return None;
        }

        let total_sectors = match (total_sectors_16, total_sectors_32) {
            (0, 0) => return None,
            (total, 0) => total as u64,
            (0, total) => total as u64,
            (total_16, total_32) if total_16 as u32 == total_32 => total_32 as u64,
            _ => return None,
        };
        if total_sectors == 0 || total_sectors > partition_sectors {
            return None;
        }
        let volume_end_lba = partition_lba.checked_add(total_sectors)?;
        if volume_end_lba > partition_end {
            return None;
        }

        let fat_region_sectors = fat_count.checked_mul(fat_size_32 as u64)?;
        let overhead_sectors = reserved_sectors.checked_add(fat_region_sectors)?;
        if overhead_sectors >= total_sectors {
            return None;
        }

        let data_sectors = total_sectors - overhead_sectors;
        let cluster_count = data_sectors / sectors_per_cluster;
        if cluster_count == 0 {
            return None;
        }
        let max_cluster = cluster_count.checked_add(1)?;
        if max_cluster > FAT32_MAX_CLUSTER {
            return None;
        }

        let fat_entries = (fat_size_32 as u64).checked_mul(SECTOR_SIZE as u64 / 4)?;
        let required_fat_entries = max_cluster.checked_add(1)?;
        if fat_entries < required_fat_entries {
            return None;
        }

        let active_fat = if extended_flags & 0x80 != 0 {
            (extended_flags & 0x0f) as u64
        } else {
            0
        };
        if active_fat >= fat_count {
            return None;
        }

        let fat_start_lba = partition_lba.checked_add(reserved_sectors)?;
        let selected_fat_lba =
            fat_start_lba.checked_add(active_fat.checked_mul(fat_size_32 as u64)?)?;
        let data_start_lba = fat_start_lba.checked_add(fat_region_sectors)?;
        let selected_fat_end = selected_fat_lba.checked_add(fat_size_32 as u64)?;
        if selected_fat_end > data_start_lba || data_start_lba >= volume_end_lba {
            return None;
        }
        if root_cluster < 2 || root_cluster as u64 > max_cluster {
            return None;
        }

        Some(Bpb {
            sectors_per_cluster,
            fat_start_lba: selected_fat_lba,
            data_start_lba,
            volume_end_lba,
            fat_size_sectors: fat_size_32 as u64,
            fat_count,
            active_fat,
            fat_mirror: extended_flags & 0x80 == 0,
            cluster_count,
            root_cluster,
        })
    }

    fn find_entry(&mut self, directory_cluster: u32, component: &str) -> Option<DirectoryEntry> {
        if component.is_empty() {
            return None;
        }
        self.validate_chain(directory_cluster)?;
        let mut decoder = DirectoryDecoder::new();
        let mut cluster = directory_cluster;
        let mut chain_length = 0u64;

        loop {
            if chain_length >= self.cluster_count {
                return None;
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;

            for sector_index in 0..self.sectors_per_cluster {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                if !self.device.read_sector(lba, &mut sector) {
                    return None;
                }

                for (entry_index, entry_bytes) in sector.chunks_exact(32).enumerate() {
                    if entry_bytes[0] == 0x00 {
                        return None;
                    }
                    if let Some(info) = decoder.decode_entry(entry_bytes) {
                        if entry_matches(&info, component, &entry_bytes[..11]) {
                            return Some(DirectoryEntry {
                                attributes: info.attributes,
                                first_cluster: info.first_cluster,
                                file_size: info.file_size,
                                directory_lba: lba,
                                directory_offset: entry_index * 32,
                            });
                        }
                    }
                }
            }

            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC || !self.is_valid_cluster(next) {
                return None;
            }
            cluster = next;
        }
    }

    fn read_file_data(&mut self, entry: DirectoryEntry, output: &mut [u8]) -> Option<usize> {
        let file_size_u64 = entry.file_size as u64;
        if file_size_u64 > output.len() as u64 {
            return None;
        }
        let file_size = file_size_u64 as usize;
        if file_size == 0 {
            return Some(0);
        }
        self.validate_chain(entry.first_cluster)?;

        let mut cluster = entry.first_cluster;
        let mut written = 0usize;
        let mut chain_length = 0u64;

        while written < file_size {
            if chain_length >= self.cluster_count {
                return None;
            }
            chain_length += 1;
            self.validate_cluster(cluster)?;

            for sector_index in 0..self.sectors_per_cluster {
                let lba = self.cluster_lba(cluster, sector_index)?;
                let mut sector = [0u8; SECTOR_SIZE];
                if !self.device.read_sector(lba, &mut sector) {
                    return None;
                }

                let count = core::cmp::min(file_size - written, SECTOR_SIZE);
                output[written..written + count].copy_from_slice(&sector[..count]);
                written += count;
                if written == file_size {
                    return Some(written);
                }
            }

            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC || !self.is_valid_cluster(next) {
                return None;
            }
            cluster = next;
        }

        Some(written)
    }

    fn validate_chain(&mut self, first: u32) -> Option<()> {
        self.validate_cluster(first)?;
        let mut slow = first;
        let mut fast = first;
        let mut steps = 0u64;

        loop {
            if steps >= self.cluster_count {
                return None;
            }
            steps += 1;

            let slow_next = self.next_cluster(slow)?;
            if !self.is_valid_cluster(slow_next) {
                return if slow_next >= FAT32_EOC {
                    Some(())
                } else {
                    None
                };
            }
            slow = slow_next;

            let fast_next = self.next_cluster(fast)?;
            if !self.is_valid_cluster(fast_next) {
                return if fast_next >= FAT32_EOC {
                    Some(())
                } else {
                    None
                };
            }
            fast = fast_next;

            let fast_next_two = self.next_cluster(fast)?;
            if !self.is_valid_cluster(fast_next_two) {
                return if fast_next_two >= FAT32_EOC {
                    Some(())
                } else {
                    None
                };
            }
            fast = fast_next_two;

            if slow == fast {
                return None;
            }
        }
    }

    fn next_cluster(&mut self, cluster: u32) -> Option<u32> {
        self.validate_cluster(cluster)?;
        let fat_offset = (cluster as u64).checked_mul(4)?;
        let fat_sector = fat_offset / SECTOR_SIZE as u64;
        let offset = (fat_offset % SECTOR_SIZE as u64) as usize;
        if fat_sector >= self.fat_size_sectors {
            return None;
        }

        let lba = self.fat_start_lba.checked_add(fat_sector)?;
        if lba >= self.data_start_lba || lba >= self.volume_end_lba {
            return None;
        }
        let mut sector = [0u8; SECTOR_SIZE];
        if !self.device.read_sector(lba, &mut sector) {
            return None;
        }

        Some(
            u32::from_le_bytes([
                sector[offset],
                sector[offset + 1],
                sector[offset + 2],
                sector[offset + 3],
            ]) & 0x0fff_ffff,
        )
    }

    fn validate_cluster(&self, cluster: u32) -> Option<()> {
        if self.is_valid_cluster(cluster) {
            Some(())
        } else {
            None
        }
    }

    fn is_valid_cluster(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster as u64 <= self.cluster_count + 1
    }

    fn cluster_lba(&self, cluster: u32, sector_index: u64) -> Option<u64> {
        if !self.is_valid_cluster(cluster) || sector_index >= self.sectors_per_cluster {
            return None;
        }
        let cluster_offset = (cluster as u64 - 2).checked_mul(self.sectors_per_cluster)?;
        let lba = self
            .data_start_lba
            .checked_add(cluster_offset)?
            .checked_add(sector_index)?;
        if lba >= self.volume_end_lba {
            None
        } else {
            Some(lba)
        }
    }
}

impl<B: BlockDevice> ReadOnlyFileSystem for Fat32<B> {
    type Entry = DirectoryEntryInfo;

    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<usize, FileError> {
        self.read_result(path, output)
    }

    fn list(&mut self, path: &str, output: &mut [Self::Entry]) -> Result<usize, FileError> {
        self.list_result(path, output)
    }
}

fn split_parent(path: &str) -> Option<(&str, &str)> {
    let path = path.strip_prefix('/').unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    let (parent, component) = match path.rfind('/') {
        Some(index) => (&path[..index], &path[index + 1..]),
        None => ("", path),
    };
    if component.is_empty() || component == "." || component == ".." {
        return None;
    }
    Some((parent, component))
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    const SECTOR_COUNT: usize = 4096;
    const PARTITION_LBA: u64 = 2048;
    const PARTITION_SECTORS: u32 = 2048;
    const FAT_LBA: u64 = PARTITION_LBA + 1;
    const FAT2_LBA: u64 = FAT_LBA + 16;
    const DATA_LBA: u64 = PARTITION_LBA + 33;

    struct MockDisk {
        bytes: Vec<u8>,
        write_count: usize,
        fail_write_at: Option<usize>,
    }

    impl MockDisk {
        fn new() -> Self {
            let mut bytes = std::vec![0u8; SECTOR_COUNT * SECTOR_SIZE];
            bytes[510] = 0x55;
            bytes[511] = 0xaa;
            let partition = MBR_PARTITION_TABLE;
            bytes[partition + 4] = 0x0c;
            put32(&mut bytes, partition + 8, PARTITION_LBA as u32);
            put32(&mut bytes, partition + 12, PARTITION_SECTORS);

            let bpb = (PARTITION_LBA as usize) * SECTOR_SIZE;
            put16(&mut bytes, bpb + 11, 512);
            bytes[bpb + 13] = 1;
            put16(&mut bytes, bpb + 14, 1);
            bytes[bpb + 16] = 2;
            put32(&mut bytes, bpb + 32, PARTITION_SECTORS);
            put32(&mut bytes, bpb + 36, 16);
            put32(&mut bytes, bpb + 44, 2);
            bytes[bpb + 510] = 0x55;
            bytes[bpb + 511] = 0xaa;

            for fat_lba in [FAT_LBA, FAT2_LBA] {
                put32(&mut bytes, (fat_lba as usize) * SECTOR_SIZE + 2 * 4, FAT32_EOC);
                put32(&mut bytes, (fat_lba as usize) * SECTOR_SIZE + 3 * 4, FAT32_EOC);
            }
            let root = (DATA_LBA as usize) * SECTOR_SIZE;
            bytes[root..root + 11].copy_from_slice(b"HELLO   TXT");
            bytes[root + 11] = 0x20;
            put16(&mut bytes, root + 26, 3);
            put32(&mut bytes, root + 28, 5);
            let file = (DATA_LBA as usize + 1) * SECTOR_SIZE;
            bytes[file..file + 5].copy_from_slice(b"hello");
            Self {
                bytes,
                write_count: 0,
                fail_write_at: None,
            }
        }

        fn fat_entry(&self, cluster: u32) -> u32 {
            self.fat_entry_at(FAT_LBA, cluster)
        }

        fn fat_entry_at(&self, fat_lba: u64, cluster: u32) -> u32 {
            u32_at(&self.bytes, (fat_lba as usize) * SECTOR_SIZE + cluster as usize * 4)
                & 0x0fff_ffff
        }
    }

    impl BlockDevice for MockDisk {
        fn read_sector(&mut self, lba: u64, buffer: &mut [u8; 512]) -> bool {
            let start = lba as usize * SECTOR_SIZE;
            let end = match start.checked_add(SECTOR_SIZE) {
                Some(end) => end,
                None => return false,
            };
            if end > self.bytes.len() {
                return false;
            }
            buffer.copy_from_slice(&self.bytes[start..end]);
            true
        }

        fn write_sector(&mut self, lba: u64, buffer: &[u8; 512]) -> bool {
            self.write_count += 1;
            if self.fail_write_at == Some(self.write_count) {
                return false;
            }
            let start = lba as usize * SECTOR_SIZE;
            let end = match start.checked_add(SECTOR_SIZE) {
                Some(end) => end,
                None => return false,
            };
            if end > self.bytes.len() {
                return false;
            }
            self.bytes[start..end].copy_from_slice(buffer);
            true
        }
    }

    fn mounted() -> Fat32<MockDisk> {
        Fat32::mount(MockDisk::new()).unwrap()
    }

    fn read(fat: &mut Fat32<MockDisk>, path: &str) -> Vec<u8> {
        let mut output = [0u8; 2048];
        let length = fat.read_file(path, &mut output).unwrap();
        output[..length].to_vec()
    }

    #[test]
    fn shared_read_only_adapter_reports_results_and_errors() {
        let mut fat = mounted();
        let mut output = [0u8; 16];
        assert_eq!(ReadOnlyFileSystem::read(&mut fat, "/HELLO.TXT", &mut output), Ok(5));
        assert_eq!(&output[..5], b"hello");
        assert_eq!(
            ReadOnlyFileSystem::read(&mut fat, "/MISSING.TXT", &mut output),
            Err(FileError::NotFound)
        );
        assert_eq!(
            ReadOnlyFileSystem::read(&mut fat, "/../HELLO.TXT", &mut output),
            Err(FileError::InvalidPath)
        );
        assert_eq!(
            ReadOnlyFileSystem::read(&mut fat, "/HELLO.TXT", &mut output[..4]),
            Err(FileError::BufferTooSmall)
        );

        let mut entries = [DirectoryEntryInfo::EMPTY; 2];
        assert_eq!(ReadOnlyFileSystem::list(&mut fat, "/", &mut entries), Ok(1));
        assert_eq!(
            ReadOnlyFileSystem::list(&mut fat, "//", &mut entries),
            Err(FileError::InvalidPath)
        );
        assert_eq!(entries[0].name[..entries[0].name_len], *b"HELLO.TXT");
        assert_eq!(
            ReadOnlyFileSystem::list(&mut fat, "/", &mut entries[..0]),
            Err(FileError::OutputTooSmall)
        );
    }

    #[test]
    fn overwrites_and_shrinks_an_existing_file() {
        let mut fat = mounted();
        assert!(fat.write_file("/HELLO.TXT", b"abc"));
        assert_eq!(read(&mut fat, "/HELLO.TXT"), b"abc");
        assert_eq!(fat.device.fat_entry(3), 0);
        assert_eq!(fat.device.fat_entry(4), FAT32_EOC);
        assert_eq!(fat.device.fat_entry_at(FAT2_LBA, 3), 0);
        assert_eq!(fat.device.fat_entry_at(FAT2_LBA, 4), FAT32_EOC);
    }

    #[test]
    fn grows_a_file_across_clusters() {
        let mut fat = mounted();
        let input = std::vec![b'x'; 700];
        assert!(fat.write_file("/HELLO.TXT", &input));
        assert_eq!(read(&mut fat, "/HELLO.TXT"), input);
        assert_eq!(fat.device.fat_entry(4), 5);
        assert_eq!(fat.device.fat_entry(5), FAT32_EOC);
        assert_eq!(fat.device.fat_entry(3), 0);
    }

    #[test]
    fn creates_a_new_8_3_file() {
        let mut fat = mounted();
        assert!(fat.write_file("/notes.txt", b"new"));
        assert!(fat.file_exists("/notes.txt"));
        assert_eq!(read(&mut fat, "/notes.txt"), b"new");
        assert!(!fat.write_file("/missing/file.txt", b"no"));
        assert!(!fat.write_file("/long-file-name.txt", b"no"));
    }

    #[test]
    fn reuses_deleted_directory_slots() {
        let mut fat = mounted();
        let root = (DATA_LBA as usize) * SECTOR_SIZE;
        for index in 1..SECTOR_SIZE / 32 {
            fat.device.bytes[root + index * 32] = 0xe5;
        }
        assert!(fat.write_file("/notes.txt", b"new"));
        assert_eq!(read(&mut fat, "/notes.txt"), b"new");
        assert_eq!(fat.device.bytes[root + 32], b'n');
    }

    #[test]
    fn creates_a_file_in_the_final_directory_slot() {
        let mut fat = mounted();
        let root = (DATA_LBA as usize) * SECTOR_SIZE;
        for index in 1..SECTOR_SIZE / 32 - 1 {
            fat.device.bytes[root + index * 32] = b'A' + index as u8;
            fat.device.bytes[root + index * 32 + 11] = 0x20;
        }
        fat.device.bytes[root + (SECTOR_SIZE / 32 - 1) * 32] = 0;
        assert!(fat.write_file("/notes.txt", b"new"));
        assert_eq!(read(&mut fat, "/notes.txt"), b"new");
        assert_ne!(fat.device.bytes[root + SECTOR_SIZE - 32], 0);
    }

    #[test]
    fn updates_only_the_active_fat_when_mirroring_is_disabled() {
        let mut fat = mounted();
        let bpb = (PARTITION_LBA as usize) * SECTOR_SIZE;
        put16(&mut fat.device.bytes, bpb + 40, 0x81);
        let mut fat = Fat32::mount(fat.device).unwrap();
        assert!(fat.write_file("/HELLO.TXT", b"abc"));
        assert_eq!(fat.device.fat_entry_at(FAT2_LBA, 4), FAT32_EOC);
        assert_eq!(fat.device.fat_entry_at(FAT2_LBA, 3), 0);
        assert_eq!(fat.device.fat_entry_at(FAT_LBA, 4), 0);
        assert_eq!(fat.device.fat_entry_at(FAT_LBA, 3), FAT32_EOC);
    }

    #[test]
    fn rolls_back_allocated_clusters_when_linking_fails() {
        let mut fat = mounted();
        fat.device.fail_write_at = Some(5);
        let input = std::vec![b'x'; 700];
        assert!(!fat.write_file("/HELLO.TXT", &input));
        for cluster in [4, 5] {
            assert_eq!(fat.device.fat_entry(cluster), 0);
            assert_eq!(fat.device.fat_entry_at(FAT2_LBA, cluster), 0);
        }
        assert_eq!(fat.device.fat_entry(3), FAT32_EOC);
        assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    }

    #[test]
    fn overwrite_reports_success_after_committing_new_data() {
        let mut fat = mounted();
        fat.device.fail_write_at = Some(5);
        assert!(fat.write_file("/HELLO.TXT", b"abc"));
        assert_eq!(read(&mut fat, "/HELLO.TXT"), b"abc");
        assert_eq!(fat.device.fat_entry(3), 0);
        assert_eq!(fat.device.fat_entry(4), FAT32_EOC);
    }

    fn put16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}
