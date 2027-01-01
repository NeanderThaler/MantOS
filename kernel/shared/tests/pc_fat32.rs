use std::vec::Vec;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::fat32::{DirectoryEntryInfo, Fat32, Fat32Error};
use mantos_core::files::{FileError, ReadOnlyFileSystem};
use mantos_core::lfn::short_name_checksum;
use mantos_core::partition::PartitionError;

const SECTOR_COUNT: usize = 4096;
const PARTITION_LBA: u64 = 2048;
const PARTITION_SECTORS: u32 = 2048;
const FAT_LBA: u64 = PARTITION_LBA + 1;
const FAT2_LBA: u64 = FAT_LBA + 16;
const DATA_LBA: u64 = PARTITION_LBA + 33;
const ROOT_LBA: u64 = DATA_LBA;
const FAT32_EOC: u32 = 0x0fff_fff8;

#[test]
fn bios_prefix_limits_staging_allocations_and_restores_normal_limit() {
    let mut fat = Fat32::mount(MockDisk::new()).unwrap();
    // 33 sectors of metadata, then the root and the existing hello file.
    let used = 35;
    assert_eq!(fat.within_prefix(used, |fat| fat.write_file("/stage", b"new")),
               Ok(Err(Fat32Error::NoSpace)));
    assert_eq!(fat.file_size("/hello.txt"), Ok(5));
    assert_eq!(fat.file_size("/stage"), Err(Fat32Error::File(FileError::NotFound)));
    fat.write_file("/stage", b"new").unwrap();
    assert_eq!(fat.within_prefix(used, |_| ()), Err(Fat32Error::NoSpace));
}

#[test]
fn bios_selector_overwrite_leaves_directory_sector_untouched() {
    let mut fat = Fat32::mount(MockDisk::new()).unwrap();
    let old = [1; SECTOR_SIZE];
    let new = [2; SECTOR_SIZE];
    fat.write_file("/boot.st8", &old).unwrap();
    let before = fat.device().bytes.clone();
    let writes = fat.device().write_count;
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    fat.overwrite_file_sector("/boot.st8", &new).unwrap();
    assert_eq!(fat.device().write_count - writes, 1);
    let root = ROOT_LBA as usize * SECTOR_SIZE;
    assert_eq!(&fat.device().bytes[root..root + SECTOR_SIZE], &before[root..root + SECTOR_SIZE]);
    let mut readback = [0; SECTOR_SIZE];
    assert_eq!(fat.read_file("/boot.st8", &mut readback), Ok(SECTOR_SIZE));
    assert_eq!(readback, new);
}

struct MockDisk {
    bytes: Vec<u8>,
    read_count: usize,
    write_count: usize,
    fail_write_at: Option<usize>,
    fail_write_lba: Option<u64>,
    fail_fat_write: bool,
    fail_data_write: bool,
    fail_write_after_root: bool,
    fail_next_write: bool,
}

impl MockDisk {
    fn new() -> Self {
        let mut disk = Self {
            bytes: vec![0; SECTOR_COUNT * SECTOR_SIZE],
            read_count: 0,
            write_count: 0,
            fail_write_at: None,
            fail_write_lba: None,
            fail_fat_write: false,
            fail_data_write: false,
            fail_write_after_root: false,
            fail_next_write: false,
        };
        disk.bytes[510] = 0x55;
        disk.bytes[511] = 0xaa;
        set_partition(&mut disk.bytes, 0, PARTITION_LBA as u32, PARTITION_SECTORS);
        write_partition(
            &mut disk.bytes,
            PARTITION_LBA,
            PARTITION_SECTORS,
            16,
            *b"HELLO   TXT",
            b"hello",
        );
        disk
    }

    fn fat_entry_at(&self, fat_lba: u64, cluster: u32) -> u32 {
        get_u32(
            &self.bytes,
            (fat_lba as usize) * SECTOR_SIZE + cluster as usize * 4,
        ) & 0x0fff_ffff
    }

    fn root_entry_offset(&self, short_name: &[u8; 11]) -> Option<usize> {
        let root = ROOT_LBA as usize * SECTOR_SIZE;
        (0..SECTOR_SIZE / 32)
            .find(|index| {
                let offset = root + index * 32;
                self.bytes[offset] != 0
                    && self.bytes[offset] != 0xe5
                    && self.bytes[offset + 11] != 0x0f
                    && &self.bytes[offset..offset + 11] == short_name
            })
            .map(|index| root + index * 32)
    }
}

