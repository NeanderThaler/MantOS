use std::vec::Vec;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::partition::{
    read_fat32_geometry, read_mbr, BpbError, Fat32Geometry, Mbr, Partition, PartitionDevice,
    PartitionError,
};

const PARTITION_START: u64 = 8;
const PARTITION_SECTORS: u64 = 4096;
const DEVICE_SECTORS: u64 = PARTITION_START + PARTITION_SECTORS + 1;

struct FakeDevice {
    sectors: Vec<Sector>,
    fail_read_lba: Option<u64>,
    read_calls: Vec<u64>,
    write_calls: usize,
}

impl FakeDevice {
    fn new(sector_count: u64) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; sector_count as usize],
            fail_read_lba: None,
            read_calls: Vec::new(),
            write_calls: 0,
        }
    }

    fn set_sector(&mut self, lba: u64, sector: &Sector) {
        self.sectors[lba as usize] = *sector;
    }
}

impl BlockDevice for FakeDevice {
    fn sector_count(&self) -> u64 {
        self.sectors.len() as u64
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_calls.push(lba);
        if self.fail_read_lba == Some(lba) {
            return Err(BlockError::ReadFailed);
        }
        let source = self
            .sectors
            .get(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector_data(&mut self, _lba: u64, _buffer: &Sector) -> Result<(), BlockError> {
        self.write_calls += 1;
        Err(BlockError::WriteFailed)
    }
}

fn put_u16(sector: &mut [u8], offset: usize, value: u16) {
    sector[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(sector: &mut [u8], offset: usize, value: u32) {
    sector[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn valid_bpb() -> Sector {
    let mut sector = [0; SECTOR_SIZE];
    sector[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put_u16(&mut sector, 11, SECTOR_SIZE as u16);
    sector[13] = 1;
    put_u16(&mut sector, 14, 1);
    sector[16] = 1;
    put_u16(&mut sector, 17, 0);
    put_u16(&mut sector, 19, 0);
    put_u32(&mut sector, 32, PARTITION_SECTORS as u32);
    put_u32(&mut sector, 36, 32);
    put_u16(&mut sector, 40, 0);
    put_u16(&mut sector, 42, 0);
    put_u32(&mut sector, 44, 2);
    sector[510] = 0x55;
    sector[511] = 0xaa;
    sector
}

fn set_partition(
    sector: &mut [u8],
    index: usize,
    boot_flag: u8,
    partition_type: u8,
    start: u32,
    count: u32,
) {
    let offset = 446 + index * 16;
    sector[offset] = boot_flag;
    sector[offset + 4] = partition_type;
    put_u32(sector, offset + 8, start);
    put_u32(sector, offset + 12, count);
}

fn valid_mbr() -> Sector {
    let mut sector = [0; SECTOR_SIZE];
    set_partition(
        &mut sector,
        0,
        0x80,
        0x0c,
        PARTITION_START as u32,
        PARTITION_SECTORS as u32,
    );
    sector[510] = 0x55;
    sector[511] = 0xaa;
    sector
}

fn valid_device() -> FakeDevice {
    let mut device = FakeDevice::new(DEVICE_SECTORS);
    device.set_sector(0, &valid_mbr());
    device.set_sector(PARTITION_START, &valid_bpb());
    device
}

fn partition() -> Partition {
    Partition::new(0, 0x0c, PARTITION_START, PARTITION_SECTORS).unwrap()
}

fn assert_bpb_error(sector: &Sector, expected: BpbError) {
    assert_eq!(
        Fat32Geometry::parse(sector, partition()),
        Err(PartitionError::InvalidBpb(expected))
    );
}

#[test]
fn discovers_valid_mbr_and_fat32_geometry() {
    let mut device = valid_device();
    let mbr = read_mbr(&mut device).unwrap();
    let partition = mbr.fat32_partition().unwrap();

    assert_eq!(partition.index(), 0);
    assert_eq!(partition.partition_type(), 0x0c);
    assert_eq!(partition.start_lba(), PARTITION_START);
    assert_eq!(partition.sector_count(), PARTITION_SECTORS);
    assert_eq!(partition.end_lba(), PARTITION_START + PARTITION_SECTORS);
    assert!(partition.is_bootable());
    assert!(partition.is_fat32());
    assert_eq!(
        partition.range(),
        PARTITION_START..PARTITION_START + PARTITION_SECTORS
    );
    assert_eq!(mbr.fat32_partitions().count(), 1);

    let geometry = read_fat32_geometry(&mut device, partition).unwrap();
    assert_eq!(geometry.total_sectors(), PARTITION_SECTORS);
    assert_eq!(geometry.reserved_sectors(), 1);
    assert_eq!(geometry.fat_count(), 1);
    assert_eq!(geometry.fat_size_sectors(), 32);
    assert_eq!(geometry.sectors_per_cluster(), 1);
    assert_eq!(geometry.cluster_count(), 4063);
    assert_eq!(geometry.root_cluster(), 2);
    assert_eq!(geometry.fat_start_lba(), 1);
    assert_eq!(geometry.active_fat_start_lba(), 1);
    assert_eq!(geometry.data_start_lba(), 33);
    assert_eq!(geometry.volume_end_lba(), PARTITION_SECTORS);
    assert_eq!(
        geometry.fat_start_absolute_lba().unwrap(),
        PARTITION_START + 1
    );
    assert_eq!(
        geometry.data_start_absolute_lba().unwrap(),
        PARTITION_START + 33
    );
    assert_eq!(
        geometry.volume_end_absolute_lba().unwrap(),
        PARTITION_START + PARTITION_SECTORS
    );
    assert_eq!(device.read_calls, [0, PARTITION_START]);
}

#[test]
fn retains_unsupported_entries_and_selects_only_fat32_candidates() {
    let mut sector = [0; SECTOR_SIZE];
    set_partition(&mut sector, 0, 0, 0x0b, 8, 100);
    set_partition(&mut sector, 1, 0, 0x83, 200, 100);
    sector[510] = 0x55;
    sector[511] = 0xaa;

    let mbr = Mbr::parse(&sector, 1000).unwrap();
    assert_eq!(mbr.entries()[1].unwrap().partition_type(), 0x83);
    assert_eq!(mbr.fat32_partition().unwrap().partition_type(), 0x0b);
    assert_eq!(
        mbr.fat32_partition_at(1),
        Err(PartitionError::UnsupportedPartitionType(0x83))
    );

    let no_fat32 = Mbr::parse(
        &{
            let mut sector = [0; SECTOR_SIZE];
            set_partition(&mut sector, 0, 0, 0x83, 8, 100);
            sector[510] = 0x55;
            sector[511] = 0xaa;
            sector
        },
        1000,
    )
    .unwrap();
    assert_eq!(
        no_fat32.fat32_partition(),
        Err(PartitionError::NoFat32Partition)
    );
}

#[test]
fn rejects_malformed_mbr_entries() {
    let mut sector = valid_mbr();
    sector[510] = 0;
    assert_eq!(
        Mbr::parse(&sector, DEVICE_SECTORS),
        Err(PartitionError::InvalidMbrSignature)
    );

    let mut sector = valid_mbr();
    sector[446] = 1;
    assert_eq!(
        Mbr::parse(&sector, DEVICE_SECTORS),
        Err(PartitionError::InvalidBootFlag(1))
    );

    let mut sector = valid_mbr();
    set_partition(&mut sector, 0, 0, 0x0c, 0, PARTITION_SECTORS as u32);
    assert_eq!(
        Mbr::parse(&sector, DEVICE_SECTORS),
        Err(PartitionError::InvalidPartitionEntry)
    );

    let mut sector = [0; SECTOR_SIZE];
    sector[446 + 4] = 0;
    put_u32(&mut sector, 446 + 8, 8);
    sector[510] = 0x55;
    sector[511] = 0xaa;
    assert_eq!(
        Mbr::parse(&sector, DEVICE_SECTORS),
        Err(PartitionError::InvalidPartitionEntry)
    );
}

#[test]
fn rejects_overlapping_and_out_of_device_partitions() {
    let mut sector = valid_mbr();
    set_partition(&mut sector, 1, 0, 0x83, 100, 100);
    set_partition(&mut sector, 0, 0x80, 0x0c, 150, 100);
    assert_eq!(
        Mbr::parse(&sector, DEVICE_SECTORS),
        Err(PartitionError::OverlappingPartitions)
    );

    let mut sector = valid_mbr();
    set_partition(&mut sector, 0, 0x80, 0x0c, 100, 100);
    assert_eq!(Mbr::parse(&sector, 150), Err(PartitionError::OutsideDevice));

    assert_eq!(
        Partition::new(0, 0x0c, u64::MAX, 2),
        Err(PartitionError::PartitionOverflow)
    );
    assert_eq!(
        partition().absolute_lba(PARTITION_SECTORS),
        Err(PartitionError::RelativeLbaOutOfRange)
    );
}

#[test]
fn rejects_malformed_bpb_fields() {
    let mut sector = valid_bpb();
    sector[510] = 0;
    assert_bpb_error(&sector, BpbError::InvalidSignature);

    let mut sector = valid_bpb();
    put_u16(&mut sector, 11, 1024);
    assert_bpb_error(&sector, BpbError::InvalidBytesPerSector(1024));

    let mut sector = valid_bpb();
    sector[13] = 3;
    assert_bpb_error(&sector, BpbError::InvalidSectorsPerCluster(3));

    let mut sector = valid_bpb();
    put_u16(&mut sector, 14, 0);
    assert_bpb_error(&sector, BpbError::InvalidReservedSectors);

    let mut sector = valid_bpb();
    sector[16] = 0;
    assert_bpb_error(&sector, BpbError::InvalidFatCount);

    let mut sector = valid_bpb();
    put_u16(&mut sector, 17, 1);
    assert_bpb_error(&sector, BpbError::InvalidRootEntryCount(1));

    let mut sector = valid_bpb();
    put_u16(&mut sector, 22, 1);
    assert_bpb_error(&sector, BpbError::InvalidFatSize);

    let mut sector = valid_bpb();
    put_u16(&mut sector, 42, 1);
    assert_bpb_error(&sector, BpbError::UnsupportedVersion(1));

    let mut sector = valid_bpb();
    put_u16(&mut sector, 40, 0x0010);
    assert_bpb_error(&sector, BpbError::InvalidExtendedFlags(0x0010));

    let mut sector = valid_bpb();
    put_u16(&mut sector, 40, 0x0001);
    assert_bpb_error(&sector, BpbError::InvalidExtendedFlags(0x0001));

    let mut sector = valid_bpb();
    put_u32(&mut sector, 44, 1);
    assert_bpb_error(&sector, BpbError::InvalidRootCluster);
}

#[test]
fn rejects_inconsistent_bpb_bounds_and_fat_geometry() {
    let mut sector = valid_bpb();
    put_u32(&mut sector, 32, PARTITION_SECTORS as u32 + 1);
    assert_bpb_error(&sector, BpbError::VolumeOutsidePartition);

    let mut sector = valid_bpb();
    put_u16(&mut sector, 19, 10);
    put_u32(&mut sector, 32, 11);
    assert_bpb_error(&sector, BpbError::InvalidTotalSectors);

    let mut sector = valid_bpb();
    put_u32(&mut sector, 32, 33);
    assert_bpb_error(&sector, BpbError::InvalidFatGeometry);

    let mut sector = valid_bpb();
    put_u32(&mut sector, 36, 1);
    assert_bpb_error(&sector, BpbError::FatTooSmall);

    let mut sector = valid_bpb();
    put_u32(&mut sector, 44, 5000);
    assert_bpb_error(&sector, BpbError::InvalidRootCluster);

    let mut sector = valid_bpb();
    put_u16(&mut sector, 40, 0x81);
    assert_bpb_error(&sector, BpbError::InvalidActiveFat);

    let mut sector = valid_bpb();
    put_u32(&mut sector, 32, 100);
    put_u16(&mut sector, 48, 100);
    assert_eq!(
        Fat32Geometry::parse(&sector, partition()),
        Err(PartitionError::RelativeLbaOutOfRange)
    );

    let mut sector = valid_bpb();
    put_u16(&mut sector, 48, PARTITION_SECTORS as u16);
    assert_eq!(
        Fat32Geometry::parse(&sector, partition()),
        Err(PartitionError::RelativeLbaOutOfRange)
    );

    let mut sector = valid_bpb();
    put_u16(&mut sector, 48, 1);
    assert_eq!(
        Fat32Geometry::parse(&sector, partition())
            .unwrap()
            .fsinfo_lba(),
        Some(1)
    );
}

#[test]
fn rejects_cluster_overflow_before_returning_geometry() {
    let large_partition = Partition::new(0, 0x0c, PARTITION_START, u32::MAX as u64).unwrap();
    let mut sector = valid_bpb();
    put_u32(&mut sector, 32, u32::MAX);
    assert_eq!(
        Fat32Geometry::parse(&sector, large_partition),
        Err(PartitionError::InvalidBpb(BpbError::ClusterOverflow))
    );
}

#[test]
fn partition_device_translates_reads_and_never_writes_through() {
    let mut device = valid_device();
    let mut marker = [0; SECTOR_SIZE];
    marker[0] = 0x5a;
    device.set_sector(PARTITION_START + 1, &marker);
    let mut partition_device = PartitionDevice::new(device, partition()).unwrap();

    let mut output = [0; SECTOR_SIZE];
    partition_device.read_sector(0, &mut output).unwrap();
    assert_eq!(output, valid_bpb());
    partition_device.read_sector(1, &mut output).unwrap();
    assert_eq!(output, marker);
    assert_eq!(
        partition_device.device().read_calls,
        [PARTITION_START, PARTITION_START + 1]
    );

    assert_eq!(
        partition_device.read_sector(PARTITION_SECTORS, &mut output),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(partition_device.device().read_calls.len(), 2);
    assert_eq!(
        partition_device.write_sector(0, &[0xaa; SECTOR_SIZE]),
        Err(BlockError::WriteUnsupported)
    );
    assert_eq!(partition_device.device().write_calls, 0);
}

#[test]
fn partition_device_propagates_read_failures_and_validates_ranges() {
    let mut device = valid_device();
    device.fail_read_lba = Some(PARTITION_START + 1);
    let mut partition_device = PartitionDevice::new(device, partition()).unwrap();
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        partition_device.read_sector(1, &mut output),
        Err(BlockError::ReadFailed)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(partition_device.device().read_calls, [PARTITION_START + 1]);

    let outside = Partition::new(0, 0x0c, 100, 100).unwrap();
    assert!(matches!(
        PartitionDevice::new(FakeDevice::new(150), outside),
        Err(PartitionError::OutsideDevice)
    ));
}

#[test]
fn device_read_errors_are_explicit_during_discovery() {
    let mut device = valid_device();
    device.fail_read_lba = Some(0);
    assert_eq!(
        read_mbr(&mut device),
        Err(PartitionError::Device(BlockError::ReadFailed))
    );

    let mut device = valid_device();
    device.fail_read_lba = Some(PARTITION_START);
    assert_eq!(
        read_fat32_geometry(&mut device, partition()),
        Err(PartitionError::Device(BlockError::ReadFailed))
    );
}

#[test]
fn multiple_fat32_candidates_are_rejected() {
    let mut sector = valid_mbr();
    set_partition(&mut sector, 1, 0, 0x0b, 5000, 100);
    let mbr = Mbr::parse(&sector, 6000).unwrap();
    assert_eq!(
        mbr.fat32_partition(),
        Err(PartitionError::MultipleFat32Partitions)
    );
}
