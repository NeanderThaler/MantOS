use crate::drivers::block::BlockDevice;

const SECTOR_SIZE: usize = 512;
const MBR_PARTITION_TABLE: usize = 446;
const PARTITION_ENTRY_SIZE: usize = 16;
const FAT32_EOC: u32 = 0x0fff_fff8;
const FAT32_MAX_CLUSTER: u64 = 0x0fff_ffef;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_LONG_NAME: u8 = 0x0f;

pub struct Fat32<B: BlockDevice> {
    device: B,
    sectors_per_cluster: u64,
    fat_start_lba: u64,
    data_start_lba: u64,
    volume_end_lba: u64,
    fat_size_sectors: u64,
    cluster_count: u64,
    root_cluster: u32,
}

struct Bpb {
    sectors_per_cluster: u64,
    fat_start_lba: u64,
    data_start_lba: u64,
    volume_end_lba: u64,
    fat_size_sectors: u64,
    cluster_count: u64,
    root_cluster: u32,
}

#[derive(Clone, Copy)]
struct DirectoryEntry {
    attributes: u8,
    first_cluster: u32,
    file_size: u32,
}

#[derive(Clone, Copy)]
pub struct DirectoryEntryInfo {
    pub name: [u8; 11],
    pub attributes: u8,
    pub first_cluster: u32,
    pub file_size: u32,
}

impl DirectoryEntryInfo {
    pub const EMPTY: Self = Self {
        name: [0; 11],
        attributes: 0,
        first_cluster: 0,
        file_size: 0,
    };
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
                    cluster_count: bpb.cluster_count,
                    root_cluster: bpb.root_cluster,
                });
            }
        }

        None
    }

    pub fn read_file(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        let path_bytes = path.as_bytes();
        let mut position = 0;
        if path_bytes.first() == Some(&b'/') {
            position = 1;
        }
        if position == path_bytes.len() {
            return None;
        }

        let mut directory_cluster = self.root_cluster;
        loop {
            let component_start = position;
            while position < path_bytes.len() && path_bytes[position] != b'/' {
                position += 1;
            }
            if position == component_start {
                return None;
            }

            let component = &path[component_start..position];
            let is_last = position == path_bytes.len();
            let entry = self.find_entry(directory_cluster, component)?;

            if is_last {
                if entry.attributes & ATTR_DIRECTORY != 0 {
                    return None;
                }
                return self.read_file_data(entry, output);
            }

            if entry.attributes & ATTR_DIRECTORY == 0 {
                return None;
            }
            directory_cluster = entry.first_cluster;
            position += 1;
            if position == path_bytes.len() {
                return None;
            }
        }
    }

    pub fn list_directory(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Option<usize> {
        let path_bytes = path.as_bytes();
        let mut position = 0usize;
        if path_bytes.first() == Some(&b'/') {
            position = 1;
        }

        let mut directory_cluster = self.root_cluster;
        while position < path_bytes.len() {
            let component_start = position;
            while position < path_bytes.len() && path_bytes[position] != b'/' {
                position += 1;
            }
            if position == component_start {
                return None;
            }
            let entry = self.find_entry(directory_cluster, &path[component_start..position])?;
            if entry.attributes & ATTR_DIRECTORY == 0 {
                return None;
            }
            directory_cluster = entry.first_cluster;
            if position < path_bytes.len() {
                position += 1;
            }
        }

        self.validate_chain(directory_cluster)?;
        let mut cluster = directory_cluster;
        let mut chain_length = 0u64;
        let mut count = 0usize;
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

                for entry_bytes in sector.chunks_exact(32) {
                    let first_byte = entry_bytes[0];
                    if first_byte == 0x00 {
                        return Some(count);
                    }
                    if first_byte == 0xe5 {
                        continue;
                    }
                    let attributes = entry_bytes[11];
                    if attributes == ATTR_LONG_NAME || attributes & ATTR_VOLUME_ID != 0 {
                        continue;
                    }
                    if count >= output.len() {
                        return None;
                    }
                    let mut name = [0u8; 11];
                    name.copy_from_slice(&entry_bytes[..11]);
                    output[count] = DirectoryEntryInfo {
                        name,
                        attributes,
                        first_cluster: directory_entry_cluster(entry_bytes),
                        file_size: u32_at(entry_bytes, 28),
                    };
                    count += 1;
                }
            }

            let next = self.next_cluster(cluster)?;
            if next >= FAT32_EOC {
                return Some(count);
            }
            if !self.is_valid_cluster(next) {
                return None;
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
            cluster_count,
            root_cluster,
        })
    }

    fn find_entry(&mut self, directory_cluster: u32, component: &str) -> Option<DirectoryEntry> {
        let wanted_name = short_name(component)?;
        self.validate_chain(directory_cluster)?;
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

                for entry_bytes in sector.chunks_exact(32) {
                    let first_byte = entry_bytes[0];
                    if first_byte == 0x00 {
                        return None;
                    }
                    if first_byte == 0xe5 {
                        continue;
                    }

                    let attributes = entry_bytes[11];
                    if attributes == ATTR_LONG_NAME || attributes & ATTR_VOLUME_ID != 0 {
                        continue;
                    }
                    if short_name_matches(&entry_bytes[..11], &wanted_name) {
                        return Some(DirectoryEntry {
                            attributes,
                            first_cluster: directory_entry_cluster(entry_bytes),
                            file_size: u32_at(entry_bytes, 28),
                        });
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

fn short_name(component: &str) -> Option<[u8; 11]> {
    let bytes = component.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let mut dot = None;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'.' {
            if dot.is_some() {
                return None;
            }
            dot = Some(index);
        }
    }

    let (base_length, extension_length) = match dot {
        Some(index) => (index, bytes.len() - index - 1),
        None => (bytes.len(), 0),
    };
    if base_length == 0
        || base_length > 8
        || extension_length > 3
        || (dot.is_some() && extension_length == 0)
    {
        return None;
    }

    let mut result = [b' '; 11];
    for index in 0..base_length {
        result[index] = valid_short_name_byte(bytes[index])?.to_ascii_uppercase();
    }
    if let Some(index) = dot {
        for extension_index in 0..extension_length {
            result[8 + extension_index] =
                valid_short_name_byte(bytes[index + 1 + extension_index])?.to_ascii_uppercase();
        }
    }
    Some(result)
}

fn valid_short_name_byte(byte: u8) -> Option<u8> {
    if byte < 0x21 || byte > 0x7e {
        return None;
    }
    match byte {
        b'"' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'<' | b'=' | b'>' | b'?' | b'['
        | b'\\' | b']' | b'|' => None,
        _ => Some(byte),
    }
}

fn short_name_matches(entry_name: &[u8], wanted_name: &[u8; 11]) -> bool {
    for index in 0..11 {
        if entry_name[index].to_ascii_uppercase() != wanted_name[index] {
            return false;
        }
    }
    true
}

fn directory_entry_cluster(entry: &[u8]) -> u32 {
    let high = u16_at(entry, 20) as u32;
    let low = u16_at(entry, 26) as u32;
    (high << 16) | low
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
