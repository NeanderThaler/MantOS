use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::vec::Vec;

use mantos_arm_smoke::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_arm_smoke::fat32::{DirectoryEntryInfo, Fat32};
use mantos_arm_smoke::preallocated_log::{LogSectorIo, PreallocatedLog, SLOT_SIZE};
use mantos_arm_smoke::sdhost::{
    CheckedWriteResult, SdHostError, StorageModification, WriteError, WritePhase,
};
use mantos_core::log::Record;

const PARTITION_START: u64 = 8;
const PARTITION_SECTORS: u64 = 256;
const DEVICE_SECTORS: u64 = PARTITION_START + PARTITION_SECTORS;
const SECTORS_PER_CLUSTER: u64 = 8;
const FAT_SIZE_SECTORS: u64 = 4;
const SLOT_COUNT: usize = 6;
const LOG_FILE_SIZE: usize = SLOT_COUNT * SLOT_SIZE;
const FAT32_EOC: u32 = 0x0fff_fff8;

struct FakeDevice {
    sectors: Vec<Sector>,
    writes: Vec<u64>,
}

impl FakeDevice {
    fn new(sector_count: u64) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; sector_count as usize],
            writes: Vec::new(),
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
        let index = usize::try_from(lba).map_err(|_| BlockError::OutOfBounds)?;
        let source = self.sectors.get(index).ok_or(BlockError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.writes.push(lba);
        let index = usize::try_from(lba).map_err(|_| BlockError::OutOfBounds)?;
        let destination = self
            .sectors
            .get_mut(index)
            .ok_or(BlockError::OutOfBounds)?;
        destination.copy_from_slice(buffer);
        Ok(())
    }
}

fn outside_write() -> WriteError {
    WriteError {
        phase: WritePhase::BeforeLaunch,
        error: SdHostError::OutOfBounds,
        storage: StorageModification::NotModified,
    }
}

impl LogSectorIo for FakeDevice {
    fn sector_count(&self) -> u64 {
        self.sectors.len() as u64
    }

