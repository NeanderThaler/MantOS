//! Allocation-free MBR and FAT32 geometry validation.
//!
//! This module parses on-disk structures only. It does not mount a filesystem,
//! inspect directories, or provide write access to a partition.

use core::ops::Range;

use crate::block::{BlockDevice, BlockError};
pub use crate::block::{Sector, SECTOR_SIZE};

pub const MBR_SIGNATURE: [u8; 2] = [0x55, 0xaa];
pub const MBR_PARTITION_TABLE_OFFSET: usize = 446;
pub const MBR_PARTITION_ENTRY_SIZE: usize = 16;
pub const MBR_PARTITION_COUNT: usize = 4;
pub const FAT32_PARTITION_TYPES: [u8; 2] = [0x0b, 0x0c];
pub const FAT32_MAX_CLUSTER: u64 = 0x0fff_ffef;

const EXTENDED_FLAGS_RESERVED: u16 = 0xff70;
const FAT32_ROOT_CLUSTER_MIN: u32 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BpbError {
    InvalidSignature,
    InvalidBytesPerSector(u16),
    InvalidSectorsPerCluster(u8),
    InvalidReservedSectors,
    InvalidFatCount,
    InvalidRootEntryCount(u16),
    InvalidTotalSectors,
    InvalidFatSize,
    UnsupportedVersion(u16),
    InvalidExtendedFlags(u16),
    InvalidActiveFat,
    InvalidRootCluster,
    InvalidFatGeometry,
    InvalidClusterCount,
    FatTooSmall,
    ClusterOverflow,
    GeometryOverflow,
    VolumeOutsidePartition,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartitionError {
    Device(BlockError),
    InvalidMbrSignature,
    InvalidBootFlag(u8),
    InvalidPartitionEntry,
    UnsupportedPartitionType(u8),
    PartitionOverflow,
    OutsideDevice,
    OverlappingPartitions,
    RelativeLbaOutOfRange,
    NoFat32Partition,
    MultipleFat32Partitions,
    InvalidBpb(BpbError),
}

impl From<BlockError> for PartitionError {
    fn from(error: BlockError) -> Self {
        Self::Device(error)
    }
}

impl From<BpbError> for PartitionError {
    fn from(error: BpbError) -> Self {
        Self::InvalidBpb(error)
    }
}

/// A validated, nonempty MBR partition. LBAs are absolute device LBAs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition {
    index: usize,
    bootable: bool,
    partition_type: u8,
    start_lba: u64,
    sector_count: u64,
    end_lba: u64,
}

impl Partition {
    /// Constructs a partition and checks its half-open LBA range.
    ///
    /// MBR partition zero would include the MBR itself and is therefore not
    /// accepted as a start LBA. The index must identify one of four MBR slots.
    pub fn new(
        index: usize,
        partition_type: u8,
        start_lba: u64,
        sector_count: u64,
    ) -> Result<Self, PartitionError> {
        if index >= MBR_PARTITION_COUNT
            || partition_type == 0
            || start_lba == 0
            || sector_count == 0
        {
            return Err(PartitionError::InvalidPartitionEntry);
        }
        let end_lba = start_lba
            .checked_add(sector_count)
            .ok_or(PartitionError::PartitionOverflow)?;
        Ok(Self {
            index,
            bootable: false,
            partition_type,
            start_lba,
            sector_count,
            end_lba,
        })
    }

    pub const fn index(&self) -> usize {
        self.index
    }

    pub const fn is_bootable(&self) -> bool {
        self.bootable
    }

    pub const fn partition_type(&self) -> u8 {
        self.partition_type
    }

    pub const fn start_lba(&self) -> u64 {
        self.start_lba
    }

    pub const fn sector_count(&self) -> u64 {
        self.sector_count
    }

    /// Returns the exclusive end LBA.
    pub const fn end_lba(&self) -> u64 {
        self.end_lba
    }

    pub const fn range(&self) -> Range<u64> {
        self.start_lba..self.end_lba
    }

    pub const fn is_fat32(&self) -> bool {
        matches!(self.partition_type, 0x0b | 0x0c)
    }

