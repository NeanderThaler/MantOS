//! Disposable dedicated FAT32 boot test; `cargo test --lib internal_bootstrap -- --ignored`.
extern crate std;
use std::format;
use std::string::ToString;

use std::fs::{File, OpenOptions};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::process::Command;

use mantos_core::{block::{BlockDevice, BlockError, Sector}, dedicated_volume::Expected, fat32::Fat32, partition::Partition};

const START: u64 = 2048;
const SECTORS: u64 = 4_194_304;
const TOTAL: u64 = START + SECTORS + 2048;
const EXPECTED: Expected = Expected {
    disk_sectors: TOTAL,
    slot: 2,
    type_guid: [0x31; 16],
    partition_guid: [0x42; 16],
    start: START,
    sectors: SECTORS,
};

struct Image(PathBuf);
impl Drop for Image {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Image {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "mantos-dedicated-{}-{}.img",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let image = Self(path);
        file.set_len((START + SECTORS) * 512).unwrap();
        assert!(Command::new("mkfs.fat")
            .args([
                "--invariant",
                "-a",
                "-F",
                "32",
                "-S",
                "512",
                "-s",
                "8",
                "--offset=2048",
            ])
            .arg(&image.0)
            .arg((SECTORS / 2).to_string())
            .status()
            .unwrap()
            .success());
        file.set_len(TOTAL * 512).unwrap();
        let mut table = [0; 512];
        table[128..144].copy_from_slice(&EXPECTED.type_guid);
        table[144..160].copy_from_slice(&EXPECTED.partition_guid);
        put64(&mut table, 160, START);
        put64(&mut table, 168, START + SECTORS - 1);
        let mut header = [0; 512];
        header[..8].copy_from_slice(b"EFI PART");
        put32(&mut header, 8, 0x10000);
        put32(&mut header, 12, 92);
        put64(&mut header, 24, 1);
        put64(&mut header, 32, TOTAL - 1);
        put64(&mut header, 40, 3);
        put64(&mut header, 48, TOTAL - 3);
        header[56..72].fill(0x65);
        put64(&mut header, 72, 2);
        put32(&mut header, 80, 4);
        put32(&mut header, 84, 128);
        put32(&mut header, 88, crc(&table));
        let checksum = crc(&header[..92]);
        put32(&mut header, 16, checksum);
        file.write_all_at(&header, 512).unwrap();
        file.write_all_at(&table, 1024).unwrap();
        put32(&mut header, 16, 0);
        put64(&mut header, 24, TOTAL - 1);
        put64(&mut header, 32, 1);
        put64(&mut header, 72, TOTAL - 2);
        let backup_crc = crc(&header[..92]);
        put32(&mut header, 16, backup_crc);
        file.write_all_at(&table, (TOTAL - 2) * 512).unwrap();
        file.write_all_at(&header, (TOTAL - 1) * 512).unwrap();
        let mut mbr = [0; 512];
        mbr[450] = 0xee;
        put32(&mut mbr, 454, 1);
        put32(&mut mbr, 458, (TOTAL - 1) as u32);
        mbr[510..].copy_from_slice(&[0x55, 0xaa]);
        file.write_all_at(&mbr, 0).unwrap();
        file.sync_all().unwrap();
        let metadata = file.metadata().unwrap();
        assert_eq!(metadata.len(), TOTAL * 512);
        assert!(metadata.blocks() * 512 < 16 * 1024 * 1024);
        image
    }

    fn disk(&self) -> Disk {
        Disk {
            file: OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.0)
                .unwrap(),
            corrupt_readback: None,
        }
    }

}

struct Disk {
    file: File,
    corrupt_readback: Option<u64>,
}
impl BlockDevice for Disk {
    fn sector_count(&self) -> u64 {
        TOTAL
    }
    fn read_sector_data(&mut self, lba: u64, output: &mut Sector) -> Result<(), BlockError> {
        self.file.read_exact_at(output, lba * 512).unwrap();
        if self.corrupt_readback == Some(lba) {
            output[0] ^= 1;
        }
        Ok(())
    }
    fn write_sector_data(&mut self, lba: u64, input: &Sector) -> Result<(), BlockError> {
        self.file.write_all_at(input, lba * 512).unwrap();
        Ok(())
    }
}
fn put32(b: &mut [u8], n: usize, v: u32) {
    b[n..n + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], n: usize, v: u64) {
    b[n..n + 8].copy_from_slice(&v.to_le_bytes());
}
fn crc(b: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &v in b {
        c ^= u32::from(v);
        for _ in 0..8 {
            c = c >> 1 ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1));
        }
    }
    !c
}