impl BlockDevice for MockDisk {
    fn sector_count(&self) -> u64 {
        (self.bytes.len() / SECTOR_SIZE) as u64
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        let start = sector_offset(lba, self.sector_count())?;
        let source = self
            .bytes
            .get(start..start + SECTOR_SIZE)
            .ok_or(BlockError::OutOfBounds)?;
        self.read_count += 1;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        let start = sector_offset(lba, self.sector_count())?;
        self.write_count += 1;
        if self.fail_next_write {
            self.fail_next_write = false;
            return Err(BlockError::WriteFailed);
        }
        if self.fail_write_at == Some(self.write_count) {
            self.fail_write_at = None;
            return Err(BlockError::WriteFailed);
        }
        if self.fail_write_lba == Some(lba) {
            self.fail_write_lba = None;
            return Err(BlockError::WriteFailed);
        }
        if self.fail_fat_write && lba < DATA_LBA {
            self.fail_fat_write = false;
            return Err(BlockError::WriteFailed);
        }
        if self.fail_data_write && lba > ROOT_LBA {
            self.fail_data_write = false;
            return Err(BlockError::WriteFailed);
        }
        let destination = self
            .bytes
            .get_mut(start..start + SECTOR_SIZE)
            .ok_or(BlockError::OutOfBounds)?;
        destination.copy_from_slice(buffer);
        if lba == ROOT_LBA && self.fail_write_after_root {
            self.fail_write_after_root = false;
            self.fail_next_write = true;
        }
        Ok(())
    }
}

