use std::collections::BTreeMap;
use std::vec::Vec;

use mantos_arm_smoke::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_arm_smoke::fat32::Fat32;
use mantos_arm_smoke::native_log::{
    allow_next_append, open_existing, open_existing_bounded, open_verified, ExpectedLog,
    NativeLogError, MARKER_PAYLOAD, MAX_NATIVE_LOG_SLOTS,
};
use mantos_arm_smoke::preallocated_log::{PreallocatedLogError, PreallocatedLogState, SLOT_SIZE};
use mantos_arm_smoke::sdhost::{
    register_address, RegisterError, RegisterIo, SdHost, SdHostError, WritePhase, CMD13, CMD17, CMD24, SDARG, SDCMD,
    SDCMD_CMD_MASK, SDCMD_NEW_FLAG, SDDATA, SDEDM, SDEDM_FSM_DATAMODE, SDEDM_FSM_READDATA,
    SDEDM_FSM_WRITEDATA, SDHSTS, SDRSP0,
};
use mantos_core::log::Record;

const DEVICE_SECTORS: u64 = 560;
const P1_START: u64 = 8;
const P3_START: u64 = 300;
const PARTITION_SECTORS: u64 = 256;
const FAT_SIZE_SECTORS: u64 = 4;
const P1_DATA_LBA: u64 = P1_START + 9;
const P3_DATA_LBA: u64 = P3_START + 9;
const P3_FILE_LBA: u64 = P3_DATA_LBA + 1;
const FILE_SIZE: usize = 2 * SLOT_SIZE;
const FAT32_EOC: u32 = 0x0fff_fff8;
const R1_OK: u32 = (4 << 9) | (1 << 8);
const R1_PROGRAMMING: u32 = 7 << 9;
const RCA: u16 = 0x1234;
const FIFO_AVAILABLE: u32 = 8 << 4;

fn reg(offset: u32) -> u32 {
    register_address(offset)
}

#[derive(Clone, Copy)]
struct ActiveRead {
    lba: u64,
    word: usize,
}

struct ActiveWrite {
    lba: u64,
    words: Vec<u32>,
    done: bool,
}

struct FakeIo {
    registers: BTreeMap<u32, u32>,
    sectors: Vec<Sector>,
    block_addressing: bool,
    active_read: Option<ActiveRead>,
    active_write: Option<ActiveWrite>,
    cmd17_lbas: Vec<u64>,
    cmd24_lbas: Vec<u64>,
    register_writes: Vec<(u32, u32)>,
    /// Each register read takes 10 us when set.
    clock: Option<u32>,
    busy_micros: u32,
    busy_until: u32,
    /// Power fails after this many data words.
    cut_after_words: Option<usize>,
}

impl FakeIo {
    fn new(sectors: Vec<Sector>) -> Self {
        let mut registers = BTreeMap::new();
        registers.insert(reg(SDCMD), 0);
        registers.insert(reg(SDHSTS), 0);
        registers.insert(reg(SDRSP0), R1_OK);
        registers.insert(reg(SDEDM), SDEDM_FSM_DATAMODE);
        Self {
            registers,
            sectors,
            block_addressing: false,
            active_read: None,
            active_write: None,
            cmd17_lbas: Vec::new(),
            cmd24_lbas: Vec::new(),
            register_writes: Vec::new(),
            clock: None,
            busy_micros: 0,
            busy_until: 0,
            cut_after_words: None,
        }
    }

    fn programming(&self) -> bool {
        self.clock.is_some_and(|now| now < self.busy_until)
    }