    pub fn require_fat32(&self) -> Result<(), PartitionError> {
        if self.is_fat32() {
            Ok(())
        } else {
            Err(PartitionError::UnsupportedPartitionType(
                self.partition_type,
            ))
        }
    }

    /// Checks that the complete partition and its last byte offset are valid.
    pub fn validate_device(&self, device_sector_count: u64) -> Result<(), PartitionError> {
        if self.end_lba > device_sector_count {
            return Err(PartitionError::OutsideDevice);
        }
        let last_lba = self
            .end_lba
            .checked_sub(1)
            .ok_or(PartitionError::InvalidPartitionEntry)?;
        crate::block::sector_byte_range(last_lba, device_sector_count)
            .map_err(|_| PartitionError::PartitionOverflow)?;
        Ok(())
    }

    /// Converts a partition-relative offset, including the exclusive end.
    pub fn absolute_offset(&self, offset: u64) -> Result<u64, PartitionError> {
        if offset > self.sector_count {
            return Err(PartitionError::RelativeLbaOutOfRange);
        }
        self.start_lba
            .checked_add(offset)
            .ok_or(PartitionError::PartitionOverflow)
    }

    /// Converts a partition-relative sector LBA to an absolute device LBA.
    pub fn absolute_lba(&self, relative_lba: u64) -> Result<u64, PartitionError> {
        if relative_lba >= self.sector_count {
            return Err(PartitionError::RelativeLbaOutOfRange);
        }
        self.absolute_offset(relative_lba)
    }
}

/// The four validated entries in an MBR partition table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mbr {
    entries: [Option<Partition>; MBR_PARTITION_COUNT],
}

impl Mbr {
    /// Parses an MBR sector and checks every nonempty entry against the device.
    /// Unsupported partition types are retained but are not FAT32 candidates.
    pub fn parse(sector: &Sector, device_sector_count: u64) -> Result<Self, PartitionError> {
        if sector[510] != MBR_SIGNATURE[0] || sector[511] != MBR_SIGNATURE[1] {
            return Err(PartitionError::InvalidMbrSignature);
        }

        let mut entries = [None; MBR_PARTITION_COUNT];
        for index in 0..MBR_PARTITION_COUNT {
            let offset = MBR_PARTITION_TABLE_OFFSET + index * MBR_PARTITION_ENTRY_SIZE;
            let boot_flag = sector[offset];
            if boot_flag != 0x00 && boot_flag != 0x80 {
                return Err(PartitionError::InvalidBootFlag(boot_flag));
            }

            let partition_type = sector[offset + 4];
            let start_lba = read_u32(sector, offset + 8) as u64;
            let sector_count = read_u32(sector, offset + 12) as u64;
            if partition_type == 0 {
                if start_lba != 0 || sector_count != 0 {
                    return Err(PartitionError::InvalidPartitionEntry);
                }
                continue;
            }
            if start_lba == 0 || sector_count == 0 {
                return Err(PartitionError::InvalidPartitionEntry);
            }

            let mut partition = Partition::new(index, partition_type, start_lba, sector_count)?;
            partition.bootable = boot_flag == 0x80;
            partition.validate_device(device_sector_count)?;
            entries[index] = Some(partition);
        }

        for first in 0..MBR_PARTITION_COUNT {
            let Some(left) = entries[first] else {
                continue;
            };
            for second in first + 1..MBR_PARTITION_COUNT {
                let Some(right) = entries[second] else {
                    continue;
                };
                if left.start_lba < right.end_lba && right.start_lba < left.end_lba {
                    return Err(PartitionError::OverlappingPartitions);
                }
            }
        }

        Ok(Self { entries })
    }

    pub const fn entries(&self) -> &[Option<Partition>; MBR_PARTITION_COUNT] {
        &self.entries
    }