fn sector_offset(lba: u64, sector_count: u64) -> Result<usize, BlockError> {
    if lba >= sector_count {
        return Err(BlockError::OutOfBounds);
    }
    let start = lba
        .checked_mul(SECTOR_SIZE as u64)
        .ok_or(BlockError::OffsetOverflow)?;
    let end = start
        .checked_add(SECTOR_SIZE as u64)
        .ok_or(BlockError::OffsetOverflow)?;
    let start = usize::try_from(start).map_err(|_| BlockError::OffsetOverflow)?;
    usize::try_from(end).map_err(|_| BlockError::OffsetOverflow)?;
    Ok(start)
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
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

fn set_partition(bytes: &mut [u8], index: usize, start: u32, count: u32) {
    let offset = 446 + index * 16;
    bytes[offset] = 0x80;
    bytes[offset + 4] = 0x0c;
    put32(bytes, offset + 8, start);
    put32(bytes, offset + 12, count);
}

fn set_fat(bytes: &mut [u8], fat_lba: u64, cluster: u32, value: u32) {
    let offset = cluster as usize * 4;
    let lba = fat_lba + (offset / SECTOR_SIZE) as u64;
    put32(
        bytes,
        lba as usize * SECTOR_SIZE + offset % SECTOR_SIZE,
        value,
    );
}

fn write_partition(
    bytes: &mut [u8],
    start: u64,
    total_sectors: u32,
    fat_size: u32,
    name: [u8; 11],
    contents: &[u8],
) {
    let bpb = start as usize * SECTOR_SIZE;
    bytes[bpb..bpb + 3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put16(bytes, bpb + 11, SECTOR_SIZE as u16);
    bytes[bpb + 13] = 1;
    put16(bytes, bpb + 14, 1);
    bytes[bpb + 16] = 2;
    put16(bytes, bpb + 17, 0);
    put16(bytes, bpb + 19, 0);
    put32(bytes, bpb + 32, total_sectors);
    put32(bytes, bpb + 36, fat_size);
    put16(bytes, bpb + 40, 0);
    put16(bytes, bpb + 42, 0);
    put32(bytes, bpb + 44, 2);
    bytes[bpb + 510] = 0x55;
    bytes[bpb + 511] = 0xaa;

    let fat1 = start + 1;
    let fat2 = fat1 + fat_size as u64;
    let data = start + 1 + 2 * fat_size as u64;
    for fat_lba in [fat1, fat2] {
        set_fat(bytes, fat_lba, 2, FAT32_EOC);
        set_fat(bytes, fat_lba, 3, FAT32_EOC);
    }
    let root = data as usize * SECTOR_SIZE;
    bytes[root..root + 11].copy_from_slice(&name);
    bytes[root + 11] = 0x20;
    put16(bytes, root + 26, 3);
    put32(bytes, root + 28, contents.len() as u32);
    let file = (data + 1) as usize * SECTOR_SIZE;
    bytes[file..file + contents.len()].copy_from_slice(contents);
}

fn raw_long_entry(
    bytes: &mut [u8],
    slot: usize,
    text: &[u8],
    short: &[u8; 11],
    number: usize,
) {
    let total = (text.len() + 12) / 13;
    let checksum = short_name_checksum(short);
    let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    for sequence in 1..=total {
        let at = (slot + total - sequence) * 32;
        bytes[at] = sequence as u8 | if sequence == total { 0x40 } else { 0 };
        bytes[at + 11] = 0x0f;
        bytes[at + 13] = checksum;
        for (index, offset) in offsets.iter().enumerate() {
            let character = (sequence - 1) * 13 + index;
            let value = if character < text.len() { text[character] as u16 } else { 0 };
            put16(bytes, at + *offset, value);
        }
    }
    let at = (slot + total) * 32;
    bytes[at..at + 11].copy_from_slice(short);
    bytes[at + 11] = 0x20;
    put16(bytes, at + 22, (12 << 11) | (34 << 5) | 28);
    put16(bytes, at + 24, ((2024 - 1980) << 9) | (2 << 5) | 29);
    put16(bytes, at + 26, 0);
    put32(bytes, at + 28, number as u32);
}

fn mounted() -> Fat32<MockDisk> {
    Fat32::mount_first_valid(MockDisk::new()).unwrap()
}

fn read(fat: &mut Fat32<MockDisk>, path: &str) -> Vec<u8> {
    let mut output = vec![0; 8192];
    let length = fat.read_file(path, &mut output).unwrap();
    output[..length].to_vec()
}

fn append(fat: &mut Fat32<MockDisk>, path: &str, bytes: &[u8]) -> Result<(), Fat32Error> {
    fat.append_file(path, bytes)
}

fn fat_copy_snapshot(fat: &Fat32<MockDisk>, fat_lba: u64) -> Vec<u32> {
    let last = fat.geometry().cluster_count() as u32 + 1;
    (2..=last)
        .map(|cluster| fat.device().fat_entry_at(fat_lba, cluster))
        .collect()
}

fn fat_snapshot(fat: &Fat32<MockDisk>) -> Vec<u32> {
    let mut snapshot = fat_copy_snapshot(fat, FAT_LBA);
    snapshot.extend(fat_copy_snapshot(fat, FAT2_LBA));
    snapshot
}

fn file_chain(fat: &Fat32<MockDisk>, fat_lba: u64) -> Vec<u32> {
    let offset = fat.device().root_entry_offset(b"HELLO   TXT").unwrap();
    let mut cluster = (fat.device().bytes[offset + 26] as u32)
        | ((fat.device().bytes[offset + 27] as u32) << 8)
        | ((fat.device().bytes[offset + 20] as u32) << 16)
        | ((fat.device().bytes[offset + 21] as u32) << 24);
    let mut chain = Vec::new();
    let mut terminated = false;
    for _ in 0..128 {
        assert!(chain.len() < 128, "cluster cycle");
        chain.push(cluster);
        let next = fat.device().fat_entry_at(fat_lba, cluster);
        if next >= FAT32_EOC {
            terminated = true;
            break;
        }
        assert!(next >= 2, "invalid next cluster {next}");
        cluster = next;
    }
    assert!(terminated, "cluster chain did not terminate");
    chain
}

fn assert_chain(fat: &Fat32<MockDisk>, fat_lba: u64, expected_len: usize) {
    let chain = file_chain(fat, fat_lba);
    assert_eq!(chain.len(), expected_len);
    for pair in chain.windows(2) {
        assert_eq!(fat.device().fat_entry_at(fat_lba, pair[0]), pair[1]);
    }
}

fn assert_mirrored_chain(fat: &Fat32<MockDisk>, expected_len: usize) {
    assert_chain(fat, FAT_LBA, expected_len);
    assert_chain(fat, FAT2_LBA, expected_len);
}

fn assert_old_chain_freed(fat: &Fat32<MockDisk>, old: &[u32], new: &[u32]) {
    for cluster in old {
        if !new.contains(cluster) {
            assert_eq!(fat.device().fat_entry_at(FAT_LBA, *cluster), 0);
            assert_eq!(fat.device().fat_entry_at(FAT2_LBA, *cluster), 0);
        }
    }
}

fn multiple_partition_device(invalid_first: bool) -> MockDisk {
    let mut disk = MockDisk {
        bytes: vec![0; 600 * SECTOR_SIZE],
        read_count: 0,        write_count: 0,
        fail_write_at: None,
        fail_write_lba: None,
        fail_fat_write: false,
        fail_data_write: false,
        fail_write_after_root: false,
        fail_next_write: false,
    };
    disk.bytes[510] = 0x55;
    disk.bytes[511] = 0xaa;
    set_partition(&mut disk.bytes, 0, 8, 256);
    set_partition(&mut disk.bytes, 2, 300, 256);
    write_partition(&mut disk.bytes, 8, 256, 4, *b"HELLO   TXT", b"hello");
    write_partition(&mut disk.bytes, 300, 256, 4, *b"P3ONLY  TXT", b"p3");
    if invalid_first {
        put16(&mut disk.bytes, 8 * SECTOR_SIZE + 11, 256);
    }
    disk
}

#[test]
fn shared_read_only_adapter_reports_results_and_errors() {
    let mut fat = mounted();
    let mut output = [0; 16];
    assert_eq!(
        ReadOnlyFileSystem::read(&mut fat, "/HELLO.TXT", &mut output),
        Ok(5)
    );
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
fn reads_parts_of_a_file_across_clusters() {
    let mut fat = mounted();
    let input: Vec<u8> = (0..1500).map(|index| (index % 251) as u8).collect();
    fat.write_file("/HELLO.TXT", &input).unwrap();
    let whole = read(&mut fat, "/HELLO.TXT");
    assert_eq!(whole, input);
    for (offset, length) in [
        (0, 1500),
        (0, 512),
        (512, 512),
        (500, 600),
        (1023, 2),
        (1400, 300),
    ] {
        let mut output = vec![0; length];
        let end = input.len().min(offset + length);
        let count = fat
            .read_file_range("/HELLO.TXT", offset as u64, &mut output)
            .unwrap();
        assert_eq!(count, end - offset);
        assert_eq!(
            output[..end - offset],
            whole[offset..end],
            "{offset} {length}"
        );
    }
    let mut output = [0; 8];
    assert_eq!(fat.read_file_range("/HELLO.TXT", 1500, &mut output), Ok(0));
    assert_eq!(
        fat.read_file_range("/HELLO.TXT", u64::MAX, &mut output),
        Ok(0)
    );
    assert_eq!(
        fat.read_file_range("/MISSING.TXT", 0, &mut output),
        Err(FileError::NotFound)
    );
}

#[test]
fn range_reads_across_cluster_borders_equal_whole_file_read() {
    let mut fat = mounted();
    let input: Vec<u8> = (0..2048).map(|index| (index % 253) as u8).collect();
    fat.write_file("/HELLO.TXT", &input).unwrap();
    let whole = read(&mut fat, "/HELLO.TXT");
    for offset in [0, 1, 511, 512, 513, 1023, 1024, 1500, 2047, 2048] {
        let mut output = vec![0; 700];
        let count = fat
            .read_file_range("/HELLO.TXT", offset, &mut output)
            .unwrap();
        let end = whole.len().min(offset as usize + output.len());
        assert_eq!(count, end.saturating_sub(offset as usize));
        assert_eq!(&output[..count], &whole[offset as usize..end]);
    }
}

#[test]
fn overwrites_and_shrinks_an_existing_file() {
    let mut fat = mounted();
    let old_chain = file_chain(&fat, FAT_LBA);
    fat.write_file("/HELLO.TXT", b"abc").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"abc");
    let new_chain = file_chain(&fat, FAT_LBA);
    assert_old_chain_freed(&fat, &old_chain, &new_chain);
    assert_mirrored_chain(&fat, 1);
}

#[test]
fn grows_a_file_across_clusters() {
    let mut fat = mounted();
    let old_chain = file_chain(&fat, FAT_LBA);
    let input = vec![b'x'; 700];
    fat.write_file("/HELLO.TXT", &input).unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), input);
    let new_chain = file_chain(&fat, FAT_LBA);
    assert_old_chain_freed(&fat, &old_chain, &new_chain);
    assert_mirrored_chain(&fat, 2);
}

