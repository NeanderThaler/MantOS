//! Card images made in memory: what is found and read, and that the log file is
//! all that gets written.

use mantos_core::block::{validate_sectors, BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::files::FileSystem;
use mantos_core::log_file::{self, LogError, LogFile, LogOnly, MAGIC};
use mantos_core::volume::{scan, Kind, Table, Volume, VolumeInfo};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadCall {
    Single(u64),
    Run(u64, usize),
}

#[derive(Clone)]
struct Disk {
    sectors: Vec<Sector>,
    written: Vec<u64>,
    reads: Vec<ReadCall>,
}

impl Disk {
    fn new(count: usize) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; count],
            written: Vec::new(),
            reads: Vec::new(),
        }
    }

    fn put(&mut self, lba: u64, offset: usize, bytes: &[u8]) {
        let start = lba as usize * SECTOR_SIZE + offset;
        for (index, &byte) in bytes.iter().enumerate() {
            let at = start + index;
            self.sectors[at / SECTOR_SIZE][at % SECTOR_SIZE] = byte;
        }
    }

    fn put16(&mut self, lba: u64, offset: usize, value: u16) {
        self.put(lba, offset, &value.to_le_bytes());
    }

    fn put32(&mut self, lba: u64, offset: usize, value: u32) {
        self.put(lba, offset, &value.to_le_bytes());
    }

    fn put64(&mut self, lba: u64, offset: usize, value: u64) {
        self.put(lba, offset, &value.to_le_bytes());
    }
}

impl BlockDevice for Disk {
    fn sector_count(&self) -> u64 {
        self.sectors.len() as u64
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.reads.push(ReadCall::Single(lba));
        *buffer = self.sectors[lba as usize];
        Ok(())
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        self.reads.push(ReadCall::Run(lba, count));
        for index in 0..count {
            let offset = index * SECTOR_SIZE;
            let sector = self.sectors[(lba + index as u64) as usize];
            buffer[offset..offset + SECTOR_SIZE].copy_from_slice(&sector);
        }
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.sectors[lba as usize] = *buffer;
        self.written.push(lba);
        Ok(())
    }
}

/// Contents of `/mantos/bin/hello`, two sectors and a bit.
fn program() -> Vec<u8> {
    (0..1100).map(|i| (i % 251) as u8).collect()
}

/// An image and the sectors of its log file, in order.
struct Image {
    disk: Disk,
    log: Vec<u64>,
}

/// FAT32 in the only partition of an MBR. The log file has two pieces.
fn fat32() -> Image {
    const START: u64 = 64;
    const FAT: u64 = START + 1;
    const DATA: u64 = FAT + 4;
    let cluster = |number: u64| DATA + number - 2;
    let mut disk = Disk::new(START as usize + 200);
    disk.put(0, 446 + 4, &[0x0c]);
    disk.put32(0, 446 + 8, START as u32);
    disk.put32(0, 446 + 12, 200);
    disk.put(0, 510, &[0x55, 0xaa]);

    disk.put(START, 0, &[0xeb, 0x58, 0x90]);
    disk.put16(START, 11, 512);
    disk.put(START, 13, &[1]);
    disk.put16(START, 14, 1);
    disk.put(START, 16, &[1]);
    disk.put32(START, 32, 200);
    disk.put32(START, 36, 4);
    disk.put32(START, 44, 2);
    disk.put(START, 82, b"FAT32   ");
    disk.put(START, 510, &[0x55, 0xaa]);

    let mut link = |from: u64, to: u64| disk.put32(FAT, from as usize * 4, to as u32);
    let end = 0x0fff_ffff;
    for single in [2, 3, 4] {
        link(single, end);
    }
    link(5, 6);
    link(6, 7);
    link(7, end);
    let log: Vec<u64> = (10..18).chain(30..40).collect();
    for pair in log.windows(2) {
        link(pair[0], pair[1]);
    }
    link(39, end);

    let mut entry = |directory: u64, slot: usize, name: &[u8; 11], attributes, first: u64, size| {
        let lba = cluster(directory);
        disk.put(lba, slot * 32, name);
        disk.put(lba, slot * 32 + 11, &[attributes]);
        disk.put16(lba, slot * 32 + 26, first as u16);
        disk.put32(lba, slot * 32 + 28, size);
    };
    entry(2, 0, b"MANTOS     ", 0x10, 3, 0);
    entry(3, 0, b"BIN        ", 0x10, 4, 0);
    // The last sector is only partly in the file.
    entry(3, 1, b"LOG     TXT", 0x20, 10, 18 * 512 - 100);
    entry(4, 0, b"HELLO      ", 0x20, 5, 1100);
    disk.put(cluster(5), 0, &program());
    Image {
        disk,
        log: log[..17].iter().map(|&number| cluster(number)).collect(),
    }
}

