mod drivers {
    pub mod mbr {
        include!("../src/drivers/mbr.rs");
    }
}

use std::vec::Vec;

use drivers::mbr::{self, MbrError};
use mantos_core::block::{BlockDevice, BlockError, Sector};

const DEVICE_SECTORS: u64 = 4096;

struct MockDisk {
    sector: [u8; 512],
    other_sector: [u8; 512],
    fail_read: bool,
    fail_write: bool,
    writes: usize,
}

impl MockDisk {
    fn new() -> Self {
        let mut disk = Self {
            sector: [0x5a; 512],
            other_sector: [0xa5; 512],
            fail_read: false,
            fail_write: false,
            writes: 0,
        };
        disk.sector.fill(0);
        disk.sector[100] = 0x7c;
        disk.sector[510] = 0x55;
        disk.sector[511] = 0xaa;
        disk
    }

    fn add(&mut self, index: usize, boot: u8, kind: u8, start: u32, count: u32) {
        let offset = 446 + index * 16;
        self.sector[offset] = boot;
        self.sector[offset + 4] = kind;
        self.sector[offset + 8..offset + 12].copy_from_slice(&start.to_le_bytes());
        self.sector[offset + 12..offset + 16].copy_from_slice(&count.to_le_bytes());
    }
}

impl BlockDevice for MockDisk {
    fn sector_count(&self) -> u64 {
        DEVICE_SECTORS
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        if self.fail_read {
            return Err(BlockError::ReadFailed);
        }
        *buffer = if lba == 0 {
            self.sector
        } else {
            self.other_sector
        };
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.writes += 1;
        if self.fail_write || lba != 0 {
            return Err(BlockError::WriteFailed);
        }
        self.sector = *buffer;
        Ok(())
    }
}

#[test]
fn lists_all_four_primary_entries() {
    let mut disk = MockDisk::new();
    disk.add(0, 0x80, 0x0c, 2048, 1024);
    disk.add(1, 0x00, 0x83, 4096, 512);
    disk.add(2, 0x00, 0x07, 8192, 256);
    let table = mbr::list(&mut disk, DEVICE_SECTORS * 4).unwrap();
    let entries: Vec<_> = table.partitions().collect();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].index(), 0);
    assert!(entries[0].bootable());
    assert_eq!(entries[0].partition_type(), 0x0c);
    assert_eq!(entries[0].start_lba(), 2048);
    assert_eq!(entries[0].sector_count(), 1024);
    assert_eq!(entries[0].end_lba(), 3072);
    assert!(!entries[1].bootable());
    assert!(table.entries()[3].is_none());
}

#[test]
fn rejects_bad_signature_boot_flag_extended_and_malformed_entries() {
    let mut disk = MockDisk::new();
    disk.sector[510] = 0;
    assert_eq!(
        mbr::list(&mut disk, DEVICE_SECTORS),
        Err(MbrError::InvalidSignature)
    );

    let mut disk = MockDisk::new();
    disk.add(0, 1, 0x0c, 100, 100);
    assert_eq!(
        mbr::list(&mut disk, DEVICE_SECTORS),
        Err(MbrError::InvalidBootFlag(1))
    );

    for kind in [0x05, 0x0f, 0x85, 0xee] {
        let mut disk = MockDisk::new();
        disk.add(0, 0, kind, 100, 100);
        assert_eq!(
            mbr::list(&mut disk, DEVICE_SECTORS),
            Err(MbrError::UnsupportedPartitionType(kind))
        );
    }

    let mut disk = MockDisk::new();
    disk.add(0, 0, 0x0c, 0, 100);
    assert_eq!(
        mbr::list(&mut disk, DEVICE_SECTORS),
        Err(MbrError::InvalidPartition)
    );
}

#[test]
fn rejects_overlap_device_overrun_and_mbr_representation_overflow() {
    let mut disk = MockDisk::new();
    disk.add(0, 0, 0x0c, 100, 100);
    disk.add(1, 0, 0x83, 150, 100);
    assert_eq!(
        mbr::list(&mut disk, DEVICE_SECTORS),
        Err(MbrError::OverlappingPartitions)
    );

    let mut disk = MockDisk::new();
    disk.add(0, 0, 0x0c, 4000, 200);
    assert_eq!(
        mbr::list(&mut disk, DEVICE_SECTORS),
        Err(MbrError::OutsideDevice)
    );

    let mut disk = MockDisk::new();
    disk.add(0, 0, 0x0c, u32::MAX, u32::MAX);
    assert_eq!(
        mbr::list(&mut disk, u64::MAX),
        Err(MbrError::PartitionOverflow)
    );
}