    fn cut_power(&mut self) {
        let active = self.active_write.take().unwrap();
        let sector = &mut self.sectors[active.lba as usize];
        for (index, word) in active.words.iter().enumerate() {
            sector[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
    }

    fn sector_argument(&self) -> u64 {
        let argument = u64::from(self.registers.get(&reg(SDARG)).copied().unwrap_or(0));
        if self.block_addressing {
            argument
        } else {
            assert_eq!(argument % SECTOR_SIZE as u64, 0);
            argument / SECTOR_SIZE as u64
        }
    }

    fn launch_read(&mut self) {
        let lba = self.sector_argument();
        self.cmd17_lbas.push(lba);
        assert!((lba as usize) < self.sectors.len());
        self.active_read = Some(ActiveRead { lba, word: 0 });
        self.registers.insert(reg(SDRSP0), R1_OK);
        self.registers.insert(reg(SDHSTS), 0);
        self.registers.insert(reg(SDCMD), 0);
    }

    fn launch_write(&mut self) {
        let lba = self.sector_argument();
        self.cmd24_lbas.push(lba);
        assert!((lba as usize) < self.sectors.len());
        self.active_write = Some(ActiveWrite {
            lba,
            words: Vec::new(),
            done: false,
        });
        self.registers.insert(reg(SDRSP0), R1_OK);
        self.registers.insert(reg(SDHSTS), 0);
        self.registers.insert(reg(SDCMD), 0);
    }

    fn commit_write(&mut self) {
        let Some(active) = self.active_write.take() else {
            return;
        };
        assert!(active.done);
        assert_eq!(active.words.len(), SECTOR_SIZE / 4);
        let mut sector = [0u8; SECTOR_SIZE];
        for (index, word) in active.words.iter().enumerate() {
            sector[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        self.sectors[active.lba as usize] = sector;
        self.busy_until = self.clock.unwrap_or(0) + self.busy_micros;
    }
}

impl RegisterIo for FakeIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        self.clock = self.clock.map(|now| now + 10);
        if address == reg(SDDATA) {
            let active = self.active_read.as_mut().expect("data read without CMD17");
            let sector = &self.sectors[active.lba as usize];
            let offset = active.word * 4;
            let word = u32::from_le_bytes([
                sector[offset],
                sector[offset + 1],
                sector[offset + 2],
                sector[offset + 3],
            ]);
            active.word += 1;
            return Ok(word);
        }

        if address == reg(SDEDM) {
            if let Some(active) = self.active_read {
                if active.word < SECTOR_SIZE / 4 {
                    return Ok(FIFO_AVAILABLE | SDEDM_FSM_READDATA);
                }
                self.active_read = None;
                return Ok(SDEDM_FSM_DATAMODE);
            }
            if let Some(active) = &self.active_write {
                if !active.done {
                    let used = active.words.len() % 16;
                    return Ok(((used as u32) << 4) | SDEDM_FSM_WRITEDATA);
                }
                self.commit_write();
                return Ok(SDEDM_FSM_DATAMODE);
            }
            return Ok(SDEDM_FSM_DATAMODE);
        }

        Ok(self.registers.get(&address).copied().unwrap_or(0))
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        self.register_writes.push((address, value));
        if address == reg(SDHSTS) {
            let status = self.registers.get(&address).copied().unwrap_or(0);
            self.registers.insert(address, status & !value);
            return Ok(());
        }
        if address == reg(SDARG) {
            self.registers.insert(address, value);
            return Ok(());
        }
        if address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0 {
            match value & SDCMD_CMD_MASK {
                command if command == CMD17 => {
                    assert!(!self.programming(), "read from a busy card");
                    self.launch_read()
                }
                command if command == CMD13 => {
                    assert_eq!(self.registers[&reg(SDARG)], u32::from(RCA) << 16);
                    let state = if self.programming() { R1_PROGRAMMING } else { R1_OK };
                    self.registers.insert(reg(SDRSP0), state);
                }
                command if command == CMD24 => self.launch_write(),
                _ => panic!("unexpected SD command {value:#x}"),
            }
            return Ok(());
        }
        if address == reg(SDDATA) {
            let active = self
                .active_write
                .as_mut()
                .expect("data write without CMD24");
            if self.cut_after_words == Some(active.words.len()) {
                self.cut_power();
                return Err(RegisterError::Failed);
            }
            active.words.push(value);
            if active.words.len() == SECTOR_SIZE / 4 {
                active.done = true;
            }
            return Ok(());
        }
        self.registers.insert(address, value);
        Ok(())
    }

    fn micros(&mut self) -> Option<u32> {
        self.clock
    }
}

impl RegisterIo for &mut FakeIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        (**self).read(address)
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        (**self).write(address, value)
    }

    fn micros(&mut self) -> Option<u32> {
        (**self).micros()
    }
}