/// A directory entry set of exFAT.
fn entry_set(name: &str, directory: bool, contiguous: bool, first: u32, size: u64) -> Vec<u8> {
    entry_set_valid(name, directory, contiguous, first, size, size)
}

fn entry_set_valid(
    name: &str,
    directory: bool,
    contiguous: bool,
    first: u32,
    size: u64,
    valid: u64,
) -> Vec<u8> {
    let units: Vec<u16> = name.encode_utf16().collect();
    let names = units.len().div_ceil(15);
    let mut set = vec![0; 32 * (2 + names)];
    set[0] = 0x85;
    set[1] = 1 + names as u8;
    set[4] = if directory { 0x10 } else { 0x20 };
    set[32] = 0xc0;
    set[33] = 1 | u8::from(contiguous) << 1;
    set[35] = units.len() as u8;
    set[40..48].copy_from_slice(&valid.to_le_bytes());
    set[52..56].copy_from_slice(&first.to_le_bytes());
    set[56..64].copy_from_slice(&size.to_le_bytes());
    for (index, chunk) in units.chunks(15).enumerate() {
        let entry = &mut set[64 + 32 * index..];
        entry[0] = 0xc1;
        for (position, unit) in chunk.iter().enumerate() {
            entry[2 + 2 * position..4 + 2 * position].copy_from_slice(&unit.to_le_bytes());
        }
    }
    let mut checksum = 0u16;
    for (index, &byte) in set.iter().enumerate() {
        if index != 2 && index != 3 {
            checksum = checksum.rotate_right(1).wrapping_add(byte.into());
        }
    }
    set[2..4].copy_from_slice(&checksum.to_le_bytes());
    set
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ 0xedb8_8320 * (crc & 1);
        }
    }
    !crc
}