#[test]
fn create_preserves_boot_code_other_entries_and_signature() {
    let mut disk = MockDisk::new();
    disk.add(0, 0x80, 0x0c, 100, 100);
    let before = disk.sector;
    let partition = mbr::create(&mut disk, DEVICE_SECTORS, 2, true, 0x0b, 300, 200).unwrap();
    assert_eq!(partition.index(), 2);
    assert!(partition.bootable());
    assert_eq!(disk.sector[..446], before[..446]);
    assert_eq!(disk.sector[446..462], before[446..462]);
    assert_eq!(disk.sector[462..478], before[462..478]);
    assert_eq!(disk.sector[494..510], before[494..510]);
    assert_eq!(disk.sector[510..], [0x55, 0xaa]);
    assert_eq!(disk.sector[478 + 8..478 + 12], 300_u32.to_le_bytes());
    assert_eq!(disk.sector[478 + 12..478 + 16], 200_u32.to_le_bytes());
    assert_eq!(disk.writes, 1);
}

#[test]
fn mutations_reject_invalid_requests_without_writing() {
    let mut disk = MockDisk::new();
    disk.add(0, 0, 0x0c, 100, 100);
    assert_eq!(
        mbr::create(&mut disk, DEVICE_SECTORS, 4, false, 0x0c, 300, 100),
        Err(MbrError::InvalidIndex)
    );
    assert_eq!(
        mbr::create(&mut disk, DEVICE_SECTORS, 0, false, 0x0c, 300, 100),
        Err(MbrError::SlotOccupied)
    );
    assert_eq!(
        mbr::create(&mut disk, DEVICE_SECTORS, 1, false, 0x0f, 300, 100),
        Err(MbrError::InvalidPartition)
    );
    assert_eq!(
        mbr::create(&mut disk, DEVICE_SECTORS, 1, false, 0x0c, 150, 100),
        Err(MbrError::OverlappingPartitions)
    );
    assert_eq!(
        mbr::create(&mut disk, DEVICE_SECTORS, 1, false, 0x0c, 300, 4000),
        Err(MbrError::OutsideDevice)
    );
    assert_eq!(
        mbr::create(&mut disk, u64::MAX, 1, false, 0x0c, u64::MAX, 2),
        Err(MbrError::PartitionOverflow)
    );
    assert_eq!(disk.writes, 0);
    assert_eq!(
        mbr::delete(&mut disk, DEVICE_SECTORS, 1),
        Err(MbrError::SlotEmpty)
    );
    assert_eq!(disk.writes, 0);
}

#[test]
fn resize_changes_only_sector_count_and_checks_neighbors() {
    let mut disk = MockDisk::new();
    disk.add(0, 0, 0x0c, 100, 100);
    disk.add(1, 0, 0x83, 300, 100);
    let resized = mbr::resize(&mut disk, DEVICE_SECTORS, 0, 200).unwrap();
    assert_eq!(resized.start_lba(), 100);
    assert_eq!(resized.sector_count(), 200);
    assert_eq!(
        u32::from_le_bytes(disk.sector[458..462].try_into().unwrap()),
        200
    );

    let before = disk.sector;
    assert_eq!(
        mbr::resize(&mut disk, DEVICE_SECTORS, 0, 201),
        Err(MbrError::OverlappingPartitions)
    );
    assert_eq!(
        mbr::resize(&mut disk, DEVICE_SECTORS, 0, 0),
        Err(MbrError::InvalidPartition)
    );
    assert_eq!(
        mbr::resize(&mut disk, DEVICE_SECTORS, 0, 4000),
        Err(MbrError::OutsideDevice)
    );
    assert_eq!(disk.sector, before);

    mbr::resize(&mut disk, DEVICE_SECTORS, 0, 100).unwrap();
    assert_eq!(disk.sector[446 + 8..446 + 12], before[446 + 8..446 + 12]);
}

#[test]
fn delete_clears_one_entry_and_preserves_everything_else() {
    let mut disk = MockDisk::new();
    disk.add(0, 0x80, 0x0c, 100, 100);
    disk.add(1, 0, 0x83, 300, 100);
    let before = disk.sector;
    mbr::delete(&mut disk, DEVICE_SECTORS, 0).unwrap();
    assert_eq!(disk.sector[446..462], [0; 16]);
    assert_eq!(disk.sector[462..510], before[462..510]);
    assert_eq!(disk.sector[..446], before[..446]);
    assert_eq!(disk.sector[510..], [0x55, 0xaa]);
}

#[test]
fn reports_device_failures() {
    let mut disk = MockDisk::new();
    disk.fail_read = true;
    assert_eq!(
        mbr::list(&mut disk, DEVICE_SECTORS),
        Err(MbrError::ReadFailed)
    );

    disk.fail_read = false;
    disk.fail_write = true;
    assert_eq!(
        mbr::create(&mut disk, DEVICE_SECTORS, 0, false, 0x0c, 100, 100),
        Err(MbrError::WriteFailed)
    );
}