#[test]
fn creates_a_new_8_3_file() {
    let mut fat = mounted();
    fat.write_file("/notes.txt", b"new").unwrap();
    assert_eq!(read(&mut fat, "/notes.txt"), b"new");
    assert!(fat.write_file("/missing/file.txt", b"no").is_err());
    fat.write_file("/long-file-name.txt", b"no").unwrap();
    assert_eq!(read(&mut fat, "/long-file-name.txt"), b"no");
}

#[test]
fn reuses_deleted_directory_slots() {
    let mut fat = mounted();
    let root = ROOT_LBA as usize * SECTOR_SIZE;
    for index in 1..SECTOR_SIZE / 32 {
        fat.device_mut().bytes[root + index * 32] = 0xe5;
    }
    fat.write_file("/notes.txt", b"new").unwrap();
    assert_eq!(read(&mut fat, "/notes.txt"), b"new");
    assert_eq!(fat.device().bytes[root + 32], b'N');
    assert_eq!(fat.device().bytes[root + 32 + 12] & 0x18, 0x18);
    let mut entries = [DirectoryEntryInfo::EMPTY; 2];
    assert_eq!(fat.list_directory("/", &mut entries), Ok(2));
    assert!(entries
        .iter()
        .any(|entry| { &entry.name[..entry.name_len] == b"notes.txt" }));
}