    fn read_sector(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), SdHostError> {
        let index = usize::try_from(lba).map_err(|_| SdHostError::OutOfBounds)?;
        let source = self
            .sectors
            .get(index)
            .ok_or(SdHostError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, buffer: &Sector) -> CheckedWriteResult {
        self.writes.push(lba);
        let index = usize::try_from(lba).map_err(|_| outside_write())?;
        let destination = self.sectors.get_mut(index).ok_or_else(outside_write)?;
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

fn set_fat(device: &mut FakeDevice, fat_lba: u64, cluster: u32, value: u32) {
    let offset = cluster as usize * 4;
    let lba = fat_lba + (offset / SECTOR_SIZE) as u64;
    let mut sector = device.sectors[lba as usize];
    put_u32(&mut sector, offset % SECTOR_SIZE, value);
    device.set_sector(lba, &sector);
}

fn fake_device() -> FakeDevice {
    let mut device = FakeDevice::new(DEVICE_SECTORS);

    let mut mbr = [0; SECTOR_SIZE];
    let partition = 446;
    mbr[partition + 4] = 0x0c;
    put_u32(&mut mbr, partition + 8, PARTITION_START as u32);
    put_u32(&mut mbr, partition + 12, PARTITION_SECTORS as u32);
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    device.set_sector(0, &mbr);

    let mut bpb = [0; SECTOR_SIZE];
    bpb[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put_u16(&mut bpb, 11, SECTOR_SIZE as u16);
    bpb[13] = SECTORS_PER_CLUSTER as u8;
    put_u16(&mut bpb, 14, 1);
    bpb[16] = 2;
    put_u32(&mut bpb, 32, PARTITION_SECTORS as u32);
    put_u32(&mut bpb, 36, FAT_SIZE_SECTORS as u32);
    put_u32(&mut bpb, 44, 2);
    bpb[510] = 0x55;
    bpb[511] = 0xaa;
    device.set_sector(PARTITION_START, &bpb);

    let first_fat = PARTITION_START + 1;
    for fat_lba in [first_fat, first_fat + FAT_SIZE_SECTORS] {
        set_fat(&mut device, fat_lba, 2, FAT32_EOC);
    }
    device
}

fn preallocate_log_file() -> (FakeDevice, u64, DirectoryEntryInfo) {
    let mut fat = Fat32::mount(fake_device()).unwrap();
    fat.append_file("/MANTOS.LOG", &vec![0; LOG_FILE_SIZE])
        .unwrap();

    let mut entries = [DirectoryEntryInfo::EMPTY; 1];
    assert_eq!(fat.list_directory("/", &mut entries), Ok(1));
    let entry = entries[0];
    assert_eq!(&entry.name[..entry.name_len], b"MANTOS.LOG");
    assert_eq!(entry.file_size as usize, LOG_FILE_SIZE);
    assert_eq!(entry.file_size as usize % SECTOR_SIZE, 0);
    assert!(SLOT_COUNT as u64 <= fat.geometry().sectors_per_cluster());

    let first_lba = fat
        .geometry()
        .data_start_absolute_lba()
        .unwrap()
        + (u64::from(entry.first_cluster) - 2) * fat.geometry().sectors_per_cluster();
    (fat.into_inner(), first_lba, entry)
}

fn record(run_id: u32, sequence: u64, payload: &'static str) -> Record<'static> {
    Record::new(run_id, sequence, 3, 1_000 + sequence, 0, payload).unwrap()
}

fn encoded_slot(record: Record<'_>) -> Sector {
    let mut slot = [0; SLOT_SIZE];
    let length = record.encode(&mut slot).unwrap();
    assert!(slot[length..].iter().all(|byte| *byte == 0));
    slot
}

fn assert_valid_slot(bytes: &[u8], expected: Record<'_>) {
    assert_eq!(bytes.len(), SLOT_SIZE);
    let length = expected.encoded_len();
    assert_eq!(Record::decode(&bytes[..length]).unwrap(), expected);
    assert!(bytes[length..].iter().all(|byte| *byte == 0));
}

fn assert_zero_slot(bytes: &[u8]) {
    assert_eq!(bytes.len(), SLOT_SIZE);
    assert!(bytes.iter().all(|byte| *byte == 0));
}

fn read_log_file(fat: &mut Fat32<FakeDevice>) -> (Vec<u8>, DirectoryEntryInfo) {
    let mut entries = [DirectoryEntryInfo::EMPTY; 1];
    assert_eq!(fat.list_directory("/", &mut entries), Ok(1));
    let entry = entries[0];
    assert_eq!(&entry.name[..entry.name_len], b"MANTOS.LOG");
    assert_eq!(entry.file_size as usize, LOG_FILE_SIZE);

    let mut bytes = vec![0; LOG_FILE_SIZE];
    let length = fat.read_file("/MANTOS.LOG", &mut bytes).unwrap();
    assert_eq!(length, LOG_FILE_SIZE);
    bytes.truncate(length);
    (bytes, entry)
}

fn assert_only_log_sectors_changed(
    before: &[Sector],
    after: &[Sector],
    first_lba: u64,
    slot_count: usize,
) {
    assert_eq!(before.len(), after.len());
    let end_lba = first_lba + slot_count as u64;
    for (index, (old, new)) in before.iter().zip(after).enumerate() {
        let lba = index as u64;
        if lba >= first_lba && lba < end_lba {
            continue;
        }
        assert_eq!(old, new, "sector {lba} changed outside the log");
    }
}

fn test_output_dir() -> PathBuf {
    std::env::var_os("MANTOS_TEST_OUTPUT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("kernel/arm/rust/target/preallocated-fat32-test"))
}

fn export_and_decode(
    output_dir: &Path,
    name: &str,
    bytes: &[u8],
    expected_status: i32,
    expected_output: &[&str],
) -> PathBuf {
    fs::create_dir_all(output_dir).unwrap();
    let path = output_dir.join(format!("{name}-{}.mlgr", std::process::id()));
    fs::write(&path, bytes).unwrap();

    let output = Command::new("python3")
        .arg("tools/misc/mlgr_slot_decode.py")
        .arg(&path)
        .output()
        .expect("run the existing MLGR slot decoder with python3");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    println!("decoder {path:?}: status={:?} stdout={stdout:?} stderr={stderr:?}", output.status);
    assert_eq!(
        output.status.code(),
        Some(expected_status),
        "unexpected decoder status; stdout={stdout:?} stderr={stderr:?}"
    );
    for expected in expected_output {
        assert!(
            stdout.contains(expected),
            "decoder output did not contain {expected:?}: {stdout:?}"
        );
    }
    path
}

#[test]
fn preallocated_log_appends_inside_fat32_file_without_metadata_writes() {
    let (mut device, first_lba, entry) = preallocate_log_file();
    let first = record(41, 1, "first");
    let second = record(41, 2, "second");
    let third = record(41, 3, "after damage");

    let mut expected = vec![0; LOG_FILE_SIZE];
    expected[..SLOT_SIZE].copy_from_slice(&encoded_slot(first));
    expected[SLOT_SIZE..2 * SLOT_SIZE].copy_from_slice(&encoded_slot(second));

    let before_appends = device.sectors.clone();
    device.writes.clear();
    {
        let mut log = PreallocatedLog::open(&mut device, first_lba, SLOT_COUNT as u64).unwrap();
        assert_eq!(log.first_lba(), first_lba);
        assert_eq!(log.end_lba(), first_lba + SLOT_COUNT as u64);
        log.append(first).unwrap();
        log.append(second).unwrap();
        assert_eq!(log.next_slot(), 2);
        assert_eq!(log.valid_count(), 2);
        assert_eq!(log.damaged_count(), 0);
        assert_eq!(log.device().writes, vec![first_lba, first_lba + 1]);
    }
    assert_only_log_sectors_changed(&before_appends, &device.sectors, first_lba, SLOT_COUNT);
    assert_eq!(device.writes, vec![first_lba, first_lba + 1]);

    let mut fat = Fat32::mount(device).unwrap();
    let (bytes, remounted_entry) = read_log_file(&mut fat);
    assert_eq!(remounted_entry, entry);
    assert_eq!(bytes, expected);
    assert_valid_slot(&bytes[..SLOT_SIZE], first);
    assert_valid_slot(&bytes[SLOT_SIZE..2 * SLOT_SIZE], second);
    for slot in 2..SLOT_COUNT {
        assert_zero_slot(&bytes[slot * SLOT_SIZE..(slot + 1) * SLOT_SIZE]);
    }
    assert_eq!(fat.device().writes, vec![first_lba, first_lba + 1]);
    let mut device = fat.into_inner();

    let output_dir = test_output_dir();
    export_and_decode(
        &output_dir,
        "preallocated-fat32-valid",
        &bytes,
        0,
        &["slot=0", "payload=\"first\"", "slot=1", "payload=\"second\"", "unused"],
    );

    let damaged = [0xa5; SLOT_SIZE];
    device.sectors[(first_lba + 2) as usize] = damaged;
    let before_recovery = device.sectors.clone();
    device.writes.clear();
    {
        let mut log = PreallocatedLog::open(&mut device, first_lba, SLOT_COUNT as u64).unwrap();
        assert_eq!(log.next_slot(), 3);
        assert_eq!(log.valid_count(), 2);
        assert_eq!(log.damaged_count(), 1);
        log.append(third).unwrap();
        assert_eq!(log.device().sectors[(first_lba + 2) as usize], damaged);
        assert_eq!(log.device().writes, vec![first_lba + 3]);
    }
    assert_only_log_sectors_changed(&before_recovery, &device.sectors, first_lba, SLOT_COUNT);
    assert_eq!(device.sectors[(first_lba + 2) as usize], damaged);
    assert_eq!(device.writes, vec![first_lba + 3]);

    expected[2 * SLOT_SIZE..3 * SLOT_SIZE].copy_from_slice(&damaged);
    expected[3 * SLOT_SIZE..4 * SLOT_SIZE].copy_from_slice(&encoded_slot(third));
    let mut fat = Fat32::mount(device).unwrap();
    let (bytes, remounted_entry) = read_log_file(&mut fat);
    assert_eq!(remounted_entry, entry);
    assert_eq!(bytes, expected);
    assert_valid_slot(&bytes[..SLOT_SIZE], first);
    assert_valid_slot(&bytes[SLOT_SIZE..2 * SLOT_SIZE], second);
    assert_eq!(&bytes[2 * SLOT_SIZE..3 * SLOT_SIZE], &damaged);
    assert_valid_slot(&bytes[3 * SLOT_SIZE..4 * SLOT_SIZE], third);
    for slot in 4..SLOT_COUNT {
        assert_zero_slot(&bytes[slot * SLOT_SIZE..(slot + 1) * SLOT_SIZE]);
    }
    assert_eq!(fat.device().writes, vec![first_lba + 3]);

    export_and_decode(
        &output_dir,
        "preallocated-fat32-damaged",
        &bytes,
        1,
        &["slot=2", "damaged error=", "payload=\"after damage\""],
    );
}
