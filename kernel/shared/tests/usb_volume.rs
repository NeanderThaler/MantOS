use std::vec::Vec;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::usb_volume::{Generation, UsbVolume, UsbVolumeError};

const START: u64 = 8;
const PARTITION_SECTORS: u64 = 256;
const DEVICE_SECTORS: u64 = 400;

struct Disk {
    sectors: Vec<Sector>,
    writes: Vec<u64>,
}

impl Disk {
    fn new() -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; DEVICE_SECTORS as usize],
            writes: Vec::new(),
        }
    }

    fn set(&mut self, lba: u64, sector: &Sector) {
        self.sectors[lba as usize] = *sector;
    }
}

impl BlockDevice for Disk {
    fn sector_count(&self) -> u64 {
        self.sectors.len() as u64
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        *buffer = *self.sectors.get(lba as usize).ok_or(BlockError::OutOfBounds)?;
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        let destination = self
            .sectors
            .get_mut(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        *destination = *buffer;
        self.writes.push(lba);
        Ok(())
    }
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn partition(sector: &mut [u8], index: usize, kind: u8, start: u32, count: u32) {
    let offset = 446 + index * 16;
    sector[offset + 4] = kind;
    put32(sector, offset + 8, start);
    put32(sector, offset + 12, count);
}

fn disk() -> Disk {
    let mut disk = Disk::new();
    let mut mbr = [0; SECTOR_SIZE];
    partition(&mut mbr, 0, 0x0c, START as u32, PARTITION_SECTORS as u32);
    mbr[510..].copy_from_slice(&[0x55, 0xaa]);
    disk.set(0, &mbr);

    let mut bpb = [0; SECTOR_SIZE];
    bpb[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put16(&mut bpb, 11, SECTOR_SIZE as u16);
    bpb[13] = 1;
    put16(&mut bpb, 14, 32);
    bpb[16] = 2;
    put32(&mut bpb, 32, PARTITION_SECTORS as u32);
    put32(&mut bpb, 36, 32);
    put32(&mut bpb, 44, 2);
    put16(&mut bpb, 48, 1);
    bpb[510..].copy_from_slice(&[0x55, 0xaa]);
    disk.set(START, &bpb);

    let mut fsinfo = [0; SECTOR_SIZE];
    fsinfo[..4].copy_from_slice(b"RRaA");
    fsinfo[484..488].copy_from_slice(b"rrAa");
    put32(&mut fsinfo, 488, 160);
    put32(&mut fsinfo, 492, 3);
    fsinfo[510..].copy_from_slice(&[0x55, 0xaa]);
    disk.set(START + 1, &fsinfo);
    for fat in [START + 32, START + 64] {
        let mut sector = [0; SECTOR_SIZE];
        put32(&mut sector, 2 * 4, 0x0fff_ffff);
        disk.set(fat, &sector);
    }
    disk
}

#[test]
fn only_the_one_fat32_partition_is_accessible() {
    let state = Generation::new();
    state.attach();
    let mut fat = UsbVolume::mount(disk(), &state).unwrap();
    let device = fat.device_mut();
    assert_eq!(device.partition().start_lba(), START);
    assert_eq!(device.partition().sector_count(), PARTITION_SECTORS);

    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(device.read_sector(START, &mut output), Ok(()));
    output = [0xa5; SECTOR_SIZE];
    assert_eq!(device.read_sector(0, &mut output), Err(BlockError::OutOfBounds));
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(
        device.write_sector(START + PARTITION_SECTORS, &[0x5a; SECTOR_SIZE]),
        Err(BlockError::OutOfBounds)
    );
    assert!(device.device().writes.is_empty());

    device
        .write_sector(START + PARTITION_SECTORS - 1, &[0x5a; SECTOR_SIZE])
        .unwrap();
    assert_eq!(device.device().writes, [START + PARTITION_SECTORS - 1]);

    // A run may not leave the partition either.
    let mut two = [0x5a; 2 * SECTOR_SIZE];
    for start in [START - 1, START + PARTITION_SECTORS - 1] {
        assert_eq!(device.write_sectors(start, &two), Err(BlockError::OutOfBounds));
        assert_eq!(device.read_sectors(start, &mut two), Err(BlockError::OutOfBounds));
    }
    assert_eq!(device.device().writes.len(), 1);
}

#[test]
fn writes_update_the_fsinfo_free_cluster_count() {
    let state = Generation::new();
    state.attach();
    let mut fat = UsbVolume::mount(disk(), &state).unwrap();
    fat.write_file("/NEW.TXT", b"new").unwrap();
    fat.write_file("/TEMP.TXT", b"temp").unwrap();
    fat.delete_file("/TEMP.TXT").unwrap();
    let disk = fat.into_inner().into_inner();
    let fsinfo = &disk.sectors[(START + 1) as usize];
    assert_eq!(u32::from_le_bytes(fsinfo[488..492].try_into().unwrap()), 159);
}

#[test]
fn an_extra_partition_is_refused_even_if_it_is_not_fat32() {
    let state = Generation::new();
    state.attach();
    let mut image = disk();
    let mut mbr = image.sectors[0];
    partition(&mut mbr, 1, 0x83, 300, 50);
    image.set(0, &mbr);
    assert_eq!(
        UsbVolume::mount(image, &state).err(),
        Some(UsbVolumeError::NotSinglePartition)
    );
}

#[test]
fn selected_partition_keeps_its_slot_and_bad_bpb_does_not_block_its_sibling() {
    use mantos_core::partition::read_mbr;

    let state = Generation::new();
    state.attach();
    let mut image = disk();
    let mut mbr = image.sectors[0];
    partition(&mut mbr, 2, 0x0b, 300, 50);
    image.set(0, &mbr);
    let table = read_mbr(&mut image).unwrap();
    assert!(table.entries()[1].is_none());
    let bad = table.fat32_partition_at(2).unwrap();
    let good = table.fat32_partition_at(0).unwrap();
    assert_eq!(bad.index(), 2);
    let mut good_volume = UsbVolume::mount_partition(image, &state, good).unwrap();
    assert_eq!(good_volume.device().partition().index(), 0);
    assert_eq!(good_volume.device_mut().read_sector(300, &mut [0; SECTOR_SIZE]), Err(BlockError::OutOfBounds));
    let device = good_volume.device_mut();
    let two = [0x5a; 2 * SECTOR_SIZE];
    for (lba, bytes) in [(0, &two[..512]), (300, &two[..512]), (START + PARTITION_SECTORS - 1, &two[..])] {
        assert_eq!(device.write_sectors(lba, bytes), Err(BlockError::OutOfBounds));
    }
    assert!(device.device().writes.is_empty(), "no partial transfer may reach the disk");
    device.write_sector(START + PARTITION_SECTORS - 1, &[0xa5; SECTOR_SIZE]).unwrap();
    assert_eq!(device.device().writes, [START + PARTITION_SECTORS - 1]);
    let image = good_volume.into_inner().into_inner();
    assert!(matches!(UsbVolume::mount_partition(image, &state, bad), Err(UsbVolumeError::Fat32(_))));
}

#[test]
fn removal_fails_old_mounts_and_replug_gets_a_new_generation() {
    let state = Generation::new();
    let old_generation = state.attach();
    let mut old = UsbVolume::mount(disk(), &state).unwrap();
    state.remove();
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(
        old.device_mut().read_sector(START, &mut output),
        Err(BlockError::ReadFailed)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(
        old.device_mut().write_sector(START, &[0; SECTOR_SIZE]),
        Err(BlockError::WriteFailed)
    );
    assert!(old.device_mut().flush().is_err());

    let new_generation = state.attach();
    assert_ne!(old_generation, new_generation);
    assert_eq!(
        old.device_mut().read_sector(START, &mut output),
        Err(BlockError::ReadFailed)
    );
    let raw = old.into_inner().into_inner();
    let mut new = UsbVolume::mount(raw, &state).unwrap();
    assert_eq!(new.device_mut().generation(), new_generation);
    assert_eq!(new.device_mut().read_sector(START, &mut output), Ok(()));
}