fn fill_root_through_end_slot(fat: &mut Fat32<MockDisk>) {
    for fat_lba in [FAT_LBA, FAT2_LBA] {
        set_fat(&mut fat.device_mut().bytes, fat_lba, 2, 4);
        set_fat(&mut fat.device_mut().bytes, fat_lba, 4, FAT32_EOC);
    }
    let root = ROOT_LBA as usize * SECTOR_SIZE;
    for index in 1..15 {
        let offset = root + index * 32;
        let mut name = [b' '; 11];
        name[0] = b'F';
        name[1] = b'0' + (index / 10) as u8;
        name[2] = b'0' + (index % 10) as u8;
        name[8..11].copy_from_slice(b"TXT");
        fat.device_mut().bytes[offset..offset + 11].copy_from_slice(&name);
        fat.device_mut().bytes[offset + 11] = 0x20;
    }
    fat.device_mut().bytes[root + 15 * 32] = 0;
    let next = (DATA_LBA + 2) as usize * SECTOR_SIZE;
    fat.device_mut().bytes[next..next + SECTOR_SIZE].fill(0xa5);
    fat.device_mut().bytes[next..next + 11].copy_from_slice(b"STALE   TXT");
    fat.device_mut().bytes[next + 11] = 0x20;
}

#[test]
fn creates_a_file_in_the_final_directory_slot() {
    let mut fat = mounted();
    fill_root_through_end_slot(&mut fat);
    fat.write_file("/notes.txt", b"new").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(read(&mut fat, "/notes.txt"), b"new");
    let next = (DATA_LBA + 2) as usize * SECTOR_SIZE;
    let root = ROOT_LBA as usize * SECTOR_SIZE;
    assert_ne!(fat.device().bytes[root + SECTOR_SIZE - 32], 0);
    assert!(fat.device().bytes[next..next + 32]
        .iter()
        .all(|byte| *byte == 0));
    let mut entries = [DirectoryEntryInfo::EMPTY; 17];
    assert_eq!(fat.list_directory("/", &mut entries), Ok(16));
}

#[test]
fn updates_only_the_active_fat_when_mirroring_is_disabled() {
    let fat = mounted();
    let inactive_before = fat_copy_snapshot(&fat, FAT_LBA);
    let device = fat.into_inner();
    let bpb = PARTITION_LBA as usize * SECTOR_SIZE;
    let mut device = device;
    put16(&mut device.bytes, bpb + 40, 0x81);
    let mut fat = Fat32::mount_first_valid(device).unwrap();
    fat.write_file("/HELLO.TXT", b"abc").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"abc");
    let inactive_after = fat_copy_snapshot(&fat, FAT_LBA);
    assert_eq!(inactive_after, inactive_before);
    assert_chain(&fat, FAT2_LBA, 1);
}

#[test]
fn rolls_back_allocated_clusters_when_linking_fails() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_fat_write = true;
    let input = vec![b'x'; 700];
    assert!(fat.write_file("/HELLO.TXT", &input).is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn overwrite_reports_success_after_committing_new_data() {
    let mut fat = mounted();
    fat.device_mut().fail_write_after_root = true;
    fat.write_file("/HELLO.TXT", b"abc").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"abc");
    assert_mirrored_chain(&fat, 1);
}

