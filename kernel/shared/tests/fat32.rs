use std::vec::Vec;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::fat32::{DirectoryEntryInfo, Fat32, Fat32Error};
use mantos_core::files::{FileError, FileSystem, RamFileSystem, ReadOnlyFileSystem};
use mantos_core::mounted::WithMount;
use mantos_core::filesystem::WritableFileSystem;
use mantos_core::lfn::short_name_checksum;
use mantos_core::kernel_state::{self, State};
use mantos_core::partition::{BpbError, PartitionError};

const PARTITION_START: u64 = 8;
const PARTITION_SECTORS: u64 = 256;
const DEVICE_SECTORS: u64 = PARTITION_START + PARTITION_SECTORS;
const FAT1_LBA: u64 = PARTITION_START + 1;
const FAT2_LBA: u64 = FAT1_LBA + 4;
const DATA_LBA: u64 = PARTITION_START + 1 + 2 * 4;
const ROOT_LBA: u64 = DATA_LBA;
const FILE_LBA: u64 = DATA_LBA + 1;
const SECOND_PARTITION_START: u64 = 300;
const SECOND_PARTITION_SECTORS: u64 = PARTITION_SECTORS;
const SECOND_DEVICE_SECTORS: u64 = SECOND_PARTITION_START + SECOND_PARTITION_SECTORS;
const SECOND_FAT1_LBA: u64 = SECOND_PARTITION_START + 1;
const SECOND_DATA_LBA: u64 = SECOND_PARTITION_START + 1 + 2 * 4;
const FAT32_EOC: u32 = 0x0fff_fff8;
const MAX_CLUSTER: u32 = 248;

struct Device {
    sectors: Vec<Sector>,
    fail_read_lba: Option<u64>,
    fail_read_after_write: Option<(usize, u64)>,
    fail_write_lba: Option<u64>,
    fail_write_at: Option<usize>,
    fail_write_at_lba: Vec<(usize, u64)>,
    write_calls: usize,
    multi_writes: usize,
    reads: usize,
    /// Writes since the start in groups; a flush ends a group.
    groups: Vec<Vec<(u64, Sector)>>,
}

impl Device {
    fn new(sector_count: u64) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; sector_count as usize],
            fail_read_lba: None,
            fail_read_after_write: None,
            fail_write_lba: None,
            fail_write_at: None,
            fail_write_at_lba: Vec::new(),
            write_calls: 0,
            multi_writes: 0,
            reads: 0,
            groups: vec![Vec::new()],
        }
    }

    fn set_sector(&mut self, lba: u64, sector: &Sector) {
        self.sectors[lba as usize] = *sector;
    }
}