    /// Iterates over all FAT32 candidates without allocating.
    pub fn fat32_partitions(&self) -> impl Iterator<Item = Partition> + '_ {
        self.entries
            .iter()
            .filter_map(|entry| *entry)
            .filter(|partition| partition.is_fat32())
    }

    /// Returns the only FAT32 candidate, rejecting zero or multiple candidates.
    pub fn fat32_partition(&self) -> Result<Partition, PartitionError> {
        let mut partitions = self.fat32_partitions();
        let partition = partitions.next().ok_or(PartitionError::NoFat32Partition)?;
        if partitions.next().is_some() {
            return Err(PartitionError::MultipleFat32Partitions);
        }
        Ok(partition)
    }

    /// Selects one MBR slot, with an explicit error for an unsupported type.
    pub fn fat32_partition_at(&self, index: usize) -> Result<Partition, PartitionError> {
        let partition = match self.entries.get(index) {
            Some(Some(partition)) => *partition,
            Some(None) => return Err(PartitionError::NoFat32Partition),
            None => return Err(PartitionError::InvalidPartitionEntry),
        };
        partition.require_fat32()?;
        Ok(partition)
    }
}

/// Checked FAT32 BIOS Parameter Block geometry.
///
/// LBA getters without an `absolute` suffix are relative to the partition.
/// The type describes geometry only; it is not a mounted filesystem.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fat32Geometry {
    partition: Partition,
    total_sectors: u64,
    reserved_sectors: u64,
    fat_count: u64,
    fat_size_sectors: u64,
    sectors_per_cluster: u64,
    cluster_count: u64,
    root_cluster: u32,
    fat_start_lba: u64,
    active_fat_start_lba: u64,
    data_start_lba: u64,
    active_fat: u64,
    fat_mirror: bool,
    /// Relative LBA of the optional FSInfo sector.
    fsinfo_lba: Option<u64>,
}