#[test]
fn appends_to_existing_and_new_files() {
    let mut fat = mounted();
    append(&mut fat, "/HELLO.TXT", b" world").unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello world");
    append(&mut fat, "/notes.txt", b"first").unwrap();
    append(&mut fat, "/notes.txt", b" second").unwrap();
    assert_eq!(read(&mut fat, "/notes.txt"), b"first second");
    append(&mut fat, "/empty.txt", b"").unwrap();
    assert_eq!(read(&mut fat, "/empty.txt"), b"");
    assert!(append(&mut fat, "/missing/file.txt", b"no").is_err());
    append(&mut fat, "/long-file-name.txt", b"no").unwrap();
    assert_eq!(read(&mut fat, "/long-file-name.txt"), b"no");
}

#[test]
fn append_grows_across_existing_cluster_chains() {
    let mut fat = mounted();
    let old_input = vec![b'o'; 700];
    fat.write_file("/HELLO.TXT", &old_input).unwrap();
    let old_chain = file_chain(&fat, FAT_LBA);
    let appended = vec![b'a'; 1200];
    let expected = old_input
        .iter()
        .chain(appended.iter())
        .copied()
        .collect::<Vec<u8>>();
    append(&mut fat, "/HELLO.TXT", &appended).unwrap();
    assert_eq!(read(&mut fat, "/HELLO.TXT"), expected);
    let new_chain = file_chain(&fat, FAT_LBA);
    assert_old_chain_freed(&fat, &old_chain, &new_chain);
    assert_mirrored_chain(&fat, 4);
}

#[test]
fn append_handles_sector_and_cluster_boundaries() {
    for old_len in [511usize, 512, 1024] {
        let mut fat = mounted();
        let old_input = vec![b'o'; old_len];
        fat.write_file("/HELLO.TXT", &old_input).unwrap();
        append(&mut fat, "/HELLO.TXT", b"xy").unwrap();
        let expected = old_input
            .iter()
            .chain(b"xy".iter())
            .copied()
            .collect::<Vec<u8>>();
        assert_eq!(read(&mut fat, "/HELLO.TXT"), expected);
    }
}

#[test]
fn append_preserves_old_data_after_failed_or_short_data_write() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_data_write = true;
    assert!(append(&mut fat, "/HELLO.TXT", b" world").is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);

    // A short write is now the same unchanged-on-error WriteFailed case.
    for fail_at in 1..=8 {
        let mut fat = mounted();
        let before = fat_snapshot(&fat);
        fat.device_mut().fail_write_at = Some(fail_at);
        let result = append(&mut fat, "/HELLO.TXT", b" world");
        let actual = read(&mut fat, "/HELLO.TXT");
        if result.is_err() {
            assert_eq!(actual, b"hello", "write {fail_at}");
            assert_eq!(fat_snapshot(&fat), before, "write {fail_at}");
        } else {
            assert_eq!(actual, b"hello world", "write {fail_at}");
        }
    }
}

#[test]
fn append_preserves_old_data_when_directory_update_fails() {
    let mut fat = mounted();
    let before = fat_snapshot(&fat);
    fat.device_mut().fail_write_lba = Some(ROOT_LBA);
    assert!(append(&mut fat, "/HELLO.TXT", b" world").is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), b"hello");
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn failed_overflow_write_frees_allocated_chain() {
    let mut fat = mounted();
    let old_input = vec![b'o'; 512];
    fat.write_file("/HELLO.TXT", &old_input).unwrap();
    let before = fat_snapshot(&fat);
    fat.device_mut().write_count = 0;
    fat.device_mut().fail_data_write = true;
    let input = vec![b'x'; 600];
    assert!(append(&mut fat, "/HELLO.TXT", &input).is_err());
    assert_eq!(read(&mut fat, "/HELLO.TXT"), old_input);
    assert_eq!(fat_snapshot(&fat), before);
}

#[test]
fn append_write_failures_are_all_or_nothing() {
    // Both former cases use unchanged-on-error WriteFailed now; the mock never
    // simulates a partially modified sector.
    for short in [false, true] {
        for fail_at in 1..=24 {
            let mut fat = mounted();
            let before = fat_snapshot(&fat);
            fat.device_mut().fail_write_at = Some(fail_at);
            let input = vec![b'x'; 600];
            let mut expected = b"hello".to_vec();
            expected.extend_from_slice(&input);
            let result = append(&mut fat, "/HELLO.TXT", &input);
            let actual = read(&mut fat, "/HELLO.TXT");
            if result.is_err() {
                assert_eq!(actual, b"hello", "short={short}, write={fail_at}");
                assert_eq!(fat_snapshot(&fat), before, "short={short}, write={fail_at}");
            } else {
                assert_eq!(actual, expected, "short={short}, write={fail_at}");
            }
        }
    }
}