impl BlockDevice for Device {
    fn sector_count(&self) -> u64 {
        self.sectors.len() as u64
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.groups.push(Vec::new());
        Ok(())
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.reads += 1;
        if self.fail_read_lba == Some(lba) {
            return Err(BlockError::ReadFailed);
        }
        if let Some((call, failed_lba)) = self.fail_read_after_write {
            if call == self.write_calls && failed_lba == lba {
                self.fail_read_after_write = None;
                return Err(BlockError::ReadFailed);
            }
        }
        let source = self
            .sectors
            .get(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if buffer.len() > SECTOR_SIZE {
            self.multi_writes += 1;
        }
        for (index, sector) in buffer.chunks_exact(SECTOR_SIZE).enumerate() {
            self.write_sector(lba + index as u64, sector)?;
        }
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_calls += 1;
        if self.fail_write_at == Some(self.write_calls) {
            self.fail_write_at = None;
            return Err(BlockError::WriteFailed);
        }
        if let Some(index) = self
            .fail_write_at_lba
            .iter()
            .position(|(call, failed_lba)| *call == self.write_calls && *failed_lba == lba)
        {
            self.fail_write_at_lba.remove(index);
            return Err(BlockError::WriteFailed);
        }
        if self.fail_write_lba == Some(lba) {
            self.fail_write_lba = None;
            return Err(BlockError::WriteFailed);
        }
        let destination = self
            .sectors
            .get_mut(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        destination.copy_from_slice(buffer);
        self.groups.last_mut().unwrap().push((lba, *buffer));
        Ok(())
    }
}

type FakeDevice = Device;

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

fn get_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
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

fn add_partition_fixture(device: &mut FakeDevice, start: u64, name: [u8; 11], contents: &[u8]) {
    let fat1 = start + 1;
    let fat2 = fat1 + 4;
    let data = start + 9;
    for fat_lba in [fat1, fat2] {
        set_fat(device, fat_lba, 2, FAT32_EOC);
        set_fat(device, fat_lba, 3, FAT32_EOC);
    }
    let mut root = [0; SECTOR_SIZE];
    root[..11].copy_from_slice(&name);
    root[11] = 0x20;
    put_u16(&mut root, 26, 3);
    put_u32(&mut root, 28, contents.len() as u32);
    device.set_sector(data, &root);
    let mut file = [0; SECTOR_SIZE];
    file[..contents.len()].copy_from_slice(contents);
    device.set_sector(data + 1, &file);
}

fn multiple_partition_device() -> FakeDevice {
    let mut device = FakeDevice::new(SECOND_DEVICE_SECTORS);
    let mut mbr = valid_mbr();
    set_partition(
        &mut mbr,
        2,
        0x0c,
        SECOND_PARTITION_START as u32,
        SECOND_PARTITION_SECTORS as u32,
    );
    device.set_sector(0, &mbr);
    device.set_sector(PARTITION_START, &valid_bpb());
    device.set_sector(SECOND_PARTITION_START, &valid_bpb());
    add_partition_fixture(&mut device, PARTITION_START, *b"HELLO   TXT", b"hello");
    add_partition_fixture(&mut device, SECOND_PARTITION_START, *b"P3ONLY  TXT", b"p3");
    device
}

fn fill_root_through_end_slot(device: &mut FakeDevice) {
    for fat_lba in [FAT1_LBA, FAT2_LBA] {
        set_fat(device, fat_lba, 2, 4);
        set_fat(device, fat_lba, 4, FAT32_EOC);
    }

    let mut root = device.sectors[ROOT_LBA as usize];
    for index in 1..15usize {
        let offset = index * 32;
        let mut name = [b' '; 11];
        name[0] = b'F';
        name[1] = b'0' + (index / 10) as u8;
        name[2] = b'0' + (index % 10) as u8;
        name[8..11].copy_from_slice(b"TXT");
        root[offset..offset + 11].copy_from_slice(&name);
        root[offset + 11] = 0x20;
    }
    root[15 * 32..16 * 32].fill(0);
    device.set_sector(ROOT_LBA, &root);

    let mut next = [0xa5; SECTOR_SIZE];
    next[..11].copy_from_slice(b"STALE   TXT");
    next[11] = 0x20;
    device.set_sector(DATA_LBA + 2, &next);
}

#[test]
fn result_filesystem_preserves_path_type_eof_and_device_errors() {
    let mut fat = mounted();
    let mut output = [0; 8];
    assert_eq!(
        fat.read_range_result("missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(
        fat.read_range_result("", 0, &mut output),
        Err(FileError::IsDirectory)
    );
    assert_eq!(
        fat.read_range_result("HELLO.TXT/child", 0, &mut output),
        Err(FileError::NotDirectory)
    );
    assert_eq!(
        fat.read_range_result("/../HELLO.TXT", 0, &mut output),
        Err(FileError::InvalidPath)
    );
    assert_eq!(fat.read_range_result("HELLO.TXT", 5, &mut output), Ok(0));
    assert_eq!(fat.file_size_result("HELLO.TXT"), Ok(Some(5)));
    assert_eq!(fat.file_size_result("missing"), Err(FileError::NotFound));
    assert_eq!(fat.is_directory_result(""), Ok(true));
    assert_eq!(fat.is_directory_result("missing"), Ok(false));
    assert_eq!(
        fat.is_directory_result("HELLO.TXT"),
        Err(FileError::NotDirectory)
    );
    assert_eq!(
        fat.list_metadata_result("missing", &mut |_, _, _, _| {}),
        Err(FileError::NotFound)
    );

    fat.device_mut().fail_read_lba = Some(ROOT_LBA);
    assert_eq!(
        fat.read_range_result("HELLO.TXT", 0, &mut output),
        Err(FileError::Io)
    );
    assert_eq!(fat.file_size_result("HELLO.TXT"), Err(FileError::Io));
    assert_eq!(fat.is_directory_result("missing"), Err(FileError::Io));
    assert_eq!(
        fat.list_metadata_result("", &mut |_, _, _, _| {}),
        Err(FileError::Io)
    );
}

#[test]
fn a_mounted_fat32_keeps_its_detailed_results() {
    let mut files = WithMount::new(RamFileSystem::new(&[]), "sd");
    files.mount(Box::leak(Box::new(mounted())));
    let mut output = [0; 8];
    assert_eq!(files.read_range_result("/sd/HELLO.TXT", 0, &mut output), Ok(5));
    assert_eq!(&output[..5], b"hello");
    assert_eq!(
        files.read_range_result("/sd/missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(files.is_directory_result("/sd"), Ok(true));

    let mut broken = mounted();
    broken.device_mut().fail_read_lba = Some(ROOT_LBA);
    let mut files = WithMount::new(RamFileSystem::new(&[]), "sd");
    files.mount(Box::leak(Box::new(broken)));
    assert_eq!(
        files.read_range_result("/sd/HELLO.TXT", 0, &mut output),
        Err(FileError::Io)
    );
}

fn mounted() -> Fat32<FakeDevice> {
    Fat32::mount(valid_device()).unwrap()
}

fn read(fat: &mut Fat32<FakeDevice>, path: &str) -> Vec<u8> {
    let mut output = vec![0u8; 8192];
    let length = ReadOnlyFileSystem::read(fat, path, &mut output).unwrap();
    output[..length].to_vec()
}

fn append(fat: &mut Fat32<FakeDevice>, path: &str, bytes: &[u8]) -> Result<(), Fat32Error> {
    WritableFileSystem::append_file(fat, path, bytes)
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

fn add_directory(device: &mut FakeDevice) {
    let mut root = device.sectors[ROOT_LBA as usize];
    root[32..43].copy_from_slice(b"DOCS       ");
    root[32 + 11] = 0x10;
    put_u16(&mut root, 32 + 26, 4);
    device.set_sector(ROOT_LBA, &root);
    for fat_lba in [FAT1_LBA, FAT2_LBA] {
        set_fat(device, fat_lba, 4, FAT32_EOC);
        set_fat(device, fat_lba, 5, FAT32_EOC);
    }

    let mut directory = [0; SECTOR_SIZE];
    directory[..11].copy_from_slice(b"INNER   TXT");
    directory[11] = 0x20;
    put_u16(&mut directory, 26, 5);
    put_u32(&mut directory, 28, 6);
    device.set_sector(DATA_LBA + 2, &directory);
    let mut file = [0; SECTOR_SIZE];
    file[..6].copy_from_slice(b"nested");
    device.set_sector(DATA_LBA + 3, &file);
}

fn add_long_file(device: &mut FakeDevice) {
    let text = b"long-file-name.txt";
    let short = b"LONGFI~1TXT";
    let checksum = short_name_checksum(short);
    let root_lba = ROOT_LBA;
    let mut root = device.sectors[root_lba as usize];

    for (slot, sequence, chunk) in [(1usize, 0x42u8, 13usize), (2, 0x01, 0)] {
        let mut entry = [0u8; 32];
        entry[0] = sequence;
        entry[11] = 0x0f;
        entry[13] = checksum;
        let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (index, offset) in offsets.iter().enumerate() {
            let character_index = chunk + index;
            let value = if character_index < text.len() {
                text[character_index] as u16
            } else {
                0
            };
            entry[*offset..*offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        root[slot * 32..slot * 32 + 32].copy_from_slice(&entry);
    }
    root[3 * 32..3 * 32 + 11].copy_from_slice(short);
    root[3 * 32 + 11] = 0x20;
    put_u16(&mut root, 3 * 32 + 26, 4);
    put_u32(&mut root, 3 * 32 + 28, text.len() as u32);
    device.set_sector(root_lba, &root);

    for fat_lba in [FAT1_LBA, FAT2_LBA] {
        set_fat(device, fat_lba, 4, FAT32_EOC);
    }
    let mut file = [0; SECTOR_SIZE];
    file[..text.len()].copy_from_slice(text);
    device.set_sector(DATA_LBA + 2, &file);
}

#[test]
fn a_file_found_once_is_not_searched_again() {
    let mut fat = mounted();
    let mut output = [0; 8];
    let identity = FileSystem::identity(&mut fat, "hello.txt");
    assert!(identity.is_some());
    let reads = fat.device().reads;

    assert_eq!(FileSystem::identity(&mut fat, "hello.txt"), identity);
    assert!(FileSystem::is_file(&mut fat, "hello.txt"));
    assert_eq!(fat.file_size("hello.txt").unwrap(), 5);
    assert_eq!(fat.device().reads, reads);
    // Only the data, not the folder.
    assert_eq!(fat.read_file_range("hello.txt", 0, &mut output), Ok(5));
    assert_eq!(&output[..5], b"hello");
    assert_eq!(fat.device().reads, reads + 1);
}

#[test]
fn a_change_forgets_where_a_file_was() {
    let mut fat = mounted();
    assert_eq!(fat.file_size("hello.txt").unwrap(), 5);
    append(&mut fat, "hello.txt", b" again").unwrap();
    assert_eq!(fat.file_size("hello.txt").unwrap(), 11);

    fat.rename("hello.txt", "other.txt").unwrap();
    assert!(!FileSystem::is_file(&mut fat, "hello.txt"));
    assert_eq!(fat.file_size("other.txt").unwrap(), 11);
    fat.delete_file("other.txt").unwrap();
    assert!(!FileSystem::is_file(&mut fat, "other.txt"));
}

#[test]
fn a_change_through_the_device_is_seen() {
    let mut fat = mounted();
    assert_eq!(fat.file_size("hello.txt").unwrap(), 5);
    let mut root = fat.device().sectors[ROOT_LBA as usize];
    put_u32(&mut root, 28, 3);
    fat.device_mut().set_sector(ROOT_LBA, &root);
    assert_eq!(fat.file_size("hello.txt").unwrap(), 3);
}

#[test]
fn reads_and_lists_short_and_long_names() {
    let mut fat = mounted();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(read(&mut fat, "/hello.txt"), b"hello");
    let mut entries = [DirectoryEntryInfo::EMPTY; 2];
    assert_eq!(ReadOnlyFileSystem::list(&mut fat, "/", &mut entries), Ok(1));
    assert_eq!(&entries[0].name[..entries[0].name_len], b"HELLO.TXT");

    let mut device = valid_device();
    add_long_file(&mut device);
    let mut fat = Fat32::mount(device).unwrap();
    assert_eq!(read(&mut fat, "/long-file-name.txt"), b"long-file-name.txt");
    let mut entries = [DirectoryEntryInfo::EMPTY; 4];
    assert_eq!(ReadOnlyFileSystem::list(&mut fat, "/", &mut entries), Ok(2));
    assert!(entries.iter().any(|entry| {
        &entry.name[..entry.name_len] == b"long-file-name.txt" && entry.has_long_name
    }));
    assert_eq!(
        ReadOnlyFileSystem::list(&mut fat, "/", &mut entries[..1]),
        Err(FileError::OutputTooSmall)
    );
}

#[test]
fn traverses_nested_directories_and_lists_with_trailing_slash() {
    let mut device = valid_device();
    add_directory(&mut device);
    let mut fat = Fat32::mount(device).unwrap();
    assert_eq!(read(&mut fat, "/docs/inner.txt"), b"nested");
    let mut entries = [DirectoryEntryInfo::EMPTY; 1];
    assert_eq!(
        ReadOnlyFileSystem::list(&mut fat, "/docs/", &mut entries),
        Ok(1)
    );
    assert_eq!(&entries[0].name[..entries[0].name_len], b"INNER.TXT");
    assert_eq!(
        fat.read_file("/docs/inner.txt/child", &mut [0u8; 8]),
        Err(FileError::NotDirectory)
    );
}

#[test]
fn creates_and_appends_missing_and_existing_files() {
    let mut fat = mounted();
    append(&mut fat, "/notes.txt", b"first").unwrap();
    assert_eq!(read(&mut fat, "/notes.txt"), b"first");
    append(&mut fat, "/notes.txt", b" second").unwrap();
    assert_eq!(read(&mut fat, "/notes.txt"), b"first second");

    append(&mut fat, "/HELLO.TXT", b" world").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello world");
    append(&mut fat, "/empty.txt", b"").unwrap();
    assert_eq!(read(&mut fat, "/empty.txt"), b"");
}

#[test]
fn creates_a_zeroed_directory_with_dot_entries_and_mirrored_fat() {
    let mut device = valid_device();
    device.sectors[(DATA_LBA + 2) as usize].fill(0xa5);
    let mut fat = Fat32::mount(device).unwrap();

    fat.create_directory("PROJECTS").unwrap();

    assert_eq!(fat_entry(fat.device(), FAT1_LBA, 4), FAT32_EOC);
    assert_eq!(fat_entry(fat.device(), FAT2_LBA, 4), FAT32_EOC);
    let root = &fat.device().sectors[ROOT_LBA as usize];
    assert_eq!(&root[32..43], b"PROJECTS   ");
    assert_eq!(root[32 + 11], 0x10);
    assert_eq!(get_u16(root, 32 + 26), 4);
    assert_eq!(get_u32(root, 32 + 28), 0);
    assert_eq!(root[64], 0);

    let directory = &fat.device().sectors[(DATA_LBA + 2) as usize];
    assert_eq!(&directory[..11], b".          ");
    assert_eq!(&directory[32..43], b"..         ");
    for offset in [0, 32] {
        assert_eq!(directory[offset + 11], 0x10);
        assert_eq!(get_u16(directory, offset + 20), 0);
        assert_eq!(
            get_u16(directory, offset + 26),
            if offset == 0 { 4 } else { 0 }
        );
        assert_eq!(get_u32(directory, offset + 28), 0);
    }
    assert!(directory[64..].iter().all(|byte| *byte == 0));
    assert!(fat.directory_exists("/projects"));
}

#[test]
fn fat_writes_keep_active_reserved_bits_and_mirror_the_sector() {
    let mut device = valid_device();
    for (fat_lba, reserved) in [(FAT1_LBA, 0xbu32), (FAT2_LBA, 0x4)] {
        set_fat(&mut device, fat_lba, 2, (reserved << 28) | FAT32_EOC);
        set_fat(&mut device, fat_lba, 4, reserved << 28);
    }
    let mut fat = Fat32::mount(device).unwrap();

    append(&mut fat, "/NEW.TXT", b"new").unwrap();

    let active = get_u32(&fat.device().sectors[FAT1_LBA as usize], 16);
    let inactive = get_u32(&fat.device().sectors[FAT2_LBA as usize], 16);
    assert_eq!(active, 0xbfff_fff8);
    assert_eq!(inactive, active);

    fat.delete_file("/NEW.TXT").unwrap();
    let active = get_u32(&fat.device().sectors[FAT1_LBA as usize], 16);
    let inactive = get_u32(&fat.device().sectors[FAT2_LBA as usize], 16);
    assert_eq!(active, 0xb000_0000);
    assert_eq!(inactive, active);
}

#[test]
fn creates_one_directory_below_an_existing_parent() {
    let mut device = valid_device();
    add_directory(&mut device);
    let mut fat = Fat32::mount(device).unwrap();

    fat.create_directory("/docs/NEWDIR").unwrap();

    assert!(fat.directory_exists("/DOCS/NEWDIR"));
    assert_eq!(read(&mut fat, "/docs/inner.txt"), b"nested");
    let root = &fat.device().sectors[ROOT_LBA as usize];
    assert_eq!(root[32 + 11], 0x10);
    let parent = &fat.device().sectors[(DATA_LBA + 2) as usize];
    assert_eq!(&parent[32..43], b"NEWDIR     ");
    assert_eq!(parent[32 + 11], 0x10);
    assert_eq!(get_u16(parent, 32 + 26), 6);
    let new_directory = &fat.device().sectors[(DATA_LBA + 4) as usize];
    assert_eq!(get_u16(new_directory, 26), 6);
    assert_eq!(get_u16(new_directory, 32 + 26), 4);
}

#[test]
fn rejects_invalid_directory_creation_without_writing() {
    let mut fat = mounted();
    let before = fat.device().sectors.clone();
    for path in [
        "",
        "/",
        ".",
        "..",
        "docs/child",
        "/HELLO.TXT/child",
        "/HELLO.TXT",
        "/bad/name/",
        "/a\\b",
    ] {
        assert!(fat.create_directory(path).is_err(), "{path}");
    }
    assert_eq!(fat.device().sectors, before);
}

#[test]
fn failed_directory_creation_never_exposes_a_partial_directory() {
    // Two mirrored FAT writes, one new-cluster write, and the parent commit.
    for fail_at in 1..=4 {
        let mut device = valid_device();
        device.sectors[(DATA_LBA + 2) as usize].fill(0xa5);
        let root_before = device.sectors[ROOT_LBA as usize];
        let mut fat = Fat32::mount(device).unwrap();
        let fat_before = fat_snapshot(&fat);
        fat.device_mut().fail_write_at = Some(fail_at);

        assert!(fat.create_directory("/Projects").is_err(), "{fail_at}");
        assert!(!fat.directory_exists("/Projects"), "{fail_at}");
        assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello", "{fail_at}");
        assert_eq!(
            fat.device().sectors[ROOT_LBA as usize],
            root_before,
            "{fail_at}"
        );
        assert_eq!(fat_snapshot(&fat), fat_before, "{fail_at}");
    }
}

/// The root directory with place for one more entry, and no cluster after it.
fn almost_full_root() -> FakeDevice {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    for fat_lba in [FAT1_LBA, FAT2_LBA] {
        set_fat(&mut device, fat_lba, 2, FAT32_EOC);
        set_fat(&mut device, fat_lba, 4, 0);
    }
    device.sectors[ROOT_LBA as usize][15 * 32..].copy_from_slice(&[0; 32]);
    device
}

#[test]
fn a_full_directory_grows() {
    let mut fat = mounted();
    fat.create_directory("/FOLDER").unwrap();
    for index in 0..40 {
        for folder in ["", "/FOLDER"] {
            let path = std::format!("{folder}/NEW{index}.TXT");
            fat.write_file(&path, path.as_bytes()).unwrap();
        }
    }
    let mut fat = Fat32::mount(fat.into_inner()).unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    for index in 0..40 {
        for folder in ["", "/FOLDER"] {
            let path = std::format!("{folder}/NEW{index}.TXT");
            assert_eq!(read(&mut fat, &path), path.as_bytes());
        }
    }
}

#[test]
fn a_failed_write_while_a_directory_grows_loses_nothing() {
    let mut fat = Fat32::mount(almost_full_root()).unwrap();
    fat.write_file("/LAST.TXT", b"last").unwrap();
    let device = fat.into_inner();
    let mut fail_at = 0;
    loop {
        fail_at += 1;
        let mut copy = FakeDevice::new(device.sectors.len() as u64);
        copy.sectors = device.sectors.clone();
        copy.fail_write_at = Some(fail_at);
        let mut fat = Fat32::mount(copy).unwrap();
        let result = fat.write_file("/NEW.TXT", b"new");
        let finished = fat.device().fail_write_at.is_some();
        assert_eq!(result.is_ok(), finished, "{fail_at}");
        assert_eq!(fat.file_exists("/NEW.TXT"), finished, "{fail_at}");
        assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello", "{fail_at}");
        assert_eq!(read(&mut fat, "/LAST.TXT"), b"last", "{fail_at}");
        if finished {
            break;
        }
    }
    // Two FATs for the cluster and the link each, the empty cluster, and the file.
    assert!(fail_at > 6);
}

#[test]
fn grows_files_across_clusters_without_losing_old_bytes() {
    let mut fat = mounted();
    let old = vec![b'o'; 700];
    let extra = vec![b'a'; 1200];
    append(&mut fat, "/GROW.TXT", &old).unwrap();
    append(&mut fat, "/GROW.TXT", &extra).unwrap();
    let expected = old.iter().chain(extra.iter()).copied().collect::<Vec<_>>();
    assert_eq!(read(&mut fat, "/GROW.TXT"), expected);
}

#[test]
fn append_handles_sector_and_cluster_boundaries() {
    for old_len in [511usize, 512, 1024] {
        let mut fat = mounted();
        let old = vec![b'o'; old_len];
        append(&mut fat, "/BOUND.TXT", &old).unwrap();
        append(&mut fat, "/BOUND.TXT", b"xy").unwrap();
        let expected = old.iter().chain(b"xy".iter()).copied().collect::<Vec<_>>();
        assert_eq!(
            read(&mut fat, "/BOUND.TXT"),
            expected,
            "old length {old_len}"
        );
    }
}

#[test]
fn rejects_malformed_geometry_and_cluster_cycles() {
    let mut device = valid_device();
    let mut bpb = valid_bpb();
    put_u16(&mut bpb, 11, 256);
    device.set_sector(PARTITION_START, &bpb);
    assert!(matches!(
        Fat32::mount(device),
        Err(Fat32Error::Partition(PartitionError::InvalidBpb(
            BpbError::InvalidBytesPerSector(256)
        )))
    ));

    let mut device = valid_device();
    for fat_lba in [FAT1_LBA, FAT2_LBA] {
        set_fat(&mut device, fat_lba, 2, 3);
        set_fat(&mut device, fat_lba, 3, 2);
    }
    let mut fat = Fat32::mount(device).unwrap();
    let mut output = [0u8; 16];
    assert_eq!(
        fat.read_file("/HELLO.TXT", &mut output),
        Err(FileError::Corrupt)
    );
}

#[test]
fn reports_device_errors_and_partitions_outside_the_device() {
    let mut fat = mounted();
    fat.device_mut().fail_read_lba = Some(FILE_LBA);
    let mut output = [0u8; 16];
    assert_eq!(fat.read_file("/HELLO.TXT", &mut output), Err(FileError::Io));

    let mut device = valid_device();
    let mut mbr = valid_mbr();
    set_partition(&mut mbr, 0, 0x0c, PARTITION_START as u32, 1000);
    device.set_sector(0, &mbr);
    assert!(matches!(
        Fat32::mount(device),
        Err(Fat32Error::Partition(PartitionError::OutsideDevice))
    ));
}

#[test]
fn fsinfo_outside_the_volume_is_rejected_before_device_access() {
    let mut device = valid_device();
    let mut bpb = device.sectors[PARTITION_START as usize];
    put_u32(&mut bpb, 32, 100);
    put_u16(&mut bpb, 48, 200);
    device.set_sector(PARTITION_START, &bpb);
    let outside = PARTITION_START + 200;
    let mut fsinfo = [0; SECTOR_SIZE];
    fsinfo[..4].copy_from_slice(b"RRaA");
    fsinfo[484..488].copy_from_slice(b"rrAa");
    put_u32(&mut fsinfo, 488, 10);
    fsinfo[510..].copy_from_slice(&[0x55, 0xaa]);
    device.set_sector(outside, &fsinfo);
    device.fail_read_lba = Some(outside);

    assert!(matches!(
        Fat32::mount(device),
        Err(Fat32Error::Partition(PartitionError::RelativeLbaOutOfRange))
    ));
}

#[test]
fn failed_directory_commit_preserves_bytes_and_frees_new_chain() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    let extra = vec![b'x'; 700];
    assert!(append(&mut fat, "/HELLO.TXT", &extra).is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);
    assert_eq!(fat.take_cleanup_error(), None);
}

#[test]
fn failed_create_rolls_back_directory_and_allocated_clusters() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    let input = vec![b'n'; 700];
    assert!(append(&mut fat, "/notes.txt", &input).is_err());
    let mut output = [0u8; 16];
    assert_eq!(
        fat.read_file("/notes.txt", &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn failed_staging_write_preserves_old_file_and_fat() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    // The reverse-allocated chain writes its second logical sector here.
    fat.device_mut().fail_write_lba = Some(DATA_LBA + 2);
    let input = vec![b'x'; 700];
    assert!(append(&mut fat, "/HELLO.TXT", &input).is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn failed_fat_writes_roll_back_without_touching_old_file() {
    for fail_at in 1..=4 {
        let mut fat = mounted();
        let before = fat_snapshot(&fat);
        fat.device_mut().fail_write_at = Some(fail_at);
        let input = vec![b'x'; 700];
        assert!(append(&mut fat, "/HELLO.TXT", &input).is_err(), "{fail_at}");
        assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello", "{fail_at}");
        assert_eq!(fat_snapshot(&fat), before, "{fail_at}");
    }
}

/// Runs an operation and calls `check` with the disk after a power loss at every
/// point. The device may have saved any of the writes since the last flush: here
/// none, all, only one, or all but one of them.
fn lose_power(
    device: FakeDevice,
    operation: impl Fn(&mut Fat32<FakeDevice>),
    check: impl Fn(&mut Fat32<FakeDevice>),
) {
    let mut saved = device.sectors.clone();
    let mut fat = Fat32::mount(device).unwrap();
    operation(&mut fat);
    let groups = std::mem::take(&mut fat.device_mut().groups);
    let after = |saved: &[Sector], writes: &[(u64, Sector)], kept: &dyn Fn(usize) -> bool| {
        let mut device = FakeDevice::new(saved.len() as u64);
        device.sectors = saved.to_vec();
        for (index, (lba, sector)) in writes.iter().enumerate() {
            if kept(index) {
                device.set_sector(*lba, sector);
            }
        }
        check(&mut Fat32::mount(device).unwrap());
    };
    for writes in groups {
        for end in 0..=writes.len() {
            after(&saved, &writes[..end], &|_| true);
            for one in 0..end {
                after(&saved, &writes[..end], &|index| index == one);
                after(&saved, &writes[..end], &|index| index != one);
            }
        }
        for (lba, sector) in &writes {
            saved[*lba as usize] = *sector;
        }
    }
}

#[test]
fn file_copy_power_loss_never_exposes_a_partial_file() {
    let mut fat = mounted();
    let original = b"complete source";
    fat.write_file("/HELLO.TXT", original).unwrap();
    let mut device = fat.into_inner();
    device.groups = vec![Vec::new()];
    lose_power(
        device,
        |fat| fat.copy_file("/HELLO.TXT", "/NEW.TXT").unwrap(),
        |fat| {
            assert_eq!(read(fat, "/HELLO.TXT"), original);
            if fat.file_exists("/NEW.TXT") {
                assert_eq!(read(fat, "/NEW.TXT"), original);
            }
        },
    );
}

#[test]
fn kernel_state_power_loss_keeps_a_complete_record() {
    let mut fat = mounted();
    fat.create_directory("/MantOS").unwrap();
    fat.create_directory("/MantOS/kernel").unwrap();
    let old = State::stable(4, 0, 1, 3);
    fat.write_file(kernel_state::PATH, &old.encode()).unwrap();
    let new = State::stable(5, 3, 0, 4);
    let mut device = fat.into_inner();
    device.groups = vec![Vec::new()];
    lose_power(
        device,
        |fat| kernel_state::write_state(fat, new).unwrap(),
        |fat| {
            let found = kernel_state::read_state(fat);
            assert!(found == Some(old) || found == Some(new));
        },
    );
}

#[test]
fn a_power_loss_leaves_the_old_or_the_new_file() {
    let new = vec![b'n'; 3 * SECTOR_SIZE];
    let old = vec![b'o'; 2 * SECTOR_SIZE];
    let mut fat = mounted();
    fat.write_file("/HELLO.TXT", &old).unwrap();
    let mut device = fat.into_inner();
    device.groups = vec![Vec::new()];
    let sectors = device.sectors.clone();
    let start = || {
        let mut device = FakeDevice::new(sectors.len() as u64);
        device.sectors = sectors.clone();
        device
    };
    let content = |fat: &mut Fat32<FakeDevice>, path: &str| {
        let mut output = vec![0; 4 * SECTOR_SIZE];
        fat.read_file(path, &mut output)
            .ok()
            .map(|length| output[..length].to_vec())
    };

    lose_power(
        start(),
        |fat| fat.write_file("/HELLO.TXT", &new).unwrap(),
        |fat| {
            let found = content(fat, "/HELLO.TXT").expect("the file is readable");
            assert!(found == old || found == new);
        },
    );
    lose_power(
        start(),
        |fat| fat.write_file("/OTHER.TXT", &new).unwrap(),
        |fat| {
            assert_eq!(content(fat, "/HELLO.TXT").as_ref(), Some(&old));
            assert!(
                !fat.file_exists("/OTHER.TXT") || content(fat, "/OTHER.TXT").as_ref() == Some(&new)
            );
        },
    );
    let full = || {
        let mut fat = Fat32::mount(almost_full_root()).unwrap();
        fat.write_file("/LAST.TXT", &old).unwrap();
        let mut device = FakeDevice::new(DEVICE_SECTORS);
        device.sectors = fat.into_inner().sectors.clone();
        device
    };
    lose_power(
        full(),
        |fat| fat.write_file("/OTHER.TXT", &new).unwrap(),
        |fat| {
            assert_eq!(content(fat, "/LAST.TXT").as_ref(), Some(&old));
            assert!(
                !fat.file_exists("/OTHER.TXT") || content(fat, "/OTHER.TXT").as_ref() == Some(&new)
            );
            fat.write_file("/AFTER.TXT", &new).unwrap();
            assert_eq!(content(fat, "/AFTER.TXT").as_ref(), Some(&new));
        },
    );
    lose_power(
        start(),
        |fat| fat.create_directory("/FOLDER").unwrap(),
        |fat| {
            assert_eq!(content(fat, "/HELLO.TXT").as_ref(), Some(&old));
            if fat.directory_exists("/FOLDER") {
                fat.write_file("/FOLDER/NEW.TXT", &new).unwrap();
                assert_eq!(content(fat, "/FOLDER/NEW.TXT").as_ref(), Some(&new));
            }
        },
    );
    // Freed clusters are used again at once.
    lose_power(
        start(),
        |fat| {
            fat.delete_file("/HELLO.TXT").unwrap();
            fat.write_file("/OTHER.TXT", &new).unwrap();
        },
        |fat| {
            assert!(
                !fat.file_exists("/HELLO.TXT") || content(fat, "/HELLO.TXT").as_ref() == Some(&old)
            );
            assert!(
                !fat.file_exists("/OTHER.TXT") || content(fat, "/OTHER.TXT").as_ref() == Some(&new)
            );
        },
    );
}

#[test]
fn failed_directory_write_and_chain_rollback_preserve_absence() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let root_before = device.sectors[ROOT_LBA as usize];
    let mut fat = Fat32::mount(device).unwrap();
    // Allocation uses two FAT writes and staging uses one. The marker write
    // succeeds, the directory commit fails, and its restoration succeeds. The
    // first rollback write then fails.
    fat.device_mut()
        .fail_write_at_lba
        .extend([(5, ROOT_LBA), (7, FAT1_LBA)]);

    assert_eq!(
        append(&mut fat, "/NEWFILE.TXT", b"new"),
        Err(Fat32Error::RollbackFailed)
    );
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(
        fat.read_file("/NEWFILE.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert!(fat_entry(fat.device(), FAT1_LBA, 3) >= FAT32_EOC);
    assert!(fat_entry(fat.device(), FAT2_LBA, 3) >= FAT32_EOC);
    // The failed first cleanup write leaves the unreferenced chain allocated;
    // no partially freed chain is exposed through the directory.
    assert_ne!(fat_entry(fat.device(), FAT1_LBA, 5), 0);
    assert_ne!(fat_entry(fat.device(), FAT2_LBA, 5), 0);
    assert_eq!(fat.take_cleanup_error(), None);
}

#[test]
fn failed_marker_write_and_chain_rollback_preserve_absence() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let root_before = device.sectors[ROOT_LBA as usize];
    let next_before = device.sectors[(DATA_LBA + 2) as usize];
    let mut fat = Fat32::mount(device).unwrap();
    // The marker write is call four. Fail it and the first chain-cleanup write.
    fat.device_mut()
        .fail_write_at_lba
        .extend([(4, DATA_LBA + 2), (5, FAT1_LBA)]);

    assert_eq!(
        append(&mut fat, "/NEWFILE.TXT", b"new"),
        Err(Fat32Error::RollbackFailed)
    );
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(fat.device().sectors[(DATA_LBA + 2) as usize], next_before);
    assert_eq!(
        fat.read_file("/NEWFILE.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert!(fat_entry(fat.device(), FAT1_LBA, 3) >= FAT32_EOC);
    assert!(fat_entry(fat.device(), FAT2_LBA, 3) >= FAT32_EOC);
    // Cleanup stopped at its first failed write; do not assume the chain was
    // freed or that either FAT copy was restored.
    assert_ne!(fat_entry(fat.device(), FAT1_LBA, 5), 0);
}

#[test]
fn preexisting_zero_marker_skips_prepare_write() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let mut next = device.sectors[(DATA_LBA + 2) as usize];
    next[..32].fill(0xa5);
    next[0] = 0;
    device.set_sector(DATA_LBA + 2, &next);
    let root_before = device.sectors[ROOT_LBA as usize];
    let mut fat = Fat32::mount(device).unwrap();
    // With no marker write needed, the directory commit is call four and the
    // first cleanup write is call five. Both fail without exposing the file.
    fat.device_mut()
        .fail_write_at_lba
        .extend([(4, ROOT_LBA), (5, FAT1_LBA)]);

    assert_eq!(
        append(&mut fat, "/NEWFILE.TXT", b"new"),
        Err(Fat32Error::RollbackFailed)
    );
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(fat.device().sectors[(DATA_LBA + 2) as usize], next);
    assert_eq!(
        fat.read_file("/NEWFILE.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
    assert_ne!(fat_entry(fat.device(), FAT1_LBA, 5), 0);
    assert_ne!(fat_entry(fat.device(), FAT2_LBA, 5), 0);
}

#[test]
fn mounts_selected_third_partition_with_absolute_lbas() {
    assert!(matches!(
        Fat32::mount(multiple_partition_device()),
        Err(Fat32Error::Partition(
            PartitionError::MultipleFat32Partitions
        ))
    ));

    let mut fat = Fat32::mount_partition_at(multiple_partition_device(), 2).unwrap();
    assert_eq!(fat.geometry().partition().index(), 2);
    assert_eq!(
        fat.geometry().partition().start_lba(),
        SECOND_PARTITION_START
    );
    assert_eq!(
        fat.geometry().data_start_absolute_lba().unwrap(),
        SECOND_DATA_LBA
    );
    assert_eq!(read(&mut fat, "/P3ONLY.TXT"), b"p3");
    assert_eq!(
        fat.read_file("/HELLO.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );

    let p1_root = fat.device().sectors[ROOT_LBA as usize];
    append(&mut fat, "/NEW.TXT", b"new").unwrap();
    assert_eq!(read(&mut fat, "/NEW.TXT"), b"new");
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], p1_root);

    let mut entries = [DirectoryEntryInfo::EMPTY; 2];
    assert_eq!(ReadOnlyFileSystem::list(&mut fat, "/", &mut entries), Ok(2));
    let new_cluster = entries[1].first_cluster;
    assert!(fat_entry(fat.device(), SECOND_FAT1_LBA, new_cluster) >= FAT32_EOC);
    assert_eq!(fat_entry(fat.device(), FAT1_LBA, new_cluster), 0);
}

#[test]
fn mount_first_valid_selects_the_first_valid_partition_with_absolute_lbas() {
    assert!(matches!(
        Fat32::mount(multiple_partition_device()),
        Err(Fat32Error::Partition(
            PartitionError::MultipleFat32Partitions
        ))
    ));

    let mut fat = Fat32::mount_first_valid(multiple_partition_device()).unwrap();
    assert_eq!(fat.geometry().partition().index(), 0);
    assert_eq!(fat.geometry().partition().start_lba(), PARTITION_START);
    assert_eq!(fat.geometry().data_start_absolute_lba().unwrap(), DATA_LBA);
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(
        fat.read_file("/P3ONLY.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );

    let first_root = fat.device().sectors[ROOT_LBA as usize];
    let second_root = fat.device().sectors[SECOND_DATA_LBA as usize];
    append(&mut fat, "/NEW.TXT", b"new").unwrap();
    assert_eq!(read(&mut fat, "/NEW.TXT"), b"new");
    assert_ne!(fat.device().sectors[ROOT_LBA as usize], first_root);
    assert_eq!(fat.device().sectors[SECOND_DATA_LBA as usize], second_root);

    let mut entries = [DirectoryEntryInfo::EMPTY; 2];
    assert_eq!(ReadOnlyFileSystem::list(&mut fat, "/", &mut entries), Ok(2));
    let new_cluster = entries[1].first_cluster;
    assert!(fat_entry(fat.device(), FAT1_LBA, new_cluster) >= FAT32_EOC);
    assert_eq!(fat_entry(fat.device(), SECOND_FAT1_LBA, new_cluster), 0);

    let mut device = multiple_partition_device();
    put_u16(&mut device.sectors[PARTITION_START as usize], 11, 256);
    let mut fat = Fat32::mount_first_valid(device).unwrap();
    assert_eq!(fat.geometry().partition().index(), 2);
    assert_eq!(
        fat.geometry().partition().start_lba(),
        SECOND_PARTITION_START
    );
    assert_eq!(
        fat.geometry().data_start_absolute_lba().unwrap(),
        SECOND_DATA_LBA
    );
    assert_eq!(read(&mut fat, "/P3ONLY.TXT"), b"p3");
    assert_eq!(
        fat.read_file("/HELLO.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
}

#[test]
fn creates_at_final_directory_slot_and_marks_next_sector_end() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let next_before = device.sectors[(DATA_LBA + 2) as usize];
    let mut fat = Fat32::mount(device).unwrap();

    append(&mut fat, "/NEWFILE.TXT", b"new").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(read(&mut fat, "/NEWFILE.TXT"), b"new");
    let mut entries = [DirectoryEntryInfo::EMPTY; 17];
    let count = ReadOnlyFileSystem::list(&mut fat, "/", &mut entries).unwrap();
    assert_eq!(count, 16);
    assert_eq!(&entries[0].name[..entries[0].name_len], b"HELLO.TXT");
    assert_eq!(&entries[15].name[..entries[15].name_len], b"NEWFILE.TXT");
    assert!(!entries[..count]
        .iter()
        .any(|entry| &entry.name[..entry.name_len] == b"STALE.TXT"));

    let next = fat.device().sectors[(DATA_LBA + 2) as usize];
    assert!(next[..32].iter().all(|byte| *byte == 0));
    assert_eq!(&next[32..], &next_before[32..]);
}

#[test]
fn failed_marker_write_preserves_original_directory() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let root_before = device.sectors[ROOT_LBA as usize];
    let next_before = device.sectors[(DATA_LBA + 2) as usize];
    let mut fat = Fat32::mount(device).unwrap();
    let fat_before = fat_snapshot(&fat);
    fat.device_mut().fail_write_lba = Some(DATA_LBA + 2);

    assert!(matches!(
        append(&mut fat, "/NEWFILE.TXT", b"new"),
        Err(Fat32Error::Device(BlockError::WriteFailed))
    ));
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(fat.device().sectors[(DATA_LBA + 2) as usize], next_before);
    assert_eq!(fat_snapshot(&fat), fat_before);
    assert_eq!(
        fat.read_file("/NEWFILE.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
}

#[test]
fn failed_cross_sector_commit_restores_end_marker() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let root_before = device.sectors[ROOT_LBA as usize];
    let next_before = device.sectors[(DATA_LBA + 2) as usize];
    let mut fat = Fat32::mount(device).unwrap();
    let fat_before = fat_snapshot(&fat);
    // The marker write succeeds, then the directory commit fails without
    // modifying the commit sector. This is error rollback, not a torn-write or
    // power-loss simulation.
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);

    assert_eq!(
        append(&mut fat, "/NEWFILE.TXT", b"new"),
        Err(Fat32Error::Device(BlockError::WriteFailed))
    );
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_eq!(fat.device().sectors[(DATA_LBA + 2) as usize], next_before);
    assert_eq!(
        fat.read_file("/NEWFILE.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
    assert_eq!(fat_snapshot(&fat), fat_before);
}

#[test]
fn failed_end_marker_restoration_reports_rollback_failure() {
    let mut device = valid_device();
    fill_root_through_end_slot(&mut device);
    let root_before = device.sectors[ROOT_LBA as usize];
    let next_before = device.sectors[(DATA_LBA + 2) as usize];
    let mut fat = Fat32::mount(device).unwrap();
    let fat_before = fat_snapshot(&fat);
    // Commit and marker restoration both fail. Chain rollback still succeeds,
    // but the prepared next-sector marker cannot be restored.
    fat.device_mut()
        .fail_write_at_lba
        .extend([(5, ROOT_LBA), (6, DATA_LBA + 2)]);

    assert_eq!(
        append(&mut fat, "/NEWFILE.TXT", b"new"),
        Err(Fat32Error::RollbackFailed)
    );
    assert_eq!(fat.device().sectors[ROOT_LBA as usize], root_before);
    assert_ne!(fat.device().sectors[(DATA_LBA + 2) as usize], next_before);
    assert!(fat.device().sectors[(DATA_LBA + 2) as usize][..32]
        .iter()
        .all(|byte| *byte == 0));
    assert_eq!(
        fat.read_file("/NEWFILE.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );
    assert_eq!(fat_snapshot(&fat), fat_before);
    assert_eq!(fat.take_cleanup_error(), None);
}

#[test]
fn post_commit_cleanup_errors_are_not_overwritten() {
    let mut fat = mounted();
    let mut expected = b"hello".to_vec();
    expected.extend_from_slice(&vec![b'x'; 700]);
    // The first old-chain cleanup write fails after the directory commit.
    fat.device_mut().fail_write_at_lba.extend([(6, FAT1_LBA)]);
    assert_eq!(fat.write_file("/HELLO.TXT", &expected), Ok(()));
    assert_eq!(read(&mut fat, "/HELLO.TXT"), expected);

    // The first old-chain cleanup write of the second replacement fails at write thirteen.
    fat.device_mut().fail_write_at_lba.extend([(13, FAT1_LBA)]);
    expected.push(b'z');
    assert_eq!(fat.write_file("/HELLO.TXT", &expected), Ok(()));
    assert_eq!(read(&mut fat, "/HELLO.TXT"), expected);
    assert_eq!(
        fat.take_cleanup_error(),
        Some(Fat32Error::Device(BlockError::WriteFailed))
    );
    assert_eq!(fat.take_cleanup_error(), None);
}

#[test]
fn large_new_file_uses_sector_runs() {
    let mut fat = mounted();
    fat.write_file("/BIG.TXT", &vec![0x5a; 8 * SECTOR_SIZE])
        .unwrap();
    assert!(fat.device().multi_writes > 0);
}

#[test]
fn unaligned_append_uses_sector_runs() {
    let mut fat = mounted();
    fat.write_file("/APPEND.TXT", &vec![b'o'; 100]).unwrap();
    fat.device_mut().multi_writes = 0;
    let input = vec![b'n'; 1536];
    fat.append_file("/APPEND.TXT", &input).unwrap();

    let mut expected = vec![b'o'; 100];
    expected.extend_from_slice(&input);
    assert_eq!(read(&mut fat, "/APPEND.TXT"), expected);
    assert!(fat.device().multi_writes > 0);
}

#[test]
fn an_append_does_not_copy_the_file() {
    let mut fat = mounted();
    let mut expected = vec![b'o'; 100 * SECTOR_SIZE - 5];
    fat.write_file("/APPEND.TXT", &expected).unwrap();
    // Within the last sector, across its end, and exactly behind it.
    for length in [3, 2, 1, SECTOR_SIZE, 2 * SECTOR_SIZE - 1] {
        fat.device_mut().write_calls = 0;
        let input = vec![b'a' + (length % 26) as u8; length];
        fat.append_file("/APPEND.TXT", &input).unwrap();
        expected.extend_from_slice(&input);
        // At most three sectors of data, both FATs twice, and the entry.
        let writes = fat.device().write_calls;
        assert!(writes <= 8, "{writes} writes for {length} bytes");
        let mut output = vec![0; expected.len()];
        assert_eq!(fat.read_file("/APPEND.TXT", &mut output), Ok(expected.len()));
        assert!(output == expected, "after {length} bytes");
    }
}

#[test]
fn positional_writes_overwrite_in_place_and_zero_fill() {
    let mut fat = mounted();
    let old = vec![0x11; 3 * SECTOR_SIZE];
    fat.write_file("/POS.TXT", &old).unwrap();
    let first = fat.file_runs("/POS.TXT", &mut |_, _| {}).unwrap();
    assert_eq!(first, old.len() as u64);
    let input = vec![0x22; SECTOR_SIZE + 7];
    fat.write_at("/POS.TXT", SECTOR_SIZE as u64 - 3, &input).unwrap();
    let mut expected = old.clone();
    expected.splice(SECTOR_SIZE - 3..SECTOR_SIZE - 3 + input.len(), input.iter().copied());
    assert_eq!(read(&mut fat, "/POS.TXT"), expected);
    fat.write_at("/POS.TXT", expected.len() as u64 + 3, b"x").unwrap();
    expected.extend_from_slice(&[0, 0, 0, b'x']);
    assert_eq!(read(&mut fat, "/POS.TXT"), expected);
    assert!(fat.write_at("/POS.TXT", u64::MAX, b"x").is_err());
}

#[test]
fn a_failed_positional_overwrite_keeps_the_old_file() {
    let mut fat = mounted();
    let old = b"hello".to_vec();
    fat.write_file("/HELLO.TXT", &old).unwrap();
    let before = fat_snapshot(&fat);
    let fail_at = fat.device().write_calls + 1;
    fat.device_mut().fail_write_at = Some(fail_at);
    assert!(fat.write_at("/HELLO.TXT", 1, b"ELL").is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), old);
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn a_full_disk_refuses_a_positional_gap_without_changing_the_file() {
    let mut fat = mounted();
    let chunk = vec![0x5a; SECTOR_SIZE];
    for _ in 0..1024 {
        if fat.append_file("/FILL.TXT", &chunk).is_err() {
            break;
        }
    }
    assert!(fat.file_exists("/FILL.TXT"));
    assert!(fat.append_file("/FILL.TXT", &chunk).is_err(), "the volume is not full");
    let old = read(&mut fat, "/HELLO.TXT");
    assert!(fat.write_at("/HELLO.TXT", old.len() as u64 + SECTOR_SIZE as u64, b"x").is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), old);
}

#[test]
fn positional_overwrite_power_loss_never_tears_a_sector() {
    let old = vec![0x11; 4 * SECTOR_SIZE];
    let input = vec![0x22; 2 * SECTOR_SIZE];
    let mut expected = old.clone();
    expected.splice(SECTOR_SIZE - 3..SECTOR_SIZE - 3 + input.len(), input.iter().copied());
    let mut fat = mounted();
    fat.write_file("/POS.TXT", &old).unwrap();
    let mut device = FakeDevice::new(DEVICE_SECTORS);
    device.sectors = fat.into_inner().sectors;
    lose_power(
        device,
        |fat| fat.write_at("/POS.TXT", SECTOR_SIZE as u64 - 3, &input).unwrap(),
        |fat| {
            let actual = read(fat, "/POS.TXT");
            assert_eq!(actual.len(), old.len());
            for ((before, after), wanted) in old.chunks(SECTOR_SIZE).zip(actual.chunks(SECTOR_SIZE)).zip(expected.chunks(SECTOR_SIZE)) {
                assert!(before == after || wanted == after);
            }
        },
    );
}

#[test]
fn an_append_that_loses_power_keeps_the_old_or_has_the_new_size() {
    let old = vec![0x11; 3 * SECTOR_SIZE - 7];
    let input = vec![0x22; 2 * SECTOR_SIZE];
    let mut fat = mounted();
    fat.write_file("/HELLO.TXT", &old).unwrap();
    let mut device = FakeDevice::new(DEVICE_SECTORS);
    device.sectors = fat.into_inner().sectors;
    let new = [&old[..], &input].concat();
    lose_power(
        device,
        |fat| fat.append_file("/HELLO.TXT", &input).unwrap(),
        |fat| {
            let mut output = vec![0; 8 * SECTOR_SIZE];
            let length = fat.read_file("/HELLO.TXT", &mut output).unwrap();
            assert!(output[..length] == old || output[..length] == new);
        },
    );
}

#[test]
fn ranged_reads_cross_sector_and_cluster_boundaries() {
    let mut fat = mounted();
    let input: Vec<u8> = (0..8 * SECTOR_SIZE).map(|index| index as u8).collect();
    fat.write_file("/BIG.TXT", &input).unwrap();
    for offset in [0usize, 1, 511, 512, 513, 4095, 4096, 4097] {
        let mut output = [0u8; 37];
        let length = fat
            .read_file_range("/BIG.TXT", offset as u64, &mut output)
            .unwrap();
        let start = offset.min(input.len());
        let end = (offset + output.len()).min(input.len());
        assert_eq!(&output[..length], &input[start..end], "offset {offset}");
    }
}

#[test]
fn large_file_power_loss_keeps_old_or_complete_new_content() {
    let input = vec![0x5a; 8 * SECTOR_SIZE];
    lose_power(
        valid_device(),
        |fat| fat.write_file("/BIG.TXT", &input).unwrap(),
        |fat| {
            assert_eq!(read(fat, "/HELLO.TXT"), b"hello");
            if fat.file_exists("/BIG.TXT") {
                assert_eq!(read(fat, "/BIG.TXT"), input);
            }
        },
    );
}

#[test]
fn large_replacement_power_loss_keeps_old_or_new_content() {
    let old = vec![0x11; 8 * SECTOR_SIZE];
    let new = vec![0x22; 8 * SECTOR_SIZE];
    let mut fat = mounted();
    fat.write_file("/HELLO.TXT", &old).unwrap();
    let mut device = fat.into_inner();
    device.groups = vec![Vec::new()];
    let sectors = device.sectors.clone();
    let start = || {
        let mut copy = FakeDevice::new(DEVICE_SECTORS);
        copy.sectors = sectors.clone();
        copy
    };
    lose_power(
        start(),
        |fat| fat.write_file("/HELLO.TXT", &new).unwrap(),
        |fat| {
            let mut output = vec![0; 8 * SECTOR_SIZE];
            let length = fat.read_file("/HELLO.TXT", &mut output).unwrap();
            let content = &output[..length];
            assert!(content == old || content == new);
        },
    );
}

#[test]
fn delete_frees_space_and_leaves_other_files() {
    let mut fat = mounted();
    assert!(fat.delete_file("/hello.txt").is_ok());
    assert!(!fat.file_exists("/HELLO.TXT"));
    assert_eq!(fat_entry(fat.device(), FAT1_LBA, 3), 0);
    assert_eq!(fat_entry(fat.device(), FAT2_LBA, 3), 0);
    assert_eq!(fat_entry(fat.device(), FAT1_LBA, 2), FAT32_EOC);
    assert!(fat.delete_file("/hello.txt").is_err());
    assert!(fat.delete_file("/").is_err());
}

#[test]
fn delete_removes_long_name_entries() {
    let mut device = valid_device();
    add_long_file(&mut device);
    let mut fat = Fat32::mount(device).unwrap();
    assert!(fat.delete_file("/long-file-name.txt").is_ok());
    assert!(!fat.file_exists("/long-file-name.txt"));
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_entry(fat.device(), FAT1_LBA, 4), 0);
    let root = fat.device().sectors[ROOT_LBA as usize];
    assert_eq!(root[0], b'H');
    assert_eq!(root[32], 0xe5);
    assert_eq!(root[64], 0xe5);
    assert_eq!(root[96], 0xe5);
}

#[test]
fn delete_interruption_never_frees_a_linked_chain() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    assert!(fat.delete_file("/HELLO.TXT").is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);

    let mut fat = mounted();
    fat.device_mut().fail_write_at = Some(2);
    assert!(fat.delete_file("/HELLO.TXT").is_ok());
    assert!(!fat.file_exists("/HELLO.TXT"));
    assert_eq!(fat.device().sectors[ROOT_LBA as usize][0], 0xe5);
    assert_ne!(fat_entry(fat.device(), FAT1_LBA, 3), 0);
    assert_eq!(
        fat.take_cleanup_error(),
        Some(Fat32Error::Device(BlockError::WriteFailed))
    );
}

#[derive(Clone)]
enum ModelOperation {
    Write(String, Vec<u8>),
    Append(String, Vec<u8>),
    Delete(String),
    MakeDirectory(String),
    RenameFile(String, String),
    RenameDirectory(String, String),
    SetLength(String, u64),
    DeleteDirectory(String),
}

fn next_random(random: &mut u64) -> u64 {
    *random ^= *random << 13;
    *random ^= *random >> 7;
    *random ^= *random << 17;
    *random
}

fn random_operation(
    files: &[(String, Vec<u8>)],
    directories: &[String],
    random: &mut u64,
) -> ModelOperation {
    let choice = next_random(random) % 7;
    let path = format!("/F{}.TXT", next_random(random) % 4);
    let length = (next_random(random) % 1200) as usize;
    let mut data = vec![0u8; length];
    for byte in &mut data {
        *byte = next_random(random) as u8;
    }
    if choice == 2 && !files.is_empty() {
        let index = next_random(random) as usize % files.len();
        return ModelOperation::Delete(files[index].0.clone());
    }
    if choice == 3 {
        for name in ["/D0", "/D1"] {
            if !directories.iter().any(|directory| directory == name) {
                return ModelOperation::MakeDirectory(name.to_string());
            }
        }
    }
    if choice == 4 && !files.is_empty() {
        let source = files[next_random(random) as usize % files.len()].0.clone();
        for index in 0..4 {
            let destination = format!("/R{index}.LONG NAME");
            if !files.iter().any(|(name, _)| name == &destination)
                && !directories.iter().any(|name| name == &destination)
                && source != destination
            {
                return ModelOperation::RenameFile(source, destination);
            }
        }
    }
    if choice == 5 && !files.is_empty() {
        let source = files[next_random(random) as usize % files.len()].0.clone();
        return ModelOperation::SetLength(source, (next_random(random) % 1200) as u64);
    }
    if choice == 6 && !directories.is_empty() {
        let source = directories[next_random(random) as usize % directories.len()].clone();
        if next_random(random) % 2 == 0 {
            return ModelOperation::DeleteDirectory(source);
        }
        for index in 0..4 {
            let destination = format!("/M{index}");
            if !directories.iter().any(|name| name == &destination)
                && !files.iter().any(|(name, _)| name == &destination)
                && source != destination
            {
                return ModelOperation::RenameDirectory(source, destination);
            }
        }
    }
    let append = choice == 1
        && files
            .iter()
            .any(|(name, old)| name == &path && old.len().saturating_add(data.len()) <= 4000);
    if append {
        ModelOperation::Append(path, data)
    } else {
        ModelOperation::Write(path, data)
    }
}

fn apply_operation(fat: &mut Fat32<FakeDevice>, operation: &ModelOperation) {
    match operation {
        ModelOperation::Write(path, data) => fat.write_file(path, data).unwrap(),
        ModelOperation::Append(path, data) => fat.append_file(path, data).unwrap(),
        ModelOperation::Delete(path) => fat.delete_file(path).unwrap(),
        ModelOperation::MakeDirectory(path) => fat.create_directory(path).unwrap(),
        ModelOperation::RenameFile(from, to) | ModelOperation::RenameDirectory(from, to) => {
            fat.rename(from, to).unwrap()
        }
        ModelOperation::SetLength(path, length) => fat.set_length(path, *length).unwrap(),
        ModelOperation::DeleteDirectory(path) => fat.delete_file(path).unwrap(),
    }
}

fn model_apply(
    files: &mut Vec<(String, Vec<u8>)>,
    directories: &mut Vec<String>,
    operation: &ModelOperation,
) {
    match operation {
        ModelOperation::Write(path, data) => {
            if let Some((_, old)) = files.iter_mut().find(|(name, _)| name == path) {
                *old = data.clone();
            } else {
                files.push((path.clone(), data.clone()));
            }
        }
        ModelOperation::Append(path, data) => {
            if let Some((_, old)) = files.iter_mut().find(|(name, _)| name == path) {
                old.extend_from_slice(data);
            } else {
                files.push((path.clone(), data.clone()));
            }
        }
        ModelOperation::Delete(path) => files.retain(|(name, _)| name != path),
        ModelOperation::MakeDirectory(path) => directories.push(path.clone()),
        ModelOperation::RenameFile(from, to) => {
            if let Some((name, _)) = files.iter_mut().find(|(name, _)| name == from) {
                *name = to.clone();
            }
        }
        ModelOperation::RenameDirectory(from, to) => {
            if let Some(name) = directories.iter_mut().find(|name| *name == from) {
                *name = to.clone();
            }
        }
        ModelOperation::SetLength(path, length) => {
            if let Some((_, old)) = files.iter_mut().find(|(name, _)| name == path) {
                old.resize(*length as usize, 0);
            }
        }
        ModelOperation::DeleteDirectory(path) => directories.retain(|name| name != path),
    }
}

fn content_if_exists(fat: &mut Fat32<FakeDevice>, path: &str) -> Option<Vec<u8>> {
    let mut output = vec![0u8; 8192];
    match fat.read_file(path, &mut output) {
        Ok(length) => Some(output[..length].to_vec()),
        Err(FileError::NotFound) => None,
        Err(error) => panic!("{path}: {error:?}"),
    }
}

fn check_model_power(
    fat: &mut Fat32<FakeDevice>,
    before_files: &[(String, Vec<u8>)],
    after_files: &[(String, Vec<u8>)],
    before_directories: &[String],
    after_directories: &[String],
) {
    let mut paths = before_files
        .iter()
        .chain(after_files.iter())
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    for path in paths {
        let before = before_files
            .iter()
            .find(|(name, _)| name == &path)
            .map(|(_, data)| data.clone());
        let after = after_files
            .iter()
            .find(|(name, _)| name == &path)
            .map(|(_, data)| data.clone());
        let actual = content_if_exists(fat, &path);
        assert!(actual == before || actual == after, "{path}");
    }
    let mut directories = before_directories
        .iter()
        .chain(after_directories.iter())
        .cloned()
        .collect::<Vec<_>>();
    directories.sort();
    directories.dedup();
    for path in directories {
        let before = before_directories.iter().any(|directory| directory == &path);
        let after = after_directories.iter().any(|directory| directory == &path);
        assert!(fat.directory_exists(&path) == before || fat.directory_exists(&path) == after);
    }
}

fn check_fat(fat: &mut Fat32<FakeDevice>) {
    let mut owned = Vec::new();
    let mut pending = vec![String::new()];
    let mut visited = Vec::new();
    while let Some(path) = pending.pop() {
        if visited.contains(&path) {
            continue;
        }
        visited.push(path.clone());
        let list_path = if path.is_empty() {
            "/".to_string()
        } else {
            path.clone()
        };
        let mut entries = [DirectoryEntryInfo::EMPTY; 256];
        let count = fat.list_directory(&list_path, &mut entries).unwrap();
        for info in &entries[..count] {
            let name = String::from_utf8_lossy(&info.name[..info.name_len]);
            if name == "." || name == ".." {
                continue;
            }
            let child = if path.is_empty() {
                format!("/{name}")
            } else {
                format!("{path}/{name}")
            };
            let required = (info.file_size as usize).div_ceil(SECTOR_SIZE);
            if info.first_cluster == 0 {
                assert_eq!(required, 0, "{child}");
            } else {
                let mut cluster = info.first_cluster;
                let mut steps = 0usize;
                loop {
                    assert!((2..=MAX_CLUSTER).contains(&cluster), "{child}");
                    assert!(
                        !owned.contains(&cluster),
                        "cluster {cluster} is in two chains"
                    );
                    owned.push(cluster);
                    steps += 1;
                    assert!(steps <= MAX_CLUSTER as usize, "cycle in {child}");
                    let next = fat_entry(fat.device(), FAT1_LBA, cluster);
                    assert_ne!(next, 0, "free cluster {cluster} in {child}");
                    if next >= FAT32_EOC {
                        break;
                    }
                    assert!((2..=MAX_CLUSTER).contains(&next), "{child}");
                    cluster = next;
                }
                assert!(steps >= required, "short chain in {child}");
            }
            if info.attributes & 0x10 != 0 {
                pending.push(child);
            }
        }
    }
}

#[test]
fn long_names_round_trip_with_unique_short_aliases() {
    let mut fat = mounted();
    fat.write_file("/Grüße und ein langer Name.txt", b"umlaut").unwrap();
    fat.write_file("/Grüße und ein anderer langer Name.txt", b"second").unwrap();
    fat.write_file("/lower.txt", b"lower").unwrap();
    fat.write_file("/123456789012", b"thirteen").unwrap();
    let root = &fat.device().sectors[ROOT_LBA as usize];
    let long_entries = root.chunks_exact(32).filter(|entry| entry[11] == 0x0f).count();
    assert!(long_entries >= 3, "a 13-character name needs a terminator slot");
    fat.write_file("/x", b"short").unwrap();
    assert_eq!(read(&mut fat, "/GRÜßE UND EIN LANGER NAME.TXT"), b"umlaut");
    assert_eq!(read(&mut fat, "/Grüße und ein anderer langer Name.txt"), b"second");
    assert_eq!(read(&mut fat, "/LOWER.TXT"), b"lower");
    let mut entries = [DirectoryEntryInfo::EMPTY; 16];
    let count = fat.list_directory("/", &mut entries).unwrap();
    assert!(entries[..count].iter().any(|entry| {
        &entry.name[..entry.name_len] == "Grüße und ein langer Name.txt".as_bytes()
            && entry.has_long_name
    }));
    fat.write_file("/a much longer name than the previous one.txt", b"long").unwrap();
    fat.write_file("/short long name.txt", b"short").unwrap();
    fat.write_file("/tilde~name with a long suffix.txt", b"tilde").unwrap();
    let mut entries = [DirectoryEntryInfo::EMPTY; 16];
    let count = fat.list_directory("/", &mut entries).unwrap();
    assert!(entries[..count].iter().any(|entry| {
        &entry.name[..entry.name_len] == b"short long name.txt"
    }));
    let root = &fat.device().sectors[ROOT_LBA as usize];
    assert!(root.chunks_exact(32).any(|entry| {
        entry[0] != 0 && entry[0] != 0xe5 && entry[11] == 0x20
            && entry[..11].windows(2).any(|pair| pair == b"~1")
    }));
    assert!(root.chunks_exact(32).any(|entry| {
        entry[0] != 0 && entry[0] != 0xe5 && entry[11] == 0x20
            && &entry[..11] == b"LOWER   TXT" && entry[12] & 0x18 == 0x18
    }));
}

#[test]
fn a_short_name_of_a_long_one_is_taken() {
    let mut fat = mounted();
    fat.write_file("/letter to somebody.txt", b"long").unwrap();
    assert_eq!(read(&mut fat, "/LETTER~1.TXT"), b"long", "both names lead to it");
    assert!(fat.rename("/HELLO.TXT", "/letter~1.txt").is_err());
    fat.write_file("/letter~1.txt", b"new").unwrap();
    assert_eq!(read(&mut fat, "/letter to somebody.txt"), b"new");
    let mut entries = [DirectoryEntryInfo::EMPTY; 8];
    assert_eq!(fat.list_directory("/", &mut entries), Ok(2));
}

#[test]
fn a_remembered_end_is_not_used_for_another_file() {
    let mut fat = mounted();
    let piece = |byte: u8| vec![byte; SECTOR_SIZE + 100];
    fat.write_file("/first", &piece(1)).unwrap();
    append(&mut fat, "/first", &piece(2)).unwrap();
    fat.write_file("/between", &piece(9)).unwrap();
    append(&mut fat, "/first", &piece(3)).unwrap();
    assert_eq!(read(&mut fat, "/first"), [piece(1), piece(2), piece(3)].concat());
    // The next file gets the same clusters in another order, and the same size.
    fat.delete_file("/first").unwrap();
    fat.write_file("/second", &[piece(4), piece(5), piece(6)].concat()).unwrap();
    append(&mut fat, "/second", &piece(7)).unwrap();
    let expected = [piece(4), piece(5), piece(6), piece(7)].concat();
    assert_eq!(read(&mut fat, "/second"), expected);
    fat.set_length("/second", 700).unwrap();
    append(&mut fat, "/second", &piece(8)).unwrap();
    assert_eq!(read(&mut fat, "/second"), [&expected[..700], &piece(8)].concat());
    assert_eq!(read(&mut fat, "/between"), piece(9));
}

#[test]
fn many_similar_names_get_different_short_ones() {
    let mut fat = mounted();
    fat.create_directory("/many").unwrap();
    for number in 0..40 {
        fat.write_file(&format!("/many/source file {number}.rs"), b"").unwrap();
    }
    let mut short = Vec::new();
    for sector in &fat.device().sectors[DATA_LBA as usize..] {
        for entry in sector.chunks_exact(32) {
            if entry[11] == 0x20 && &entry[8..11] == b"RS " {
                short.push(entry[..11].to_vec());
            }
        }
    }
    assert_eq!(short.len(), 40);
    short.sort();
    short.dedup();
    assert_eq!(short.len(), 40, "two files have the same short name");
    for number in 0..40 {
        assert!(fat.file_exists(&format!("/many/source file {number}.rs")));
    }
}

#[test]
fn rubbish_behind_the_end_of_a_directory_stays_hidden() {
    let mut fat = mounted();
    let mut device = {
        fat.write_file("/A", b"").unwrap();
        fat.into_inner()
    };
    // Everything after the end mark looks like files.
    let root = &mut device.sectors[ROOT_LBA as usize];
    let end = root.chunks_exact(32).position(|entry| entry[0] == 0).unwrap();
    for index in end + 1..16 {
        root[index * 32..index * 32 + 11].copy_from_slice(b"RUBBISH TXT");
        root[index * 32 + 11] = 0x20;
    }
    device.groups = vec![Vec::new()];
    lose_power(
        device,
        |fat| fat.write_file("/a rather long name.txt", b"x").unwrap(),
        |fat| assert!(!fat.file_exists("/RUBBISH.TXT")),
    );
}

#[test]
fn maximum_long_name_grows_the_root_and_round_trips() {
    let mut fat = mounted();
    let name = "ü".repeat(255);
    let path = std::format!("/{name}");
    fat.write_file(&path, b"maximum").unwrap();
    assert_eq!(read(&mut fat, &path), b"maximum");
    let mut entries = [DirectoryEntryInfo::EMPTY; 8];
    let count = fat.list_directory("/", &mut entries).unwrap();
    assert!(entries[..count].iter().any(|entry| {
        entry.has_long_name && &entry.name[..entry.name_len] == name.as_bytes()
    }));
    assert!(fat.delete_file(&path).is_ok());
    fat.write_file(&path, b"reused").unwrap();
    assert_eq!(read(&mut fat, &path), b"reused");
}

#[test]
fn long_name_input_validation_covers_fat_forbidden_names() {
    let mut fat = mounted();
    let before = fat.device().sectors.clone();
    for name in [
        "", ".", "..", "bad/name", "bad\\name", "bad:name", "bad*name",
        "trailing.", "trailing ", "line\nbreak",
    ] {
        assert!(fat.write_file(&std::format!("/{name}"), b"x").is_err(), "{name}");
    }
    assert!(fat.write_file(&format!("/{}", "x".repeat(256)), b"x").is_err());
    assert!(fat.write_file(&format!("/{}", "ü".repeat(256)), b"x").is_err());
    assert!(fat.device().sectors == before, "a refused name changed the disk");
    assert!(fat.write_file(&format!("/{}", "ü".repeat(255)), b"x").is_ok());
    assert!(fat.file_exists(&format!("/{}", "ü".repeat(255))));
}

#[test]
fn rename_moves_files_and_folders_and_resize_preserves_prefix() {
    let mut fat = mounted();
    fat.create_directory("/A").unwrap();
    fat.create_directory("/B").unwrap();
    fat.write_file("/A/old name.txt", b"abcdef").unwrap();
    fat.rename("/A/old name.txt", "/B/new name.txt").unwrap();
    assert!(!fat.file_exists("/A/old name.txt"));
    assert_eq!(read(&mut fat, "/B/new name.txt"), b"abcdef");
    fat.set_length("/B/new name.txt", 3).unwrap();
    assert_eq!(read(&mut fat, "/B/new name.txt"), b"abc");
    fat.set_length("/B/new name.txt", 512).unwrap();
    fat.set_length("/B/new name.txt", 3).unwrap();
    fat.set_length("/B/new name.txt", 700).unwrap();
    let mut output = vec![0; 700];
    assert_eq!(fat.read_file("/B/new name.txt", &mut output), Ok(700));
    assert_eq!(&output[..3], b"abc");
    assert!(output[3..].iter().all(|byte| *byte == 0));

    fat.create_directory("/C").unwrap();
    fat.rename("/B", "/C/moved").unwrap();
    assert!(fat.directory_exists("/C/moved"));
    assert!(!fat.directory_exists("/B"));
    assert!(fat.delete_file("/C/moved/new name.txt").is_ok());
    assert!(fat.delete_file("/C/moved").is_ok());
    assert!(!fat.directory_exists("/C/moved"));
}

#[test]
fn rename_power_loss_never_loses_both_names() {
    let mut fat = mounted();
    fat.write_file("/old long name.txt", b"content").unwrap();
    let mut device = fat.into_inner();
    device.groups = vec![Vec::new()];
    let mut short_snapshot = FakeDevice::new(device.sectors.len() as u64);
    short_snapshot.sectors = device.sectors.clone();
    lose_power(
        device,
        |fat| fat.rename("/old long name.txt", "/new long name.txt").unwrap(),
        |fat| {
            assert_eq!(read(fat, "/HELLO.TXT"), b"hello");
            let old = fat.file_exists("/old long name.txt");
            let new = fat.file_exists("/new long name.txt");
            assert!(old || new);
            if old {
                assert_eq!(read(fat, "/old long name.txt"), b"content");
            }
            if new {
                assert_eq!(read(fat, "/new long name.txt"), b"content");
            }
        },
    );
    lose_power(
        short_snapshot,
        |fat| fat.rename("/old long name.txt", "/new.txt").unwrap(),
        |fat| {
            let old = fat.file_exists("/old long name.txt");
            let new = fat.file_exists("/new.txt");
            assert!(old || new, "both names disappeared");
            if old {
                assert_eq!(read(fat, "/old long name.txt"), b"content");
            }
            if new {
                assert_eq!(read(fat, "/new.txt"), b"content");
            }
        },
    );
}

#[test]
fn resize_at_an_old_cluster_boundary_preserves_the_prefix() {
    let mut fat = mounted();
    let old = vec![b'x'; 2 * SECTOR_SIZE];
    fat.write_file("/boundary.txt", &old).unwrap();
    fat.set_length("/boundary.txt", SECTOR_SIZE as u64).unwrap();
    assert_eq!(read(&mut fat, "/boundary.txt"), old[..SECTOR_SIZE]);
}

#[test]
fn deleted_slot_creation_power_loss_never_exposes_an_alias() {
    let mut fat = mounted();
    fat.write_file("/old long name.txt", b"content").unwrap();
    assert!(fat.delete_file("/old long name.txt").is_ok());
    let deleted = fat.device().sectors[ROOT_LBA as usize][32..96]
        .iter()
        .filter(|byte| **byte == 0xe5)
        .count();
    assert!(deleted >= 2);
    fat.write_file("/new long name.txt", b"new").unwrap();
    let root = &fat.device().sectors[ROOT_LBA as usize];
    assert!(root[32..96].iter().any(|byte| *byte != 0 && *byte != 0xe5));
    let mut device = fat.into_inner();
    device.groups = vec![Vec::new()];
    lose_power(
        device,
        |fat| fat.write_file("/new long name.txt", b"new").unwrap(),
        |fat| {
            assert_eq!(read(fat, "/HELLO.TXT"), b"hello");
            if fat.file_exists("/new long name.txt") {
                assert_eq!(read(fat, "/new long name.txt"), b"new");
            }
        },
    );
}

#[test]
fn resize_power_loss_keeps_old_or_complete_new_contents() {
    let old = vec![b'o'; 3 * SECTOR_SIZE];
    let mut fat = mounted();
    fat.write_file("/HELLO.TXT", &old).unwrap();
    let device = fat.into_inner();
    for length in [3usize, 700, 1500] {
        let mut extended = old.clone();
        extended.resize(length, 0);
        let expected = extended;
        let previous = old.clone();
        let mut snapshot = FakeDevice::new(device.sectors.len() as u64);
        snapshot.sectors = device.sectors.clone();
        lose_power(
            snapshot,
            move |fat| fat.set_length("/HELLO.TXT", length as u64).unwrap(),
            move |fat| {
                let mut output = vec![0; 3 * SECTOR_SIZE + 1500];
                let found = fat.read_file("/HELLO.TXT", &mut output).unwrap();
                let found = &output[..found];
                assert!(found == previous || found == expected);
            },
        );
    }
}

#[cfg(unix)]
struct FileDevice {
    file: std::fs::File,
    sectors: u64,
}

#[cfg(unix)]
impl BlockDevice for FileDevice {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.file.sync_all().map_err(|_| BlockError::WriteFailed)
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        use std::os::unix::fs::FileExt;
        self.file
            .read_exact_at(buffer, lba * SECTOR_SIZE as u64)
            .map_err(|_| BlockError::ReadFailed)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        use std::os::unix::fs::FileExt;
        self.file
            .write_all_at(buffer, lba * SECTOR_SIZE as u64)
            .map_err(|_| BlockError::WriteFailed)
    }
}

#[cfg(unix)]
#[test]
fn foreign_fat_tools_accept_long_names() {
    use mantos_core::partition::Partition;
    use std::process::Command;

    for sectors_per_cluster in [1, 8] {
        let bytes = if sectors_per_cluster == 1 { 64 * 1024 * 1024 } else { 512 * 1024 * 1024 };
        let path = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("foreign-fat32-{sectors_per_cluster}.img"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(bytes + SECTOR_SIZE as u64).unwrap();
        drop(file);
        let status = Command::new("mkfs.fat")
            .arg("-F")
            .arg("32")
            .arg("-s")
            .arg(sectors_per_cluster.to_string())
            .arg("--offset=1")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let device = FileDevice { file, sectors: (bytes + SECTOR_SIZE as u64) / SECTOR_SIZE as u64 };
        let partition = Partition::new(0, 0x0c, 1, device.sectors - 1).unwrap();
        let mut fat = Fat32::mount_partition(device, partition).unwrap();
        fat.create_directory("/foreign folder").unwrap();
        fat.write_file("/foreign folder/foreign long name.txt", b"foreign").unwrap();
        for length in [13, 26, 39, 52, 255] {
            let name = "x".repeat(length);
            fat.write_file(&format!("/foreign folder/{name}"), b"boundary")
                .unwrap();
        }
        fat.rename(
            "/foreign folder/foreign long name.txt",
            "/foreign folder/renamed long name.txt",
        )
        .unwrap();
        fat.set_length("/foreign folder/renamed long name.txt", 1000)
            .unwrap();
        let device = fat.into_inner();
        device.file.sync_all().unwrap();
        drop(device);
        let check_path = path.with_extension("partition.img");
        let mut input = std::fs::File::open(&path).unwrap();
        let mut output_file = std::fs::File::create(&check_path).unwrap();
        std::io::Seek::seek(&mut input, std::io::SeekFrom::Start(SECTOR_SIZE as u64)).unwrap();
        std::io::copy(&mut input, &mut output_file).unwrap();
        drop(output_file);
        let status = Command::new("fsck.fat")
            .arg("-n")
            .arg(&check_path)
            .status()
            .unwrap();
        assert!(status.success(), "fsck failed for {sectors_per_cluster} sectors/cluster");
        let output = Command::new("mdir")
            .arg("-s")
            .arg("-i")
            .arg(&check_path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let listing = String::from_utf8_lossy(&output.stdout);
        assert!(listing.contains("renamed long name.txt"), "{listing}");
        for length in [13, 26, 39, 52, 255] {
            assert!(listing.contains(&"x".repeat(length)), "{listing}");
        }
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(check_path);
    }
}

#[test]
fn randomized_operations_match_model_and_survive_power_loss() {
    for seed in 1..=4u64 {
        let mut random = seed.wrapping_mul(0x9e3779b97f4a7c15);
        let mut fat = mounted();
        let mut files = vec![("/HELLO.TXT".to_string(), b"hello".to_vec())];
        let mut directories = Vec::new();
        let power_step = 20 + seed as usize % 50;
        for step in 0..100 {
            let operation = random_operation(&files, &directories, &mut random);
            if step == power_step {
                let before_files = files.clone();
                let before_directories = directories.clone();
                let mut after_files = files.clone();
                let mut after_directories = directories.clone();
                model_apply(&mut after_files, &mut after_directories, &operation);
                let mut snapshot = FakeDevice::new(fat.device().sectors.len() as u64);
                snapshot.sectors = fat.device().sectors.clone();
                snapshot.groups = vec![Vec::new()];
                let loss_operation = operation.clone();
                let check_before_files = before_files.clone();
                let check_after_files = after_files.clone();
                let check_before_directories = before_directories.clone();
                let check_after_directories = after_directories.clone();
                lose_power(
                    snapshot,
                    move |fat| apply_operation(fat, &loss_operation),
                    move |fat| {
                        check_fat(fat);
                        check_model_power(
                            fat,
                            &check_before_files,
                            &check_after_files,
                            &check_before_directories,
                            &check_after_directories,
                        );
                    },
                );
                apply_operation(&mut fat, &operation);
                files = after_files;
                directories = after_directories;
            } else {
                apply_operation(&mut fat, &operation);
                model_apply(&mut files, &mut directories, &operation);
            }
            for (path, expected) in &files {
                assert_eq!(read(&mut fat, path), *expected, "seed {seed}, step {step}");
            }
            for path in ["/HELLO.TXT", "/F0.TXT", "/F1.TXT", "/F2.TXT", "/F3.TXT"] {
                if !files.iter().any(|(name, _)| name == path) {
                    assert!(!fat.file_exists(path), "seed {seed}, step {step}");
                }
            }
            for path in ["/D0", "/D1"] {
                assert_eq!(
                    fat.directory_exists(path),
                    directories.iter().any(|name| name == path)
                );
            }
        }
        check_fat(&mut fat);
    }
}