impl Fat32Geometry {
    /// Validates a FAT32 boot sector within an already checked partition.
    pub fn parse(sector: &Sector, partition: Partition) -> Result<Self, PartitionError> {
        partition.require_fat32()?;
        if sector[510] != MBR_SIGNATURE[0] || sector[511] != MBR_SIGNATURE[1] {
            return Err(BpbError::InvalidSignature.into());
        }

        let bytes_per_sector = read_u16(sector, 11);
        if bytes_per_sector as usize != SECTOR_SIZE {
            return Err(BpbError::InvalidBytesPerSector(bytes_per_sector).into());
        }
        let sectors_per_cluster = sector[13];
        if sectors_per_cluster == 0
            || !sectors_per_cluster.is_power_of_two()
            || sectors_per_cluster > 128
        {
            return Err(BpbError::InvalidSectorsPerCluster(sectors_per_cluster).into());
        }
        let reserved_sectors = read_u16(sector, 14) as u64;
        if reserved_sectors == 0 {
            return Err(BpbError::InvalidReservedSectors.into());
        }
        let fat_count = sector[16] as u64;
        if fat_count == 0 {
            return Err(BpbError::InvalidFatCount.into());
        }
        let root_entry_count = read_u16(sector, 17);
        if root_entry_count != 0 {
            return Err(BpbError::InvalidRootEntryCount(root_entry_count).into());
        }

        let total_sectors_16 = read_u16(sector, 19);
        let total_sectors_32 = read_u32(sector, 32);
        let total_sectors = if total_sectors_16 == 0 {
            if total_sectors_32 == 0 {
                return Err(BpbError::InvalidTotalSectors.into());
            }
            total_sectors_32 as u64
        } else if total_sectors_32 != 0 && total_sectors_32 != total_sectors_16 as u32 {
            return Err(BpbError::InvalidTotalSectors.into());
        } else {
            total_sectors_16 as u64
        };
        if total_sectors > partition.sector_count {
            return Err(BpbError::VolumeOutsidePartition.into());
        }

        if read_u16(sector, 22) != 0 || read_u32(sector, 36) == 0 {
            return Err(BpbError::InvalidFatSize.into());
        }
        let fat_size_sectors = read_u32(sector, 36) as u64;
        let extended_flags = read_u16(sector, 40);
        if extended_flags & EXTENDED_FLAGS_RESERVED != 0 {
            return Err(BpbError::InvalidExtendedFlags(extended_flags).into());
        }
        let fs_version = read_u16(sector, 42);
        if fs_version != 0 {
            return Err(BpbError::UnsupportedVersion(fs_version).into());
        }
        let fat_mirror = extended_flags & 0x80 == 0;
        if fat_mirror && extended_flags & 0x0f != 0 {
            return Err(BpbError::InvalidExtendedFlags(extended_flags).into());
        }
        let active_fat = if fat_mirror {
            0
        } else {
            (extended_flags & 0x0f) as u64
        };
        if active_fat >= fat_count {
            return Err(BpbError::InvalidActiveFat.into());
        }
        let root_cluster = read_u32(sector, 44);
        let fsinfo = read_u16(sector, 48);
        let fsinfo_lba = (fsinfo != 0).then_some(u64::from(fsinfo));
        if let Some(relative) = fsinfo_lba {
            if relative >= total_sectors {
                return Err(PartitionError::RelativeLbaOutOfRange);
            }
            partition.absolute_lba(relative)?;
        }

        let fat_region_sectors = fat_count
            .checked_mul(fat_size_sectors)
            .ok_or(BpbError::GeometryOverflow)?;
        let overhead_sectors = reserved_sectors
            .checked_add(fat_region_sectors)
            .ok_or(BpbError::GeometryOverflow)?;
        if overhead_sectors >= total_sectors {
            return Err(BpbError::InvalidFatGeometry.into());
        }
        let data_sectors = total_sectors - overhead_sectors;
        let cluster_count = data_sectors / sectors_per_cluster as u64;
        if cluster_count == 0 {
            return Err(BpbError::InvalidClusterCount.into());
        }
        let max_cluster = cluster_count
            .checked_add(1)
            .ok_or(BpbError::GeometryOverflow)?;
        if max_cluster > FAT32_MAX_CLUSTER {
            return Err(BpbError::ClusterOverflow.into());
        }
        let required_fat_entries = max_cluster
            .checked_add(1)
            .ok_or(BpbError::GeometryOverflow)?;
        let fat_entries = fat_size_sectors
            .checked_mul((SECTOR_SIZE / 4) as u64)
            .ok_or(BpbError::GeometryOverflow)?;
        if fat_entries < required_fat_entries {
            return Err(BpbError::FatTooSmall.into());
        }
        if root_cluster < FAT32_ROOT_CLUSTER_MIN || root_cluster as u64 > max_cluster {
            return Err(BpbError::InvalidRootCluster.into());
        }

        let fat_start_lba = reserved_sectors;
        let active_fat_start_lba = reserved_sectors
            .checked_add(
                active_fat
                    .checked_mul(fat_size_sectors)
                    .ok_or(BpbError::GeometryOverflow)?,
            )
            .ok_or(BpbError::GeometryOverflow)?;
        let active_fat_end_lba = active_fat_start_lba
            .checked_add(fat_size_sectors)
            .ok_or(BpbError::GeometryOverflow)?;
        let data_start_lba = reserved_sectors
            .checked_add(fat_region_sectors)
            .ok_or(BpbError::GeometryOverflow)?;
        if active_fat_end_lba > data_start_lba || data_start_lba >= total_sectors {
            return Err(BpbError::InvalidFatGeometry.into());
        }

        // Check all absolute endpoints before returning geometry to callers.
        partition.absolute_offset(fat_start_lba)?;
        partition.absolute_offset(active_fat_start_lba)?;
        partition.absolute_offset(data_start_lba)?;
        partition.absolute_offset(total_sectors)?;

        Ok(Self {
            partition,
            total_sectors,
            reserved_sectors,
            fat_count,
            fat_size_sectors,
            sectors_per_cluster: sectors_per_cluster as u64,
            cluster_count,
            root_cluster,
            fat_start_lba,
            active_fat_start_lba,
            data_start_lba,
            active_fat,
            fat_mirror,
            fsinfo_lba,
        })
    }

    pub const fn partition(&self) -> &Partition {
        &self.partition
    }

    pub const fn total_sectors(&self) -> u64 {
        self.total_sectors
    }

    pub const fn reserved_sectors(&self) -> u64 {
        self.reserved_sectors
    }

    pub const fn fat_count(&self) -> u64 {
        self.fat_count
    }

    pub const fn fat_size_sectors(&self) -> u64 {
        self.fat_size_sectors
    }

    pub const fn sectors_per_cluster(&self) -> u64 {
        self.sectors_per_cluster
    }

    pub const fn cluster_count(&self) -> u64 {
        self.cluster_count
    }