/// exFAT in the second entry of a GPT, with one sector per cluster.
fn exfat() -> Image {
    const START: u64 = 64;
    const FAT: u64 = START + 24;
    const HEAP: u64 = START + 32;
    let cluster = |number: u64| HEAP + number - 2;
    let mut disk = Disk::new(START as usize + 160);

    disk.put(0, 446 + 4, &[0xee]);
    disk.put32(0, 446 + 8, 1);
    disk.put32(0, 446 + 12, START as u32 + 159);
    disk.put(0, 510, &[0x55, 0xaa]);
    let mut entries = [0; 512];
    entries[128] = 1;
    entries[128 + 32..128 + 40].copy_from_slice(&START.to_le_bytes());
    entries[128 + 40..128 + 48].copy_from_slice(&(START + 127).to_le_bytes());
    disk.put(2, 0, &entries);
    disk.put(1, 0, b"EFI PART");
    disk.put32(1, 12, 92);
    disk.put64(1, 72, 2);
    disk.put32(1, 80, 4);
    disk.put32(1, 84, 128);
    disk.put32(1, 88, crc32(&entries));
    let header = crc32(&disk.sectors[1][..92]);
    disk.put32(1, 16, header);

    disk.put(START, 0, &[0xeb, 0x76, 0x90]);
    disk.put(START, 3, b"EXFAT   ");
    disk.put64(START, 72, 128);
    disk.put32(START, 80, 24);
    disk.put32(START, 84, 1);
    disk.put32(START, 88, 32);
    disk.put32(START, 92, 96);
    disk.put32(START, 96, 3);
    disk.put(START, 104, &[0, 1]);
    disk.put(START, 108, &[9, 0, 1]);
    disk.put(START, 510, &[0x55, 0xaa]);
    let mut checksum = 0u32;
    for index in 0..11 {
        for (offset, &byte) in disk.sectors[(START + index) as usize].iter().enumerate() {
            if !(index == 0 && [106, 107, 112].contains(&offset)) {
                checksum = checksum.rotate_right(1).wrapping_add(byte.into());
            }
        }
    }
    for word in 0..128 {
        disk.put32(START + 11, word * 4, checksum);
    }

    // The bitmap in cluster 2, the root in 3 and 4.
    let log: Vec<u64> = (8..12).chain(20..34).collect();
    let used: Vec<u64> = [2, 3, 4, 5, 6, 40, 41, 42, 50]
        .iter()
        .copied()
        .chain(log.iter().copied())
        .collect();
    for &number in &used {
        let bit = (number - 2) as usize;
        disk.sectors[cluster(2) as usize][bit / 8] |= 1 << (bit % 8);
    }
    disk.put32(FAT, 3 * 4, 4);
    disk.put32(FAT, 4 * 4, u32::MAX);
    disk.put32(FAT, 2 * 4, u32::MAX);
    for pair in log.windows(2) {
        disk.put32(FAT, pair[0] as usize * 4, pair[1] as u32);
    }
    disk.put32(FAT, 33 * 4, u32::MAX);

    let mut bitmap = [0; 32];
    bitmap[0] = 0x81;
    bitmap[20] = 2;
    bitmap[24] = 12;
    disk.put(cluster(3), 0, &bitmap);
    // Entries of deleted files before it push the folder into the next cluster.
    for slot in 1..16 {
        disk.put(cluster(3), slot * 32, &[0x05]);
    }
    disk.put(cluster(4), 0, &entry_set("Mantos", true, true, 5, 1024));
    let folder = [
        entry_set("bin", true, true, 6, 512),
        entry_set("log.txt", false, false, 8, 18 * 512),
        entry_set("A long name, longer than one entry.txt", false, true, 50, 3),
    ]
    .concat();
    disk.put(cluster(5), 0, &folder);
    disk.put(cluster(6), 0, &entry_set("hello", false, true, 40, 1100));
    disk.put(cluster(40), 0, &program());
    disk.put(cluster(50), 0, b"abc");
    Image {
        disk,
        log: log.iter().map(|&number| cluster(number)).collect(),
    }
}

/// FAT16 on the whole card.
fn fat16() -> Disk {
    const FAT: u64 = 1;
    const ROOT: u64 = FAT + 17;
    let cluster = |number: u64| ROOT + 1 + number - 2;
    let mut disk = Disk::new(4119);
    disk.put(0, 0, &[0xeb, 0x3c, 0x90]);
    disk.put16(0, 11, 512);
    disk.put(0, 13, &[1]);
    disk.put16(0, 14, 1);
    disk.put(0, 16, &[1]);
    disk.put16(0, 17, 16);
    disk.put16(0, 19, 4119);
    disk.put16(0, 22, 17);
    disk.put(0, 54, b"FAT16   ");
    disk.put(0, 510, &[0x55, 0xaa]);
    for (from, to) in [(2, 0xffff), (3, 7), (7, 4), (4, 0xffff)] {
        disk.put16(FAT, from * 2, to);
    }
    disk.put(ROOT, 0, b"MANTOS     ");
    disk.put(ROOT, 11, &[0x10]);
    disk.put16(ROOT, 26, 2);
    disk.put(cluster(2), 0, b"HELLO      ");
    disk.put16(cluster(2), 26, 3);
    disk.put32(cluster(2), 28, 1100);
    let program = program();
    for (number, part) in [3, 7, 4].into_iter().zip(program.chunks(512)) {
        disk.put(cluster(number), 0, part);
    }
    disk
}

fn volumes(disk: &mut Disk) -> Vec<VolumeInfo> {
    let mut found = Vec::new();
    scan(disk, &mut |info| found.push(*info)).unwrap();
    found
}