#[test]
fn replacing_a_file_at_every_write_failure_never_damages_content() {
    let old = b"hello".to_vec();
    let new = (0..1500)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<u8>>();
    let mut successful = mounted();
    successful.write_file("/HELLO.TXT", &new).unwrap();
    let mut max_write_count = successful.device().write_count;
    assert!(max_write_count > 0);

    let mut fail_at = 1;
    while fail_at <= max_write_count {
        let mut fat = mounted();
        fat.device_mut().fail_write_at = Some(fail_at);
        let result = fat.write_file("/HELLO.TXT", &new);
        let actual = read(&mut fat, "/HELLO.TXT");
        assert!(
            actual == old || actual == new,
            "damaged content at write {fail_at}"
        );
        if result.is_err() {
            assert!(actual == old || actual == new);
        } else {
            assert_eq!(actual, new, "committed write {fail_at}");
        }
        max_write_count = max_write_count.max(fat.device().write_count);
        fail_at += 1;
    }
}

#[test]
fn mount_rejects_multiple_partitions_and_first_valid_skips_invalid_ones() {
    assert!(matches!(
        Fat32::mount(multiple_partition_device(false)),
        Err(Fat32Error::Partition(
            PartitionError::MultipleFat32Partitions
        ))
    ));

    let mut first = Fat32::mount_first_valid(multiple_partition_device(false)).unwrap();
    assert_eq!(read(&mut first, "/HELLO.TXT"), b"hello");
    assert_eq!(
        first.read_file("/P3ONLY.TXT", &mut [0; 16]),
        Err(FileError::NotFound)
    );

    let mut second = Fat32::mount_first_valid(multiple_partition_device(true)).unwrap();
    assert_eq!(read(&mut second, "/P3ONLY.TXT"), b"p3");
    assert_eq!(
        second.read_file("/HELLO.TXT", &mut [0; 16]),
        Err(FileError::NotFound)
    );
}

#[test]
fn ranged_reads_do_not_rescan_the_whole_chain() {
    let mut fat = mounted();
    fat.write_file("/BIG.BIN", &vec![7; 100 * SECTOR_SIZE])
        .unwrap();
    let before = fat.device().read_count;
    let mut output = [0; SECTOR_SIZE];
    fat.read_file_range("/BIG.BIN", 0, &mut output).unwrap();

    let reads = fat.device().read_count - before;
    assert!(reads < 20, "{reads} reads for one sector");
}

#[test]
fn sequential_ranged_reads_do_not_rescan_previous_clusters() {
    let mut fat = mounted();
    fat.write_file("/BIG.BIN", &vec![7; 100 * SECTOR_SIZE])
        .unwrap();
    let before = fat.device().read_count;
    for offset in (0..100 * SECTOR_SIZE).step_by(4 * SECTOR_SIZE) {
        let mut output = [0; 4 * SECTOR_SIZE];
        fat.read_file_range("/BIG.BIN", offset as u64, &mut output)
            .unwrap();
    }

    let reads = fat.device().read_count - before;
    assert!(reads < 200, "{reads} reads for sequential ranges");
}

#[test]
fn the_work_for_a_file_grows_only_with_its_size() {
    let mut fat = mounted();
    let mut reads = |clusters: usize| {
        let before = fat.device().read_count;
        fat.write_file("/BIG.BIN", &vec![7; clusters * SECTOR_SIZE]).unwrap();
        fat.device().read_count - before
    };
    let small = reads(100);
    let large = reads(800);
    assert!(large < 10 * small, "{small} reads for 100 clusters, {large} for 800");
}

