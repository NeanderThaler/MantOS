//! Explicit GPT selection and bounded access for a dedicated MantOS volume.

use crate::block::{BlockDevice, BlockError, Sector};
use crate::fat32::{Fat32, Fat32Error};
use crate::partition::Partition;
use crate::volume::{crc32, gpt_entries, read_gpt_header, VolumeError};

/// Independently supplied identity and bounds. GUIDs use GPT wire byte order.
#[derive(Clone, Copy)]
pub struct Expected {
    pub disk_sectors: u64,
    pub slot: u32,
    pub type_guid: [u8; 16],
    pub partition_guid: [u8; 16],
    pub start: u64,
    pub sectors: u64,
}

#[derive(Debug)]
pub enum Refusal {
    IdentityOrBounds,
    Gpt(VolumeError),
    Fat32(Fat32Error),
}

/// Bounded view. Sector 0 is intentionally inaccessible so FAT32 can use a
/// synthetic partition starting at 1, without reaching the real GPT or MBR.
pub struct Dedicated<B> {
    device: B,
    expected: Expected,
    primary: Sector,
}

impl<B: BlockDevice> Dedicated<B> {
    /// Verifies selection before exposing any sectors. The caller must own
    /// the device exclusively for the lifetime of this view.
    pub fn open(mut device: B, expected: Expected) -> Result<Self, Refusal> {
        let end = expected.start.checked_add(expected.sectors)
            .ok_or(Refusal::IdentityOrBounds)?;
        if device.sector_count() != expected.disk_sectors || expected.slot == 0
            || expected.type_guid == [0; 16] || expected.partition_guid == [0; 16]
            || expected.start < 3 || expected.sectors == 0 || end >= expected.disk_sectors
        {
            return Err(Refusal::IdentityOrBounds);
        }
        let header = read_gpt_header(&mut device, 1).map_err(Refusal::Gpt)?;
        let usable_first = le64(&header, 40);
        let usable_last = le64(&header, 48);
        let table_start = le64(&header, 72);
        let entries = u32::from_le_bytes(header[80..84].try_into().unwrap());
        if le64(&header, 24) != 1 || le64(&header, 32) != expected.disk_sectors - 1
            || table_start < 2 || table_start.checked_add(u64::from(entries).div_ceil(4))
                .is_none_or(|table_end| table_end > usable_first)
            || usable_last >= expected.disk_sectors - 1
            || usable_last >= expected.disk_sectors.saturating_sub(1 + u64::from(entries).div_ceil(4))
            || expected.start < usable_first || end - 1 > usable_last
        {
            return Err(Refusal::IdentityOrBounds);
        }
        let mut matched = false;
        let mut conflict = false;
        gpt_entries(&mut device, &mut |_, slot, entry| {
            if entry[..16] == [0; 16] { return Ok(()); }
            let first = le64(entry, 32);
            let last = le64(entry, 40);
            let identity = entry[16..32] == expected.partition_guid;
            if slot == expected.slot {
                matched = identity && entry[..16] == expected.type_guid
                    && first == expected.start && last == end - 1;
            } else {
                conflict |= identity || first > last || first < usable_first || last > usable_last
                    || (first < end && last >= expected.start);
            }
            Ok(())
        }).map_err(Refusal::Gpt)?;
        if !matched || conflict { return Err(Refusal::IdentityOrBounds); }
        Ok(Self { device, expected, primary: header })
    }

    fn map(&self, lba: u64) -> Result<u64, BlockError> {
        let offset = lba.checked_sub(1).ok_or(BlockError::OutOfBounds)?;
        if offset >= self.expected.sectors { return Err(BlockError::OutOfBounds); }
        Ok(self.expected.start + offset)
    }

    pub fn into_inner(self) -> B { self.device }
}

impl<B: BlockDevice> Dedicated<B> {
    pub fn read_sector(&mut self, lba: u64, output: &mut Sector) -> Result<(), BlockError> {
        self.device.read_sector(self.map(lba)?, output)
    }

    /// Expose the selected partition to FAT32 without granting sector writes.
    pub fn mount_read_only(mut self) -> Result<Fat32<ReadOnlyDedicated<B>>, Refusal> {
        self.check_backup_gpt().map_err(Refusal::Gpt)?;
        let partition = Partition::new(0, 0x0c, 1, self.expected.sectors)
            .map_err(|err| Refusal::Fat32(err.into()))?;
        Fat32::mount_partition(ReadOnlyDedicated(self), partition).map_err(Refusal::Fat32)
    }
}

pub struct ReadOnlyDedicated<B>(Dedicated<B>);

impl<B: BlockDevice> BlockDevice for ReadOnlyDedicated<B> {
    fn sector_count(&self) -> u64 { self.0.expected.sectors + 1 }

    fn read_sector_data(&mut self, lba: u64, output: &mut Sector) -> Result<(), BlockError> {
        self.0.read_sector(lba, output)
    }
}

impl<B: BlockDevice> Dedicated<B> {
    fn check_backup_gpt(&mut self) -> Result<(), VolumeError> {
        let primary = &self.primary;
        let last = self.expected.disk_sectors - 1;
        let backup = read_gpt_header(&mut self.device, last)?;
        let table = le64(&backup, 72);
        let entries = u32::from_le_bytes(primary[80..84].try_into().unwrap());
        let table_sectors = u64::from(entries).div_ceil(4);
        if le64(&backup, 24) != last || le64(&backup, 32) != 1
            || primary[8..16] != backup[8..16]
            || primary[40..72] != backup[40..72]
            || primary[80..92] != backup[80..92]
            || table <= le64(primary, 48)
            || table.checked_add(table_sectors).is_none_or(|end| end > last)
        {
            return Err(VolumeError::BadGpt("backup header disagreement"));
        }

        let primary_table = le64(primary, 72);
        let mut first = [0; 512];
        let mut second = [0; 512];
        let mut crc = u32::MAX;
        for index in 0..table_sectors {
            self.device.read_sector(primary_table + index, &mut first)?;
            self.device.read_sector(table + index, &mut second)?;
            let used = ((u64::from(entries) - index * 4).min(4) * 128) as usize;
            if first[..used] != second[..used] {
                return Err(VolumeError::BadGpt("backup entry disagreement"));
            }
            crc = crc32(crc, &second[..used]);
        }
        if !crc != u32::from_le_bytes(backup[88..92].try_into().unwrap()) {
            return Err(VolumeError::BadGpt("backup entry checksum"));
        }
        Ok(())
    }
}

fn le64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