fn mount(mut disk: Disk) -> Volume<LogOnly<Disk>> {
    let info = volumes(&mut disk)[0];
    Volume::mount(LogOnly::new(disk), info).unwrap()
}

fn names(files: &mut impl FileSystem, path: &str) -> Vec<String> {
    let mut names = Vec::new();
    assert!(files.list(path, &mut |name, directory| {
        let name = String::from_utf8_lossy(name);
        names.push(format!("{name}{}", if directory { "/" } else { "" }));
    }));
    names
}

fn read(files: &mut impl FileSystem, path: &str) -> Vec<u8> {
    let mut output = vec![0; 4096];
    let length = files.read(path, &mut output).unwrap();
    output.truncate(length);
    output
}

fn read_calls(volume: &mut Volume<LogOnly<Disk>>, start: usize, data: &[u64]) -> Vec<ReadCall> {
    let disk = volume.device_mut().device();
    disk.reads[start..]
        .iter()
        .copied()
        .filter(|call| {
            let lba = match *call {
                ReadCall::Single(lba) => lba,
                ReadCall::Run(lba, _) => lba,
            };
            data.contains(&lba)
        })
        .collect()
}

fn check_program(files: &mut impl FileSystem, path: &str) {
    assert_eq!(read(files, path), program());
    let mut part = [0; 600];
    assert_eq!(files.read_range(path, 500, &mut part), Some(600));
    assert_eq!(part, program()[500..1100]);
    assert_eq!(files.read_range(path, 1099, &mut part), Some(1));
    assert!(files.is_file(path) && !files.is_directory(path));
    assert!(!files.is_file("mantos/missing"));
}

#[test]
fn finds_and_reads_fat32_behind_an_mbr() {
    let mut image = fat32();
    let found = volumes(&mut image.disk);
    assert_eq!(found.len(), 1);
    let info = found[0];
    assert_eq!(
        (info.table, info.kind, info.start),
        (Table::Mbr, Kind::Fat32, 64)
    );
    let mut volume = mount(image.disk);
    assert_eq!(names(&mut volume, ""), ["MANTOS/"]);
    assert_eq!(names(&mut volume, "mantos"), ["BIN/", "LOG.TXT"]);
    check_program(&mut volume, "mantos/bin/hello");
}

#[test]
fn finds_and_reads_exfat_behind_a_gpt() {
    let mut image = exfat();
    let found = volumes(&mut image.disk);
    assert_eq!(found.len(), 1);
    let info = found[0];
    assert_eq!(
        (info.table, info.kind, info.number),
        (Table::Gpt, Kind::ExFat, 2)
    );
    let mut volume = mount(image.disk);
    assert_eq!(names(&mut volume, ""), ["Mantos/"]);
    assert_eq!(
        names(&mut volume, "mantos"),
        [
            "bin/",
            "log.txt",
            "A long name, longer than one entry.txt"
        ]
    );
    check_program(&mut volume, "mantos/BIN/Hello");
    assert_eq!(
        read(&mut volume, "mantos/a long name, longer than one entry.TXT"),
        b"abc"
    );
}

#[test]
fn exfat_reads_contiguous_file_in_runs() {
    let Image { disk, .. } = exfat();
    let mut volume = mount(disk);
    let start = volume.device_mut().device().reads.len();
    assert_eq!(read(&mut volume, "mantos/BIN/Hello"), program());
    let data = [134, 135, 136];
    assert_eq!(
        read_calls(&mut volume, start, &data),
        [ReadCall::Run(134, 2), ReadCall::Single(136)]
    );
}