#[test]
fn folder_pages_resume_and_reject_bad_requests() {
    let mut fat = mounted();
    fat.write_file("/OTHER.TXT", b"x").unwrap();
    let mut cursor = 0;
    let mut names = Vec::new();
    let mut first_page = true;
    let mut continuation = 0;
    loop {
        let result = fat.folder_read("/", &mut cursor, &mut |info| {
            let accept = !first_page || names.is_empty();
            if accept {
                names.push(info.name[..info.name_len].to_vec());
            }
            accept
        }).unwrap();
        if result.1 {
            continuation = cursor;
        }
        first_page = false;
        if !result.1 {
            assert_eq!(result.0, 1);
            break;
        }
        assert_eq!(result.0, 1);
    }
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(cursor, u64::MAX);

    let mut wrong = 123;
    assert!(fat.folder_read("/", &mut wrong, &mut |_| true).is_err());
    let mut aliased = continuation | 1;
    assert!(fat.folder_read("/", &mut aliased, &mut |_| true).is_err());
    let mut cursor = 0;
    assert_eq!(
        fat.folder_read("/", &mut cursor, &mut |_| false),
        Err(Fat32Error::File(FileError::OutputTooSmall))
    );
    assert_eq!(cursor, 0);
}

#[test]
fn deletion_between_pages_does_not_corrupt_the_cursor() {
    let mut fat = mounted();
    for name in ["/ONE.TXT", "/TWO.TXT", "/THREE.TXT"] {
        fat.write_file(name, b"x").unwrap();
    }
    let mut cursor = 0;
    let mut accepted = 0;
    let first = fat.folder_read("/", &mut cursor, &mut |_| {
        accepted += 1;
        accepted == 1
    }).unwrap();
    assert!(first.1);
    fat.delete_file("/TWO.TXT").unwrap();
    let mut names = Vec::new();
    for _ in 0..8 {
        let result = fat.folder_read("/", &mut cursor, &mut |info| {
            names.push(info.name[..info.name_len].to_vec());
            true
        }).unwrap();
        if !result.1 {
            break;
        }
    }
    assert!(names.iter().all(|name| name != b"TWO.TXT"));
    assert!(names.len() <= 3);
    assert_eq!(cursor, u64::MAX);
}

#[test]
fn two_thousand_long_names_are_listed_with_linear_reads() {
    let mut disk = MockDisk::new();
    let mut roots = vec![[0u8; SECTOR_SIZE]; 251];
    let root_start = ROOT_LBA as usize * SECTOR_SIZE;
    roots[0].copy_from_slice(&disk.bytes[root_start..root_start + SECTOR_SIZE]);
    roots[0][32] = 0xe5;
    let mut sector = 0usize;
    let mut slot = 2usize;
    for number in 0..2000 {
        if slot + 2 > 16 {
            sector += 1;
            slot = 0;
        }
        let text = format!("longname{number:05}").into_bytes();
        let mut short = [b' '; 11];
        short[..8].copy_from_slice(format!("L{number:07}").as_bytes());
        short[8..].copy_from_slice(b"TXT");
        raw_long_entry(&mut roots[sector], slot, &text, &short, number);
        slot += 2;
    }
    for (index, root) in roots.iter().enumerate() {
        let lba = if index == 0 { ROOT_LBA } else { DATA_LBA + index as u64 + 1 };
        disk.bytes[lba as usize * SECTOR_SIZE..(lba as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(root);
    }
    set_fat(&mut disk.bytes, FAT_LBA, 2, 4);
    set_fat(&mut disk.bytes, FAT2_LBA, 2, 4);
    for cluster in 4..=252 {
        set_fat(&mut disk.bytes, FAT_LBA, cluster, cluster + 1);
        set_fat(&mut disk.bytes, FAT2_LBA, cluster, cluster + 1);
    }
    for fat in [FAT_LBA, FAT2_LBA] {
        set_fat(&mut disk.bytes, fat, 253, FAT32_EOC);
    }
    let mut fat = Fat32::mount_first_valid(disk).unwrap();
    let mut cursor = 0;
    let mut seen = 0usize;
    let mut pages = 0usize;
    loop {
        let before = fat.device().read_count;
        let mut page = 0usize;
        let result = fat.folder_read("/", &mut cursor, &mut |info| {
            if page == 7 {
                return false;
            }
            page += 1;
            seen += 1;
            assert_eq!(info.name[..info.name_len].len(), if seen == 1 { 9 } else { 13 });
            true
        }).unwrap();
        pages += 1;
        let reads = fat.device().read_count - before;
        assert!(reads < 20, "page {pages} used {reads} sector reads");
        if !result.1 {
            break;
        }
        assert_eq!(page, 7);
        assert!(pages < 400, "too many pages");
    }
    assert_eq!(seen, 2001);
    assert!(pages < 400);
}