fn initialized_host(io: &mut FakeIo) -> SdHost<&mut FakeIo> {
    let mut host = SdHost::new(io, DEVICE_SECTORS, false, 4096);
    host.initialize().unwrap();
    host.configure_geometry(DEVICE_SECTORS, false).unwrap();
    assert!(host.is_initialized());
    host.io_mut().register_writes.clear();
    host
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn set_partition(sector: &mut [u8], index: usize, start: u64) {
    let offset = 446 + index * 16;
    sector[offset + 4] = 0x0c;
    put_u32(sector, offset + 8, start as u32);
    put_u32(sector, offset + 12, PARTITION_SECTORS as u32);
}

fn set_bpb(sector: &mut Sector) {
    sector[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put_u16(sector, 11, SECTOR_SIZE as u16);
    sector[13] = 1;
    put_u16(sector, 14, 1);
    sector[16] = 2;
    put_u32(sector, 32, PARTITION_SECTORS as u32);
    put_u32(sector, 36, FAT_SIZE_SECTORS as u32);
    put_u32(sector, 44, 2);
    sector[510] = 0x55;
    sector[511] = 0xaa;
}

fn set_fat(sectors: &mut [Sector], start: u64, cluster: u32, value: u32) {
    for fat_lba in [start + 1, start + 1 + FAT_SIZE_SECTORS] {
        let offset = cluster as usize * 4;
        let lba = fat_lba + (offset / SECTOR_SIZE) as u64;
        put_u32(&mut sectors[lba as usize], offset % SECTOR_SIZE, value);
    }
}

fn set_root_entry(sectors: &mut [Sector], root_lba: u64, name: [u8; 11], cluster: u32, size: u32) {
    let mut root = [0u8; SECTOR_SIZE];
    root[..11].copy_from_slice(&name);
    root[11] = 0x20;
    put_u16(&mut root, 20, (cluster >> 16) as u16);
    put_u16(&mut root, 26, cluster as u16);
    put_u32(&mut root, 28, size);
    sectors[root_lba as usize] = root;
}

fn test_record(run_id: u32, sequence: u64, payload: &'static str) -> Record<'static> {
    Record::new(run_id, sequence, 3, 1_000 + sequence, 0, payload).unwrap()
}

fn encoded_slot(record: Record<'_>) -> Sector {
    let mut slot = [0u8; SLOT_SIZE];
    let length = record.encode(&mut slot).unwrap();
    assert!(slot[length..].iter().all(|byte| *byte == 0));
    slot
}

fn storage_image() -> Vec<Sector> {
    let mut sectors = vec![[0u8; SECTOR_SIZE]; DEVICE_SECTORS as usize];
    let mut mbr = [0u8; SECTOR_SIZE];
    set_partition(&mut mbr, 0, P1_START);
    set_partition(&mut mbr, 2, P3_START);
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    sectors[0] = mbr;

    for start in [P1_START, P3_START] {
        set_bpb(&mut sectors[start as usize]);
        set_fat(&mut sectors, start, 2, FAT32_EOC);
    }
    set_fat(&mut sectors, P1_START, 3, FAT32_EOC);
    set_fat(&mut sectors, P3_START, 3, 4);
    set_fat(&mut sectors, P3_START, 4, FAT32_EOC);

    set_root_entry(
        &mut sectors,
        P1_DATA_LBA,
        *b"P1ONLY  LOG",
        3,
        SECTOR_SIZE as u32,
    );
    set_root_entry(
        &mut sectors,
        P3_DATA_LBA,
        *b"MANTOS  LOG",
        3,
        FILE_SIZE as u32,
    );
    sectors[P3_FILE_LBA as usize] = encoded_slot(test_record(7, 1, "existing"));
    sectors
}

fn expect_rejection(
    image: Vec<Sector>,
    partition: usize,
    filename: &str,
    expected: NativeLogError,
) {
    let original = image.clone();
    let mut io = FakeIo::new(image);
    let result = open_existing(initialized_host(&mut io), partition, filename);
    assert_eq!(result.err(), Some(expected));
    assert_eq!(io.sectors, original);
    assert!(io.cmd24_lbas.is_empty());
}

#[test]
fn opens_p3_validates_the_whole_chain_and_appends_without_metadata_writes() {
    let image = storage_image();
    let original = image.clone();
    let existing = test_record(7, 1, "existing");
    let appended = test_record(7, 2, "appended");
    let mut io = FakeIo::new(image);

    let mut log = open_existing(initialized_host(&mut io), 2, "MANTOS.LOG").unwrap();
    assert_eq!(log.first_lba(), P3_FILE_LBA);
    assert_eq!(log.slot_count(), 2);
    assert_eq!(log.next_slot(), 1);
    assert_eq!(log.valid_count(), 1);
    assert_eq!(log.device().io().sectors, original);
    assert!(log.device().io().cmd24_lbas.is_empty());
    assert!(log.device().io().cmd17_lbas.contains(&P3_FILE_LBA));
    assert!(log.device().io().cmd17_lbas.contains(&(P3_FILE_LBA + 1)));

    allow_next_append(&mut log, RCA).unwrap();
    log.append(appended).unwrap();
    assert_eq!(log.next_slot(), 2);
    assert_eq!(log.valid_count(), 2);
    assert_eq!(log.device().io().cmd24_lbas, vec![P3_FILE_LBA + 1]);
    assert_eq!(
        log.device().io().sectors[P3_FILE_LBA as usize],
        encoded_slot(existing)
    );
    assert_eq!(
        log.device().io().sectors[(P3_FILE_LBA + 1) as usize],
        encoded_slot(appended)
    );

    let host = log.into_inner();
    let mut fat = Fat32::mount_partition_at(host, 2).unwrap();
    let mut bytes = vec![0u8; FILE_SIZE];
    assert_eq!(fat.read_file("MANTOS.LOG", &mut bytes), Ok(FILE_SIZE));
    assert_eq!(&bytes[..SLOT_SIZE], &encoded_slot(existing));
    assert_eq!(&bytes[SLOT_SIZE..], &encoded_slot(appended));
    let io = fat.into_inner().into_io();
    assert_eq!(io.cmd24_lbas, vec![P3_FILE_LBA + 1]);
}

#[test]
fn block_device_writes_remain_unsupported_during_the_pipeline() {
    let mut io = FakeIo::new(storage_image());
    let mut host = initialized_host(&mut io);
    let sector = [0u8; SECTOR_SIZE];
    assert_eq!(
        BlockDevice::write_sector(&mut host, P3_FILE_LBA, &sector),
        Err(BlockError::WriteUnsupported)
    );
    assert!(host.io().cmd24_lbas.is_empty());
    assert_eq!(host.io().sectors, storage_image());
}

#[test]
fn rejects_the_wrong_partition_and_missing_root_file() {
    expect_rejection(
        storage_image(),
        0,
        "MANTOS.LOG",
        NativeLogError::NotFound,
    );
    expect_rejection(
        storage_image(),
        2,
        "P1ONLY.LOG",
        NativeLogError::NotFound,
    );
    expect_rejection(
        storage_image(),
        2,
        "MISSING.LOG",
        NativeLogError::NotFound,
    );
}

#[test]
fn rejects_empty_and_unaligned_files() {
    let mut empty = storage_image();
    put_u32(&mut empty[P3_DATA_LBA as usize], 28, 0);
    expect_rejection(empty, 2, "MANTOS.LOG", NativeLogError::EmptyFile);

    let mut unaligned = storage_image();
    put_u32(&mut unaligned[P3_DATA_LBA as usize], 28, 511);
    expect_rejection(
        unaligned,
        2,
        "MANTOS.LOG",
        NativeLogError::UnalignedFile,
    );
}

#[test]
fn rejects_an_oversized_log_before_recovery_writes() {
    let mut oversized = storage_image();
    let size = (MAX_NATIVE_LOG_SLOTS as u32 + 1) * SECTOR_SIZE as u32;
    put_u32(&mut oversized[P3_DATA_LBA as usize], 28, size);
    let original = oversized.clone();
    let mut io = FakeIo::new(oversized);
    let result = open_existing_bounded(
        initialized_host(&mut io),
        2,
        "MANTOS.LOG",
        MAX_NATIVE_LOG_SLOTS,
    );
    assert_eq!(result.err(), Some(NativeLogError::LogTooLarge));
    assert_eq!(io.sectors, original);
    assert!(io.cmd24_lbas.is_empty());
}

#[test]
fn rejects_a_broken_file_chain_without_writing_metadata() {
    let mut broken = storage_image();
    set_fat(&mut broken, P3_START, 3, FAT32_EOC);
    expect_rejection(broken, 2, "MANTOS.LOG", NativeLogError::Corrupt);
}

#[test]
fn rejects_a_fragmented_log_chain_without_writing() {
    let mut fragmented = storage_image();
    set_fat(&mut fragmented, P3_START, 3, 5);
    set_fat(&mut fragmented, P3_START, 5, FAT32_EOC);
    expect_rejection(
        fragmented,
        2,
        "MANTOS.LOG",
        NativeLogError::NonContiguous,
    );
}

#[test]
fn rejects_extra_clusters_beyond_the_preallocated_file() {
    let mut extra = storage_image();
    set_fat(&mut extra, P3_START, 4, 5);
    set_fat(&mut extra, P3_START, 5, FAT32_EOC);
    expect_rejection(extra, 2, "MANTOS.LOG", NativeLogError::Corrupt);
}

#[test]
fn rejects_non_8_3_names_and_uninitialized_hosts() {
    expect_rejection(
        storage_image(),
        2,
        "MANTOS.LONG",
        NativeLogError::InvalidName,
    );

    let mut io = FakeIo::new(storage_image());
    let host = SdHost::new(&mut io, DEVICE_SECTORS, false, 4096);
    assert_eq!(
        open_existing(host, 2, "MANTOS.LOG").err(),
        Some(NativeLogError::NotInitialized)
    );
    assert!(io.cmd24_lbas.is_empty());
}

const EXPECTED: ExpectedLog = ExpectedLog {
    first_lba: P3_FILE_LBA,
    slot_count: 2,
    marker_run_id: 99,
};

fn marked_image() -> Vec<Sector> {
    let mut image = storage_image();
    image[P3_FILE_LBA as usize] = encoded_slot(test_record(99, 0, MARKER_PAYLOAD));
    image
}

#[test]
fn a_verified_log_must_match_its_recorded_location_and_marker() {
    let open = |image: Vec<Sector>, expected| {
        let mut io = FakeIo::new(image);
        let error = open_verified(initialized_host(&mut io), 2, "MANTOS.LOG", expected).err();
        assert!(io.cmd24_lbas.is_empty());
        error
    };
    assert_eq!(open(marked_image(), EXPECTED), None);
    for moved in [
        ExpectedLog { first_lba: P3_FILE_LBA + 1, ..EXPECTED },
        ExpectedLog { slot_count: 3, ..EXPECTED },
    ] {
        assert_eq!(open(marked_image(), moved), Some(NativeLogError::LocationMismatch));
    }
    let retyped = |partition_type| {
        let mut image = marked_image();
        image[0][446 + 2 * 16 + 4] = partition_type;
        image
    };
    assert_eq!(open(retyped(0x83), EXPECTED), None);
    assert!(matches!(open(retyped(0x07), EXPECTED), Some(NativeLogError::Fat32(_))));
    let other = ExpectedLog { marker_run_id: 98, ..EXPECTED };
    assert_eq!(open(marked_image(), other), Some(NativeLogError::MarkerMismatch));
    let mut payload = marked_image();
    payload[P3_FILE_LBA as usize] = encoded_slot(test_record(99, 0, "other"));
    assert_eq!(open(payload, EXPECTED), Some(NativeLogError::MarkerMismatch));
}

#[test]
fn an_append_without_permission_never_reaches_the_card() {
    let mut io = FakeIo::new(marked_image());
    let mut log = open_verified(initialized_host(&mut io), 2, "MANTOS.LOG", EXPECTED).unwrap();
    let Err(PreallocatedLogError::Write(failure)) = log.append(test_record(5, 0, "x")) else {
        panic!("append was not refused");
    };
    assert_eq!(failure.error, SdHostError::WriteNotAllowed);
    drop(log);
    assert_eq!(io.sectors, marked_image());
    assert!(io.cmd24_lbas.is_empty());
}

#[test]
fn readback_waits_until_the_card_has_finished_programming() {
    for (busy_micros, finishes) in [(500_000, true), (2_000_000, false)] {
        let mut io = FakeIo::new(marked_image());
        io.clock = Some(0);
        io.busy_micros = busy_micros;
        let mut log = open_verified(initialized_host(&mut io), 2, "MANTOS.LOG", EXPECTED).unwrap();
        allow_next_append(&mut log, RCA).unwrap();
        match log.append(test_record(5, 0, "slow")) {
            Ok(()) => assert!(finishes),
            Err(PreallocatedLogError::Write(failure)) => {
                assert!(!finishes);
                assert_eq!(failure.phase, WritePhase::Completion);
                assert_eq!(failure.error, SdHostError::Timeout);
                assert_eq!(log.state(), PreallocatedLogState::NeedsRecovery);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn power_loss_during_a_write_damages_only_the_target_slot() {
    let target = P3_FILE_LBA as usize + 1;
    for words in 0..SECTOR_SIZE / 4 {
        let mut io = FakeIo::new(marked_image());
        io.cut_after_words = Some(words);
        let mut log = open_verified(initialized_host(&mut io), 2, "MANTOS.LOG", EXPECTED).unwrap();
        allow_next_append(&mut log, RCA).unwrap();
        log.append(test_record(5, 0, "interrupted")).unwrap_err();
        drop(log);

        let after = io.sectors.clone();
        let mut others = after.clone();
        others[target] = marked_image()[target];
        assert_eq!(others, marked_image(), "{words} words");

        // The next boot leaves the damaged slot alone and never reuses it.
        let mut io = FakeIo::new(after.clone());
        let reopened = open_verified(initialized_host(&mut io), 2, "MANTOS.LOG", EXPECTED);
        if words == 0 {
            assert_eq!(reopened.unwrap().next_slot(), 1);
        } else {
            let error = reopened.err();
            assert_eq!(error, Some(NativeLogError::Log(PreallocatedLogError::Full)));
        }
        assert_eq!(io.sectors, after);
    }
}