#[test]
fn exfat_reads_fragmented_file_in_runs() {
    let Image { mut disk, log } = exfat();
    for (index, &lba) in log.iter().enumerate() {
        disk.sectors[lba as usize] =
            core::array::from_fn(|i| ((index * SECTOR_SIZE + i) % 251) as u8);
    }
    let expected: Vec<u8> = log
        .iter()
        .flat_map(|&lba| disk.sectors[lba as usize])
        .collect();
    let mut volume = mount(disk);
    let start = volume.device_mut().device().reads.len();
    // Longer than the buffer of `read`.
    let mut output = vec![0; expected.len()];
    let length = volume.read_range("mantos/log.txt", 0, &mut output);
    assert_eq!(length, Some(expected.len()));
    assert_eq!(output, expected);
    assert_eq!(
        read_calls(&mut volume, start, &log),
        [ReadCall::Run(log[0], 4), ReadCall::Run(log[4], 14)]
    );
}

#[test]
fn exfat_read_range_keeps_partial_sectors_single() {
    let Image { disk, .. } = exfat();
    let mut volume = mount(disk);
    let start = volume.device_mut().device().reads.len();
    let mut part = [0xaa; 600];
    assert_eq!(
        volume.read_range("mantos/BIN/Hello", 500, &mut part),
        Some(600)
    );
    assert_eq!(part, program()[500..1100]);
    let data = [134, 135, 136];
    assert_eq!(
        read_calls(&mut volume, start, &data),
        [
            ReadCall::Single(134),
            ReadCall::Run(135, 1),
            ReadCall::Single(136)
        ]
    );
}

#[test]
fn exfat_zeroes_behind_valid_length() {
    let Image { mut disk, .. } = exfat();
    let valid = program();
    let size = 4 * SECTOR_SIZE as u64;
    let folder = [
        entry_set("bin", true, true, 6, 512),
        entry_set("log.txt", false, false, 8, 18 * 512),
        entry_set_valid(
            "A long name, longer than one entry.txt",
            false,
            true,
            50,
            size,
            valid.len() as u64,
        ),
    ]
    .concat();
    disk.put(99, 0, &folder);
    for lba in 144..148 {
        disk.sectors[lba] = [0x5a; SECTOR_SIZE];
    }
    disk.put(144, 0, &valid);
    let mut volume = mount(disk);
    let start = volume.device_mut().device().reads.len();
    let contents = read(&mut volume, "mantos/a long name, longer than one entry.TXT");
    let mut expected = valid.clone();
    expected.resize(size as usize, 0);
    assert_eq!(contents, expected);
    assert_eq!(
        read_calls(&mut volume, start, &[144, 145, 146, 147]),
        [ReadCall::Run(144, 2), ReadCall::Single(146)]
    );
}

#[test]
fn reads_fat16_on_the_whole_card() {
    let mut disk = fat16();
    let info = volumes(&mut disk)[0];
    assert_eq!((info.table, info.kind), (Table::None, Kind::Fat16));
    let mut volume = mount(disk);
    assert_eq!(names(&mut volume, ""), ["MANTOS/"]);
    check_program(&mut volume, "mantos/hello");
}

#[test]
fn a_damaged_gpt_is_not_used() {
    let mut disk = exfat().disk;
    disk.sectors[2][128 + 32] ^= 1;
    assert!(scan(&mut disk, &mut |_| panic!("a partition")).is_err());
}

#[test]
fn names_what_it_cannot_read() {
    let mut ntfs = Disk::new(16);
    ntfs.put(0, 3, b"NTFS    ");
    let mut ext = Disk::new(16);
    ext.put16(2, 56, 0xef53);
    for (mut disk, kind) in [
        (ntfs, Kind::Ntfs),
        (ext, Kind::Ext),
        (Disk::new(16), Kind::Unknown),
    ] {
        assert_eq!(volumes(&mut disk)[0].kind, kind);
    }
}

/// Writes the log in two parts, as while MantOS runs.
fn write_log(image: Image, old: &[u8], text: &[u8]) -> (Volume<LogOnly<Disk>>, Vec<u64>) {
    let Image { mut disk, log } = image;
    for (&lba, part) in log.iter().zip(old.chunks(SECTOR_SIZE)) {
        disk.put(lba, 0, part);
    }
    let before = disk.clone();
    let mut volume = mount(disk);
    let runs = log_file::find(&mut volume, "mantos/log.txt").unwrap();
    assert_eq!(runs.sectors(), log.len() as u64);
    let card = volume.device_mut();
    let mut file = LogFile::open(card, runs).unwrap();
    while file.step(card, &text[..text.len() / 3]).unwrap() {}
    while file.step(card, text).unwrap() {}

    let disk = card.device();
    assert!(disk.written.iter().all(|lba| log.contains(lba)));
    for (lba, sector) in (0..).zip(&disk.sectors) {
        assert!(
            log.contains(&lba) || *sector == before.sectors[lba as usize],
            "sector {lba} changed"
        );
    }
    (volume, log)
}