    pub const fn root_cluster(&self) -> u32 {
        self.root_cluster
    }

    /// Relative LBA of the first FAT.
    pub const fn fat_start_lba(&self) -> u64 {
        self.fat_start_lba
    }

    /// Relative LBA of the active FAT.
    pub const fn active_fat_start_lba(&self) -> u64 {
        self.active_fat_start_lba
    }

    /// Relative LBA of the data region.
    pub const fn data_start_lba(&self) -> u64 {
        self.data_start_lba
    }

    /// Relative exclusive end of the filesystem.
    pub const fn volume_end_lba(&self) -> u64 {
        self.total_sectors
    }

    pub const fn active_fat(&self) -> u64 {
        self.active_fat
    }

    pub const fn fat_mirror(&self) -> bool {
        self.fat_mirror
    }

    pub const fn fsinfo_lba(&self) -> Option<u64> {
        self.fsinfo_lba
    }

    pub fn fat_start_absolute_lba(&self) -> Result<u64, PartitionError> {
        self.partition.absolute_offset(self.fat_start_lba)
    }

    pub fn active_fat_start_absolute_lba(&self) -> Result<u64, PartitionError> {
        self.partition.absolute_offset(self.active_fat_start_lba)
    }

    pub fn data_start_absolute_lba(&self) -> Result<u64, PartitionError> {
        self.partition.absolute_offset(self.data_start_lba)
    }

    pub fn volume_end_absolute_lba(&self) -> Result<u64, PartitionError> {
        self.partition.absolute_offset(self.volume_end_lba())
    }
}

/// Reads and validates an MBR from the beginning of a block device.
pub fn read_mbr<B: BlockDevice>(device: &mut B) -> Result<Mbr, PartitionError> {
    let device_sector_count = device.sector_count();
    let mut sector = [0; SECTOR_SIZE];
    device
        .read_sector(0, &mut sector)
        .map_err(PartitionError::Device)?;
    Mbr::parse(&sector, device_sector_count)
}

/// Reads and validates the BPB at a partition's first sector.
pub fn read_fat32_geometry<B: BlockDevice>(
    device: &mut B,
    partition: Partition,
) -> Result<Fat32Geometry, PartitionError> {
    partition.require_fat32()?;
    partition.validate_device(device.sector_count())?;
    let mut sector = [0; SECTOR_SIZE];
    device
        .read_sector(partition.start_lba, &mut sector)
        .map_err(PartitionError::Device)?;
    Fat32Geometry::parse(&sector, partition)
}

/// A read-only block-device view of one validated partition.
///
/// Relative LBAs are translated to absolute LBAs with checked arithmetic.
/// Writes never reach the underlying device.
pub struct PartitionDevice<B: BlockDevice> {
    device: B,
    partition: Partition,
}

impl<B: BlockDevice> PartitionDevice<B> {
    pub fn new(device: B, partition: Partition) -> Result<Self, PartitionError> {
        partition.validate_device(device.sector_count())?;
        Ok(Self { device, partition })
    }

    pub const fn partition(&self) -> &Partition {
        &self.partition
    }

    pub const fn device(&self) -> &B {
        &self.device
    }

    pub fn into_inner(self) -> B {
        self.device
    }
}

impl<B: BlockDevice> BlockDevice for PartitionDevice<B> {
    fn sector_count(&self) -> u64 {
        self.partition.sector_count
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        if lba >= self.partition.sector_count {
            return Err(BlockError::OutOfBounds);
        }
        let absolute_lba = self
            .partition
            .start_lba
            .checked_add(lba)
            .ok_or(BlockError::OffsetOverflow)?;
        self.device.read_sector(absolute_lba, buffer)
    }

    fn write_sector_data(&mut self, _lba: u64, _buffer: &Sector) -> Result<(), BlockError> {
        Err(BlockError::WriteUnsupported)
    }
}

fn read_u16(sector: &Sector, offset: usize) -> u16 {
    u16::from_le_bytes([sector[offset], sector[offset + 1]])
}

fn read_u32(sector: &Sector, offset: usize) -> u32 {
    u32::from_le_bytes([
        sector[offset],
        sector[offset + 1],
        sector[offset + 2],
        sector[offset + 3],
    ])
}