#[test]
#[ignore = "explicit sparse FAT32 image fixture; requires mkfs.fat"]
fn internal_bootstrap_selects_or_falls_back_without_writes() {
    use super::bootstrap::{handoff, select, select_pinned, Failure, Selected};
    use mantos_core::sha256::Sha256;

    fn hash(bytes: &[u8]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(bytes);
        hash.finish()
    }

    fn record(slot: u8, generation: u64, image: &[u8]) -> [u8; 88] {
        let mut record = [0; 88];
        record[..7].copy_from_slice(b"MABOOT\x01");
        record[7] = slot;
        put64(&mut record, 8, generation);
        put64(&mut record, 16, image.len() as u64);
        record[24..56].copy_from_slice(&hash(image));
        let digest = hash(&record[..56]);
        record[56..].copy_from_slice(&digest);
        record
    }

    let image = Image::new();
    let mut fs = Fat32::mount_partition(image.disk(), Partition::new(0, 0x0c, START, SECTORS).unwrap()).unwrap();
    fs.create_directory("/MantOS").unwrap();
    fs.create_directory("/MantOS/kernel").unwrap();
    let mut a = [0; 4112];
    a[..8].copy_from_slice(b"ANDROID!");
    put32(&mut a, 8, 64);
    put32(&mut a, 36, 2048);
    put32(&mut a, 2048 + 36, 0x016f_2818);
    put32(&mut a, 2048 + 44, 64);
    a[4096..].copy_from_slice(b"SEANDROIDENFORCE");
    let mut b = a;
    b[2048 + 48] = 2;
    let input = image.0.with_extension("boot-fixture");
    let output = image.0.with_extension("slot-record");
    std::fs::write(&input, a).unwrap();
    let status = Command::new("python3")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tools/misc/make_tablet_slot_record.py"))
        .args(["a", "1"])
        .args([&input, &output])
        .status()
        .unwrap();
    assert!(status.success());
    let generated = std::fs::read(&output).unwrap();
    std::fs::remove_file(input).unwrap();
    std::fs::remove_file(output).unwrap();
    assert_eq!(generated, record(0, 1, &a));
    fs.write_file("/MantOS/kernel/a.img", &a).unwrap();
    fs.write_file("/MantOS/kernel/a.rec", &generated).unwrap();
    fs.flush().unwrap();

    struct ReadOnly(Disk);
    impl BlockDevice for ReadOnly {
        fn sector_count(&self) -> u64 {
            self.0.sector_count()
        }
        fn read_sector_data(&mut self, lba: u64, out: &mut Sector) -> Result<(), BlockError> {
            self.0.read_sector_data(lba, out)
        }
        fn write_sector_data(&mut self, _: u64, _: &Sector) -> Result<(), BlockError> {
            panic!("bootstrap attempted to write")
        }
    }

    let choose = |slot, generation, bytes: &[u8]| {
        let mut stage = [0; 8192];
        let chosen = select(ReadOnly(image.disk()), EXPECTED, &mut stage).unwrap();
        assert_eq!(
            (chosen.slot, chosen.generation, chosen.kernel),
            (slot, generation, (2048, 64))
        );
        assert_eq!(&stage[..chosen.image_length], bytes);
        assert_eq!(handoff(false, false, &chosen), Some((2048, 64)));
        assert_eq!(handoff(true, false, &chosen), None);
        assert_eq!(handoff(false, true, &chosen), None);
        assert_eq!(
            handoff(
                false,
                false,
                &Selected {
                    kernel: (2048, 63),
                    ..chosen
                }
            ),
            None
        );
    };
    choose(0, 1, &a);
    let mut damaged = image.disk();
    damaged.corrupt_readback = Some(TOTAL - 1);
    assert!(matches!(
        select(ReadOnly(damaged), EXPECTED, &mut [0; 8192]),
        Err(Failure::Volume(_))
    ));
    fs.write_file("/MantOS/kernel/b.img", &b[..2048]).unwrap();
    fs.write_file("/MantOS/kernel/b.rec", &record(1, 2, &b))
        .unwrap();
    fs.flush().unwrap();
    choose(0, 1, &a); // publication without the full image

    fs.write_file("/MantOS/kernel/b.img", &b).unwrap();
    fs.flush().unwrap();
    choose(1, 2, &b);
    assert_eq!(select_pinned(ReadOnly(image.disk()), EXPECTED, &mut [0; 8192], &hash(&a)).unwrap().slot, 0);
    assert!(matches!(select_pinned(ReadOnly(image.disk()), EXPECTED, &mut [0; 8192], &[0; 32]),
        Err(Failure::NoBootableSlot)));
    let mut bad = b;
    bad[4096] ^= 1;
    fs.write_file("/MantOS/kernel/b.img", &bad).unwrap();
    fs.flush().unwrap();
    choose(0, 1, &a); // same length, wrong digest
    fs.write_file("/MantOS/kernel/b.rec", &record(1, 2, &bad))
        .unwrap();
    fs.flush().unwrap();
    choose(0, 1, &a); // digest matches, but not a bootable tablet image
    let mut torn = record(1, 2, &b);
    torn[20] ^= 1;
    fs.write_file("/MantOS/kernel/b.rec", &torn).unwrap();
    fs.flush().unwrap();
    choose(0, 1, &a);

    fs.write_file("/MantOS/kernel/b.rec", &record(1, 1, &b))
        .unwrap();
    fs.flush().unwrap();
    assert!(matches!(
        select(ReadOnly(image.disk()), EXPECTED, &mut [0; 8192]),
        Err(Failure::ConflictingGenerations)
    ));
    fs.write_file("/MantOS/kernel/a.rec", &[]).unwrap();
    fs.flush().unwrap();
    assert!(matches!(
        select(ReadOnly(image.disk()), EXPECTED, &mut [0; 8192]),
        Err(Failure::NoBootableSlot)
    ));
}
