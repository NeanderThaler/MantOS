use std::vec::Vec;

use mantos_arm_smoke::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_arm_smoke::fat32::{Fat32, Fat32Error};
use mantos_arm_smoke::filesystem::FileLogWriter;
use mantos_core::files::{FileError, ReadOnlyFileSystem};
use mantos_core::log::{LogSink, Record, CHECKSUM_LEN, HEADER_LEN, MAGIC};
use mantos_core::Diagnostic;

const PARTITION_START: u64 = 8;
const PARTITION_SECTORS: u64 = 256;
const DEVICE_SECTORS: u64 = PARTITION_START + PARTITION_SECTORS;
const FAT1_LBA: u64 = PARTITION_START + 1;
const FAT2_LBA: u64 = FAT1_LBA + 4;
const DATA_LBA: u64 = PARTITION_START + 1 + 2 * 4;
const ROOT_LBA: u64 = DATA_LBA;
const FILE_LBA: u64 = DATA_LBA + 1;
const FAT32_EOC: u32 = 0x0fff_fff8;
const MAX_CLUSTER: u32 = 248;

struct FakeDevice {
    sectors: Vec<Sector>,
    fail_read_lba: Option<u64>,
    fail_write_lba: Option<u64>,
    write_calls: usize,
}

impl FakeDevice {
    fn new(sector_count: u64) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; sector_count as usize],
            fail_read_lba: None,
            fail_write_lba: None,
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
        if self.fail_read_lba == Some(lba) {
            self.fail_read_lba = None;
            return Err(BlockError::ReadFailed);
        }
        let source = self
            .sectors
            .get(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_calls += 1;
        if self.fail_write_lba == Some(lba) {
            self.fail_write_lba = None;
            return Err(BlockError::WriteFailed);
        }
        let destination = self
            .sectors
            .get_mut(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        destination.copy_from_slice(buffer);
        Ok(())
    }
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn set_partition(sector: &mut [u8], index: usize, partition_type: u8, start: u32, count: u32) {
    let offset = 446 + index * 16;
    sector[offset] = 0x80;
    sector[offset + 4] = partition_type;
    put_u32(sector, offset + 8, start);
    put_u32(sector, offset + 12, count);
}

fn valid_mbr() -> Sector {
    let mut sector = [0; SECTOR_SIZE];
    set_partition(
        &mut sector,
        0,
        0x0c,
        PARTITION_START as u32,
        PARTITION_SECTORS as u32,
    );
    sector[510] = 0x55;
    sector[511] = 0xaa;
    sector
}

fn valid_bpb() -> Sector {
    let mut sector = [0; SECTOR_SIZE];
    sector[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put_u16(&mut sector, 11, SECTOR_SIZE as u16);
    sector[13] = 1;
    put_u16(&mut sector, 14, 1);
    sector[16] = 2;
    put_u16(&mut sector, 17, 0);
    put_u16(&mut sector, 19, 0);
    put_u32(&mut sector, 32, PARTITION_SECTORS as u32);
    put_u32(&mut sector, 36, 4);
    put_u16(&mut sector, 40, 0);
    put_u16(&mut sector, 42, 0);
    put_u32(&mut sector, 44, 2);
    sector[510] = 0x55;
    sector[511] = 0xaa;
    sector
}

fn set_fat(device: &mut FakeDevice, fat_lba: u64, cluster: u32, value: u32) {
    let offset = cluster as usize * 4;
    let lba = fat_lba + (offset / SECTOR_SIZE) as u64;
    let mut sector = device.sectors[lba as usize];
    put_u32(&mut sector, offset % SECTOR_SIZE, value);
    device.set_sector(lba, &sector);
}

fn fat_entry(device: &FakeDevice, fat_lba: u64, cluster: u32) -> u32 {
    let offset = cluster as usize * 4;
    let sector = device.sectors[(fat_lba + (offset / SECTOR_SIZE) as u64) as usize];
    get_u32(&sector, offset % SECTOR_SIZE) & 0x0fff_ffff
}

fn valid_device() -> FakeDevice {
    let mut device = FakeDevice::new(DEVICE_SECTORS);
    device.set_sector(0, &valid_mbr());
    device.set_sector(PARTITION_START, &valid_bpb());
    for fat_lba in [FAT1_LBA, FAT2_LBA] {
        set_fat(&mut device, fat_lba, 2, FAT32_EOC);
        set_fat(&mut device, fat_lba, 3, FAT32_EOC);
    }

    let mut root = [0; SECTOR_SIZE];
    root[..11].copy_from_slice(b"HELLO   TXT");
    root[11] = 0x20;
    put_u16(&mut root, 26, 3);
    put_u32(&mut root, 28, 5);
    device.set_sector(ROOT_LBA, &root);
    let mut file = [0; SECTOR_SIZE];
    file[..5].copy_from_slice(b"hello");
    device.set_sector(FILE_LBA, &file);
    device
}

fn mounted() -> Fat32<FakeDevice> {
    Fat32::mount(valid_device()).unwrap()
}

fn read_file(fat: &mut Fat32<FakeDevice>, path: &str) -> Vec<u8> {
    let mut output = vec![0u8; 8192];
    let length = ReadOnlyFileSystem::read(fat, path, &mut output).unwrap();
    output[..length].to_vec()
}

fn fat_snapshot(fat: &Fat32<FakeDevice>) -> Vec<u32> {
    (2..=MAX_CLUSTER)
        .flat_map(|cluster| {
            [
                fat_entry(fat.device(), FAT1_LBA, cluster),
                fat_entry(fat.device(), FAT2_LBA, cluster),
            ]
        })
        .collect()
}

#[test]
fn log_sink_appends_decodable_records_across_sector_boundaries() {
    let payloads = vec![
        "boot".to_owned(),
        "card: fake sectors".to_owned(),
        "fat32: first append".to_owned(),
        "fat32: second append".to_owned(),
        "x".repeat(180),
        "y".repeat(240),
        "z".repeat(240),
        "w".repeat(240),
    ];
    let records = payloads
        .iter()
        .enumerate()
        .map(|(index, payload)| {
            Record::new(
                0x4d4c_0000 + index as u32,
                index as u64,
                index as u8,
                1_000 * (index as u64 + 1),
                index as u32,
                payload.as_str(),
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    let mut sink = LogSink::new(FileLogWriter::new(mounted(), "/DIAG.LOG"));
    let mut buffer = [0u8; HEADER_LEN + 240 + CHECKSUM_LEN];

    for record in records.iter().copied() {
        let length = sink.write_record(record, &mut buffer).unwrap();
        assert_eq!(length, record.encoded_len());
    }

    let mut fat = sink.into_inner().into_inner();
    assert_eq!(fat.take_cleanup_error(), None);
    let stored = read_file(&mut fat, "/DIAG.LOG");
    assert!(stored.len() > 2 * SECTOR_SIZE);

    let mut offset = 0;
    for expected in records {
        assert!(offset + HEADER_LEN + CHECKSUM_LEN <= stored.len());
        assert_eq!(&stored[offset..offset + 4], &MAGIC[..]);
        let length = HEADER_LEN + stored[offset + 5] as usize + CHECKSUM_LEN;
        assert_eq!(length, expected.encoded_len());
        assert_eq!(
            Record::decode(&stored[offset..offset + length]).unwrap(),
            expected
        );
        offset += length;
    }
    assert_eq!(offset, stored.len());

    let allocated = (2..=MAX_CLUSTER)
        .filter(|&cluster| fat_entry(fat.device(), FAT1_LBA, cluster) != 0)
        .count();
    let log_clusters = (stored.len() + SECTOR_SIZE - 1) / SECTOR_SIZE;
    assert_eq!(allocated, 2 + log_clusters, "root and HELLO chains remain");
}

#[test]
fn invalid_log_paths_are_rejected_without_writes() {
    for (path, expected) in [
        ("/../DIAG.LOG", Fat32Error::File(FileError::InvalidPath)),
        ("/missing/DIAG.LOG", Fat32Error::File(FileError::NotFound)),
    ] {
        let fat = mounted();
        let before = fat_snapshot(&fat);
        let root_before = fat.device().sectors[ROOT_LBA as usize];
        let mut writer = FileLogWriter::new(fat, path);

        assert_eq!(
            Diagnostic::write(&mut writer, b"not persisted"),
            Err(expected)
        );
        let fat = writer.into_inner();
        assert_eq!(fat.device().write_calls, 0);
        assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
        assert_eq!(fat_snapshot(&fat), before);
    }
}

#[test]
fn log_write_propagates_backend_read_errors() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_read_lba = Some(ROOT_LBA);
    let mut writer = FileLogWriter::new(fat, "/HELLO.TXT");

    assert_eq!(
        Diagnostic::write(&mut writer, b"after"),
        Err(Fat32Error::Device(BlockError::ReadFailed))
    );
    let mut fat = writer.into_inner();
    assert_eq!(read_file(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn failed_log_append_preserves_file_and_frees_allocated_chain() {
    let record = Record::new(7, 42, 3, 1_000, 0, "before").unwrap();
    let mut sink = LogSink::new(FileLogWriter::new(mounted(), "/DIAG.LOG"));
    let mut buffer = [0u8; 128];
    sink.write_record(record, &mut buffer).unwrap();
    let mut fat = sink.into_inner().into_inner();
    let before_contents = read_file(&mut fat, "/DIAG.LOG");
    let before_fat = fat_snapshot(&fat);
    let root_before = fat.device().sectors[ROOT_LBA as usize];
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    let mut writer = FileLogWriter::new(fat, "/DIAG.LOG");

    assert_eq!(
        Diagnostic::write(&mut writer, b"after"),
        Err(Fat32Error::Device(BlockError::WriteFailed))
    );
    let mut fat = writer.into_inner();
    assert_eq!(read_file(&mut fat, "/DIAG.LOG"), before_contents);
    assert_eq!(fat_snapshot(&fat), before_fat);
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(fat.take_cleanup_error(), None);

    let mut writer = FileLogWriter::new(fat, "/DIAG.LOG");
    Diagnostic::write(&mut writer, b"after").unwrap();
    let mut fat = writer.into_inner();
    let mut expected = before_contents;
    expected.extend_from_slice(b"after");
    assert_eq!(read_file(&mut fat, "/DIAG.LOG"), expected);
}

#[test]
fn failed_log_create_rolls_back_directory_and_allocated_clusters() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    let root_before = fat.device().sectors[ROOT_LBA as usize];
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    let mut writer = FileLogWriter::new(fat, "/new.log");

    assert_eq!(
        Diagnostic::write(&mut writer, b"new record"),
        Err(Fat32Error::Device(BlockError::WriteFailed))
    );
    let mut fat = writer.into_inner();
    assert_eq!(
        ReadOnlyFileSystem::read(&mut fat, "/new.log", &mut [0u8; 32]),
        Err(FileError::NotFound)
    );
    assert_eq!(read_file(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(fat_snapshot(&fat), before);
    assert_eq!(fat.take_cleanup_error(), None);
}
