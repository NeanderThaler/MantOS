#![allow(dead_code)]

mod drivers {
    pub mod block {
        pub trait BlockDevice {
            fn read_sector(&mut self, lba: u64, buffer: &mut [u8; 512]) -> bool;
            fn write_sector(&mut self, lba: u64, buffer: &[u8; 512]) -> bool;
        }
    }
}

mod fs {
    pub mod lfn {
        include!("../src/fs/lfn.rs");
    }

    pub mod fat32 {
        include!("../src/fs/fat32.rs");
    }
}

use std::vec::Vec;

use fs::fat32::Fat32;
use fs::lfn::DirectoryEntryInfo;
use mantos_core::files::{
    example_image, DirectoryEntry, FileError, RamFileSystem, ReadOnlyFileSystem, EXAMPLE_HELLO,
    EXAMPLE_README,
};

const SECTOR_SIZE: usize = 512;
const SECTOR_COUNT: usize = 4096;
const PARTITION_LBA: u64 = 2048;
const PARTITION_SECTORS: u32 = 2048;
const FAT_LBA: u64 = PARTITION_LBA + 1;
const FAT2_LBA: u64 = FAT_LBA + 16;
const DATA_LBA: u64 = PARTITION_LBA + 33;
const ATTR_DIRECTORY: u8 = 0x10;
const FAT32_EOC: u32 = 0x0fff_fff8;

struct MockDisk {
    bytes: Vec<u8>,
}

impl MockDisk {
    fn new() -> Self {
        let mut bytes = vec![0u8; SECTOR_COUNT * SECTOR_SIZE];
        bytes[510] = 0x55;
        bytes[511] = 0xaa;

        let partition = 446;
        bytes[partition + 4] = 0x0c;
        put32(&mut bytes, partition + 8, PARTITION_LBA as u32);
        put32(&mut bytes, partition + 12, PARTITION_SECTORS);

        let bpb = PARTITION_LBA as usize * SECTOR_SIZE;
        put16(&mut bytes, bpb + 11, 512);
        bytes[bpb + 13] = 1;
        put16(&mut bytes, bpb + 14, 1);
        bytes[bpb + 16] = 2;
        put32(&mut bytes, bpb + 32, PARTITION_SECTORS);
        put32(&mut bytes, bpb + 36, 16);
        put32(&mut bytes, bpb + 44, 2);
        bytes[bpb + 510] = 0x55;
        bytes[bpb + 511] = 0xaa;

        for fat_lba in [FAT_LBA, FAT2_LBA] {
            for cluster in 2..=5 {
                put32(
                    &mut bytes,
                    fat_lba as usize * SECTOR_SIZE + cluster as usize * 4,
                    FAT32_EOC,
                );
            }
        }

        let root = DATA_LBA as usize * SECTOR_SIZE;
        let offset = write_directory_entry(
            &mut bytes,
            root,
            "hello.txt",
            b"HELLO   TXT",
            0x20,
            3,
            EXAMPLE_HELLO.len() as u32,
        );
        write_directory_entry(
            &mut bytes,
            offset,
            "docs",
            b"DOCS       ",
            ATTR_DIRECTORY,
            4,
            0,
        );

        let docs = (DATA_LBA as usize + 2) * SECTOR_SIZE;
        write_directory_entry(
            &mut bytes,
            docs,
            "readme.txt",
            b"README  TXT",
            0x20,
            5,
            EXAMPLE_README.len() as u32,
        );

        let hello = (DATA_LBA as usize + 1) * SECTOR_SIZE;
        bytes[hello..hello + EXAMPLE_HELLO.len()].copy_from_slice(EXAMPLE_HELLO);
        let readme = (DATA_LBA as usize + 3) * SECTOR_SIZE;
        bytes[readme..readme + EXAMPLE_README.len()].copy_from_slice(EXAMPLE_README);

        Self { bytes }
    }
}

impl drivers::block::BlockDevice for MockDisk {
    fn read_sector(&mut self, lba: u64, buffer: &mut [u8; SECTOR_SIZE]) -> bool {
        let start = lba as usize * SECTOR_SIZE;
        let Some(end) = start.checked_add(SECTOR_SIZE) else {
            return false;
        };
        if end > self.bytes.len() {
            return false;
        }
        buffer.copy_from_slice(&self.bytes[start..end]);
        true
    }