#[test]
fn writes_the_log_only_into_the_file() {
    let old: Vec<u8> = [MAGIC, &[b'o'; 3000]].concat();
    let text: Vec<u8> = (0..2000).map(|i| b'a' + (i % 26) as u8).collect();
    for image in [fat32(), exfat()] {
        let (mut volume, log) = write_log(image, &old, &text);
        let card = volume.device_mut();
        let content: Vec<u8> = log
            .iter()
            .flat_map(|&lba| card.device().sectors[lba as usize])
            .collect();
        let expected = [MAGIC, &text].concat();
        assert_eq!(content[..expected.len()], expected);
        assert!(content[expected.len()..].iter().all(|&byte| byte == 0));
        // Outside the file, the card stays closed.
        for lba in [0, 64, 65, log[0] - 1, log[log.len() - 1] + 1] {
            assert_eq!(
                card.write_sector(lba, &[1; SECTOR_SIZE]),
                Err(BlockError::WriteUnsupported),
                "{lba}"
            );
        }
    }
}

#[test]
fn a_log_that_is_full_stops() {
    let text = vec![b'x'; 40_000];
    let (mut volume, log) = write_log(fat32(), b"", &text);
    let last = volume.device_mut().device().sectors[log[16] as usize];
    assert_eq!(last, [b'x'; SECTOR_SIZE]);
}

#[test]
fn leaves_a_file_with_other_content_alone() {
    let Image { mut disk, log } = fat32();
    disk.put(log[0], 0, b"a letter");
    let mut volume = mount(disk);
    let runs = log_file::find(&mut volume, "mantos/log.txt").unwrap();
    let card = volume.device_mut();
    assert_eq!(LogFile::open(card, runs).err(), Some(LogError::NotALog));
    assert_eq!(
        card.write_sector(log[0], &[0; SECTOR_SIZE]),
        Err(BlockError::WriteUnsupported)
    );
    assert!(card.device().written.is_empty());
}

#[test]
fn fat32_filesystem_writes_do_not_open_raw_sector_access() {
    let mut volume = mount(fat32().disk);
    assert!(volume.write("mantos/bin/hello", b"new"));
    assert_eq!(read(&mut volume, "mantos/bin/hello"), b"new");
    assert!(volume.append("mantos/bin/hello", b"!"));
    assert_eq!(read(&mut volume, "mantos/bin/hello"), b"new!");
    assert!(volume.create_directory("mantos/new"));
    assert!(volume.write("mantos/new/note.txt", b"note"));
    assert!(volume.rename("mantos/new/note.txt", "mantos/new/renamed.txt"));
    assert!(volume.set_length("mantos/new/renamed.txt", 6));
    assert_eq!(read(&mut volume, "mantos/new/renamed.txt"), b"note\0\0");
    assert!(volume.delete("mantos/new/renamed.txt"));
    assert!(!volume.is_file("mantos/new/renamed.txt"));
    let disk = volume.device_mut().device();
    assert!(disk.written.iter().all(|&lba| (64..264).contains(&lba)));
    assert_eq!(
        volume.device_mut().write_sector(0, &[1; SECTOR_SIZE]),
        Err(BlockError::WriteUnsupported)
    );
}

#[test]
fn fat16_and_exfat_remain_read_only_at_the_filesystem_layer() {
    let mut fat16 = mount(fat16());
    assert!(!fat16.write("mantos/hello", b"new"));
    let mut exfat = mount(exfat().disk);
    assert!(!exfat.write("mantos/bin/hello", b"new"));
}
