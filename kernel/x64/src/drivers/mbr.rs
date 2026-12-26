use mantos_core::block::BlockDevice;

pub const SECTOR_SIZE: usize = 512;
pub const PARTITION_COUNT: usize = 4;
pub const PARTITION_ENTRY_SIZE: usize = 16;
pub const PARTITION_TABLE_OFFSET: usize = 446;
pub const MAX_MBR_SECTORS: u64 = 1_u64 << 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MbrError {
    ReadFailed,
    WriteFailed,
    InvalidSignature,
    InvalidBootFlag(u8),
    UnsupportedPartitionType(u8),
    InvalidPartition,
    InvalidIndex,
    PartitionOverflow,
    OutsideDevice,
    OverlappingPartitions,
    SlotOccupied,
    SlotEmpty,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition {
    index: usize,
    bootable: bool,
    partition_type: u8,
    start_lba: u64,
    sector_count: u64,
}

impl Partition {
    pub const fn index(&self) -> usize {
        self.index
    }

    pub const fn bootable(&self) -> bool {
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

    pub fn end_lba(&self) -> u64 {
        self.start_lba + self.sector_count
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mbr {
    entries: [Option<Partition>; PARTITION_COUNT],
}

impl Mbr {
    pub fn parse(sector: &[u8; SECTOR_SIZE], device_sectors: u64) -> Result<Self, MbrError> {
        if sector[510] != 0x55 || sector[511] != 0xaa {
            return Err(MbrError::InvalidSignature);
        }

        let mut entries = [None; PARTITION_COUNT];
        for index in 0..PARTITION_COUNT {
            let offset = PARTITION_TABLE_OFFSET + index * PARTITION_ENTRY_SIZE;
            let boot_flag = sector[offset];
            let partition_type = sector[offset + 4];
            let start_lba = read_u32(sector, offset + 8) as u64;
            let sector_count = read_u32(sector, offset + 12) as u64;
            if boot_flag != 0x00 && boot_flag != 0x80 {
                return Err(MbrError::InvalidBootFlag(boot_flag));
            }
            if partition_type == 0 {
                if boot_flag != 0 || start_lba != 0 || sector_count != 0 {
                    return Err(MbrError::InvalidPartition);
                }
                continue;
            }
            if is_extended(partition_type) {
                return Err(MbrError::UnsupportedPartitionType(partition_type));
            }
            if start_lba == 0 || sector_count == 0 {
                return Err(MbrError::InvalidPartition);
            }

            let end_lba = start_lba
                .checked_add(sector_count)
                .ok_or(MbrError::PartitionOverflow)?;
            if end_lba > MAX_MBR_SECTORS {
                return Err(MbrError::PartitionOverflow);
            }
            if end_lba > device_sectors {
                return Err(MbrError::OutsideDevice);
            }
            entries[index] = Some(Partition {
                index,
                bootable: boot_flag == 0x80,
                partition_type,
                start_lba,
                sector_count,
            });
        }

        let table = Self { entries };
        table.validate_overlaps()?;
        Ok(table)
    }

    pub fn entries(&self) -> &[Option<Partition>; PARTITION_COUNT] {
        &self.entries
    }

    pub fn partitions(&self) -> impl Iterator<Item = Partition> + '_ {
        self.entries.iter().filter_map(|entry| *entry)
    }

    fn validate_overlaps(&self) -> Result<(), MbrError> {
        for first in 0..PARTITION_COUNT {
            let Some(left) = self.entries[first] else {
                continue;
            };
            for second in first + 1..PARTITION_COUNT {
                let Some(right) = self.entries[second] else {
                    continue;
                };
                if left.start_lba < right.end_lba() && right.start_lba < left.end_lba() {
                    return Err(MbrError::OverlappingPartitions);
                }
            }
        }
        Ok(())
    }
}

pub fn list<B: BlockDevice>(device: &mut B, device_sectors: u64) -> Result<Mbr, MbrError> {
    read_table(device, device_sectors).map(|(_, table)| table)
}

pub fn create<B: BlockDevice>(
    device: &mut B,
    device_sectors: u64,
    index: usize,
    bootable: bool,
    partition_type: u8,
    start_lba: u64,
    sector_count: u64,
) -> Result<Partition, MbrError> {
    if index >= PARTITION_COUNT {
        return Err(MbrError::InvalidIndex);
    }
    validate_values(partition_type, start_lba, sector_count, device_sectors)?;
    let (mut sector, mut table) = read_table(device, device_sectors)?;
    if table.entries[index].is_some() {
        return Err(MbrError::SlotOccupied);
    }

    let partition = Partition {
        index,
        bootable,
        partition_type,
        start_lba,
        sector_count,
    };
    table.entries[index] = Some(partition);
    table.validate_overlaps()?;
    write_entry(device, &mut sector, partition)
}

pub fn delete<B: BlockDevice>(
    device: &mut B,
    device_sectors: u64,
    index: usize,
) -> Result<(), MbrError> {
    if index >= PARTITION_COUNT {
        return Err(MbrError::InvalidIndex);
    }
    let (mut sector, table) = read_table(device, device_sectors)?;
    if table.entries[index].is_none() {
        return Err(MbrError::SlotEmpty);
    }
    let offset = PARTITION_TABLE_OFFSET + index * PARTITION_ENTRY_SIZE;
    sector[offset..offset + PARTITION_ENTRY_SIZE].fill(0);
    if device.write_sector(0, &sector).is_err() {
        return Err(MbrError::WriteFailed);
    }
    Ok(())
}

pub fn resize<B: BlockDevice>(
    device: &mut B,
    device_sectors: u64,
    index: usize,
    sector_count: u64,
) -> Result<Partition, MbrError> {
    if index >= PARTITION_COUNT {
        return Err(MbrError::InvalidIndex);
    }
    let (mut sector, table) = read_table(device, device_sectors)?;
    let mut partition = table.entries[index].ok_or(MbrError::SlotEmpty)?;
    validate_values(
        partition.partition_type,
        partition.start_lba,
        sector_count,
        device_sectors,
    )?;
    partition.sector_count = sector_count;
    let mut resized = table;
    resized.entries[index] = Some(partition);
    resized.validate_overlaps()?;
    write_entry(device, &mut sector, partition)
}

fn read_table<B: BlockDevice>(
    device: &mut B,
    device_sectors: u64,
) -> Result<([u8; SECTOR_SIZE], Mbr), MbrError> {
    let mut sector = [0u8; SECTOR_SIZE];
    if device.read_sector(0, &mut sector).is_err() {
        return Err(MbrError::ReadFailed);
    }
    Mbr::parse(&sector, device_sectors).map(|table| (sector, table))
}

fn validate_values(
    partition_type: u8,
    start_lba: u64,
    sector_count: u64,
    device_sectors: u64,
) -> Result<(), MbrError> {
    if partition_type == 0 || is_extended(partition_type) || start_lba == 0 || sector_count == 0 {
        return Err(MbrError::InvalidPartition);
    }
    let end_lba = start_lba
        .checked_add(sector_count)
        .ok_or(MbrError::PartitionOverflow)?;
    if end_lba > MAX_MBR_SECTORS {
        return Err(MbrError::PartitionOverflow);
    }
    if end_lba > device_sectors {
        return Err(MbrError::OutsideDevice);
    }
    Ok(())
}

fn write_entry<B: BlockDevice>(
    device: &mut B,
    sector: &mut [u8; SECTOR_SIZE],
    partition: Partition,
) -> Result<Partition, MbrError> {
    let offset = PARTITION_TABLE_OFFSET + partition.index * PARTITION_ENTRY_SIZE;
    sector[offset..offset + PARTITION_ENTRY_SIZE].fill(0);
    sector[offset] = if partition.bootable { 0x80 } else { 0x00 };
    sector[offset + 1..offset + 4].copy_from_slice(&[0xfe, 0xff, 0xff]);
    sector[offset + 4] = partition.partition_type;
    sector[offset + 5..offset + 8].copy_from_slice(&[0xfe, 0xff, 0xff]);
    put_u32(sector, offset + 8, partition.start_lba as u32);
    put_u32(sector, offset + 12, partition.sector_count as u32);
    if device.write_sector(0, &sector[..]).is_err() {
        return Err(MbrError::WriteFailed);
    }
    Ok(partition)
}

fn is_extended(partition_type: u8) -> bool {
    matches!(partition_type, 0x05 | 0x0f | 0x85 | 0xee)
}

fn read_u32(sector: &[u8; SECTOR_SIZE], offset: usize) -> u32 {
    u32::from_le_bytes([
        sector[offset],
        sector[offset + 1],
        sector[offset + 2],
        sector[offset + 3],
    ])
}

fn put_u32(sector: &mut [u8; SECTOR_SIZE], offset: usize, value: u32) {
    sector[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