    fn write_sector(&mut self, _lba: u64, _buffer: &[u8; SECTOR_SIZE]) -> bool {
        false
    }
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn short_name_checksum(short_name: &[u8; 11]) -> u8 {
    short_name.iter().fold(0u8, |checksum, byte| {
        checksum.rotate_right(1).wrapping_add(*byte)
    })
}

fn write_directory_entry(
    bytes: &mut [u8],
    offset: usize,
    name: &str,
    short_name: &[u8; 11],
    attributes: u8,
    first_cluster: u32,
    file_size: u32,
) -> usize {
    assert!(name.is_ascii() && !name.is_empty() && name.len() <= 13);
    let mut long_name = [0u8; 32];
    long_name[0] = 0x41;
    long_name[11] = 0x0f;
    long_name[13] = short_name_checksum(short_name);
    let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    let mut characters = [0xffffu16; 13];
    for (index, byte) in name.bytes().enumerate() {
        characters[index] = byte as u16;
    }
    if name.len() < characters.len() {
        characters[name.len()] = 0;
    }
    for (index, entry_offset) in offsets.iter().enumerate() {
        let value = characters[index].to_le_bytes();
        long_name[*entry_offset..*entry_offset + 2].copy_from_slice(&value);
    }
    bytes[offset..offset + 32].copy_from_slice(&long_name);

    let short_offset = offset + 32;
    let mut short_entry = [0u8; 32];
    short_entry[..11].copy_from_slice(short_name);
    short_entry[11] = attributes;
    put16(&mut short_entry, 20, (first_cluster >> 16) as u16);
    put16(&mut short_entry, 26, first_cluster as u16);
    put32(&mut short_entry, 28, file_size);
    bytes[short_offset..short_offset + 32].copy_from_slice(&short_entry);
    short_offset + 32
}

#[derive(Debug, Eq, PartialEq)]
struct Entry {
    name: Vec<u8>,
    is_dir: bool,
    file_size: usize,
}

impl Entry {
    fn new(name: &[u8], is_dir: bool, file_size: usize) -> Self {
        Self {
            name: name.to_vec(),
            is_dir,
            file_size,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
struct ReadOutcome {
    result: Result<usize, FileError>,
    output: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq)]
enum Observation {
    List(&'static str, usize, Result<Vec<Entry>, FileError>),
    Read(&'static str, usize, ReadOutcome),
}

trait Contract {
    fn read(&mut self, path: &str, capacity: usize) -> ReadOutcome;
    fn list(&mut self, path: &str, capacity: usize) -> Result<Vec<Entry>, FileError>;
}

struct RamContract(RamFileSystem<'static>);

impl Contract for RamContract {
    fn read(&mut self, path: &str, capacity: usize) -> ReadOutcome {
        let mut output = vec![0xa5; capacity];
        let result = ReadOnlyFileSystem::read(&mut self.0, path, &mut output);
        ReadOutcome { result, output }
    }

    fn list(&mut self, path: &str, capacity: usize) -> Result<Vec<Entry>, FileError> {
        let mut output = vec![DirectoryEntry::EMPTY; capacity];
        let count = ReadOnlyFileSystem::list(&mut self.0, path, &mut output)?;
        Ok(output[..count]
            .iter()
            .map(|entry| Entry::new(entry.name.as_bytes(), entry.is_dir, entry.file_size))
            .collect())
    }
}

struct FatContract(Fat32<MockDisk>);

impl FatContract {
    fn new() -> Self {
        Self(Fat32::mount(MockDisk::new()).unwrap())
    }
}

impl Contract for FatContract {
    fn read(&mut self, path: &str, capacity: usize) -> ReadOutcome {
        let mut output = vec![0xa5; capacity];
        let result = ReadOnlyFileSystem::read(&mut self.0, path, &mut output);
        ReadOutcome { result, output }
    }

    fn list(&mut self, path: &str, capacity: usize) -> Result<Vec<Entry>, FileError> {
        let mut output = vec![DirectoryEntryInfo::EMPTY; capacity];
        let count = ReadOnlyFileSystem::list(&mut self.0, path, &mut output)?;
        Ok(output[..count]
            .iter()
            .map(|entry| Entry {
                name: entry.name[..entry.name_len].to_vec(),
                is_dir: entry.attributes & ATTR_DIRECTORY != 0,
                file_size: entry.file_size as usize,
            })
            .collect())
    }
}

fn read_ok(path: &'static str, capacity: usize, bytes: &[u8]) -> Observation {
    let mut output = vec![0xa5; capacity];
    output[..bytes.len()].copy_from_slice(bytes);
    Observation::Read(
        path,
        capacity,
        ReadOutcome {
            result: Ok(bytes.len()),
            output,
        },
    )
}

fn read_error(path: &'static str, capacity: usize, error: FileError) -> Observation {
    Observation::Read(
        path,
        capacity,
        ReadOutcome {
            result: Err(error),
            output: vec![0xa5; capacity],
        },
    )
}

fn list_error(path: &'static str, capacity: usize, error: FileError) -> Observation {
    Observation::List(path, capacity, Err(error))
}

fn expected_observations() -> Vec<Observation> {
    vec![
        Observation::List(
            "/",
            8,
            Ok(vec![
                Entry::new(b"hello.txt", false, EXAMPLE_HELLO.len()),
                Entry::new(b"docs", true, 0),
            ]),
        ),
        Observation::List(
            "/docs/",
            2,
            Ok(vec![Entry::new(b"readme.txt", false, EXAMPLE_README.len())]),
        ),
        read_ok("/hello.txt", 64, EXAMPLE_HELLO),
        read_ok("docs/readme.txt", 64, EXAMPLE_README),
        read_error("/missing.txt", 64, FileError::NotFound),
        read_error("/docs/missing.txt", 64, FileError::NotFound),
        list_error("/missing", 8, FileError::NotFound),
        read_error(
            "/hello.txt",
            EXAMPLE_HELLO.len() - 1,
            FileError::BufferTooSmall,
        ),
        list_error("/", 1, FileError::OutputTooSmall),
        list_error("/docs", 0, FileError::OutputTooSmall),
        read_error("/docs", 64, FileError::IsDirectory),
        list_error("/hello.txt", 8, FileError::NotDirectory),
    ]
}

fn observe<C: Contract>(file_system: &mut C) -> Vec<Observation> {
    vec![
        Observation::List("/", 8, file_system.list("/", 8)),
        Observation::List("/docs/", 2, file_system.list("/docs/", 2)),
        Observation::Read("/hello.txt", 64, file_system.read("/hello.txt", 64)),
        Observation::Read(
            "docs/readme.txt",
            64,
            file_system.read("docs/readme.txt", 64),
        ),
        Observation::Read(
            "/missing.txt",
            64,
            file_system.read("/missing.txt", 64),
        ),
        Observation::Read(
            "/docs/missing.txt",
            64,
            file_system.read("/docs/missing.txt", 64),
        ),
        Observation::List("/missing", 8, file_system.list("/missing", 8)),
        Observation::Read(
            "/hello.txt",
            EXAMPLE_HELLO.len() - 1,
            file_system.read("/hello.txt", EXAMPLE_HELLO.len() - 1),
        ),
        Observation::List("/", 1, file_system.list("/", 1)),
        Observation::List("/docs", 0, file_system.list("/docs", 0)),
        Observation::Read("/docs", 64, file_system.read("/docs", 64)),
        Observation::List("/hello.txt", 8, file_system.list("/hello.txt", 8)),
    ]
}

fn check_contract<C: Contract>(file_system: &mut C) -> Vec<Observation> {
    let observations = observe(file_system);
    assert_eq!(observations, expected_observations());
    observations
}

#[test]
fn ram_and_pc_fat32_share_the_read_only_contract() {
    let mut ram = RamContract(example_image());
    let mut fat = FatContract::new();
    let ram_observations = check_contract(&mut ram);
    let fat_observations = check_contract(&mut fat);
    assert_eq!(ram_observations, fat_observations);
}
