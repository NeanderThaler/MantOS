use std::collections::VecDeque;
use std::vec::Vec;

use mantos_arm_smoke::block::{Sector, SECTOR_SIZE};
use mantos_arm_smoke::preallocated_log::{
    LogSectorIo, PreallocatedLog, PreallocatedLogError, PreallocatedLogState, SLOT_SIZE,
};
use mantos_arm_smoke::sdhost::{
    SdHostError, StorageModification, WriteError, WritePhase,
};
use mantos_core::log::Record;

const FIRST_LBA: u64 = 10;

#[derive(Clone, Copy)]
struct WriteScript {
    error: WriteError,
    modify: bool,
}

struct FakeDevice {
    sectors: Vec<Sector>,
    read_calls: usize,
    write_calls: usize,
    fail_read_at: Option<usize>,
    fail_readback: bool,
    corrupt_readback: bool,
    readback_pending: bool,
    write_scripts: VecDeque<WriteScript>,
}

impl FakeDevice {
    fn new(slot_count: usize) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; slot_count],
            read_calls: 0,
            write_calls: 0,
            fail_read_at: None,
            fail_readback: false,
            corrupt_readback: false,
            readback_pending: false,
            write_scripts: VecDeque::new(),
        }
    }

    fn set_record(&mut self, slot: usize, record: Record<'_>) {
        let mut sector = [0; SECTOR_SIZE];
        record.encode(&mut sector).unwrap();
        self.sectors[slot] = sector;
    }

    fn script_write(&mut self, error: WriteError, modify: bool) {
        self.write_scripts.push_back(WriteScript { error, modify });
    }
}

impl LogSectorIo for FakeDevice {
    fn sector_count(&self) -> u64 {
        (FIRST_LBA + self.sectors.len() as u64) as u64
    }

    fn read_sector(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), SdHostError> {
        self.read_calls += 1;
        if self.fail_read_at == Some(self.read_calls) {
            self.fail_read_at = None;
            return Err(SdHostError::Timeout);
        }
        if self.fail_readback && self.readback_pending {
            self.readback_pending = false;
            return Err(SdHostError::RegisterFailed);
        }
        let index = lba
            .checked_sub(FIRST_LBA)
            .and_then(|index| usize::try_from(index).ok())
            .ok_or(SdHostError::OutOfBounds)?;
        let source = self.sectors.get(index).ok_or(SdHostError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        if self.corrupt_readback && self.readback_pending {
            self.readback_pending = false;
            buffer[SLOT_SIZE - 1] = 1;
        }
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, buffer: &Sector) -> Result<(), WriteError> {
        self.write_calls += 1;
        let lba = lba
            .checked_sub(FIRST_LBA)
            .and_then(|index| usize::try_from(index).ok())
            .ok_or_else(|| WriteError {
                phase: WritePhase::BeforeLaunch,
                error: SdHostError::OutOfBounds,
                storage: StorageModification::NotModified,
            })?;
        if let Some(script) = self.write_scripts.pop_front() {
            if script.modify {
                self.sectors[lba][..16].copy_from_slice(&buffer[..16]);
            }
            return Err(script.error);
        }
        self.sectors[lba].copy_from_slice(buffer);
        self.readback_pending = true;
        Ok(())
    }
}

fn record(run_id: u32, sequence: u64, payload: &'static str) -> Record<'static> {
    Record::new(run_id, sequence, 3, 1_000, 0, payload).unwrap()
}

fn write_error(phase: WritePhase, storage: StorageModification) -> WriteError {
    WriteError {
        phase,
        error: SdHostError::Timeout,
        storage,
    }
}

fn open(device: FakeDevice, slots: u64) -> PreallocatedLog<FakeDevice> {
    PreallocatedLog::open(device, FIRST_LBA, slots).unwrap()
}

#[test]
fn append_and_recovery_use_complete_zero_padded_slots() {
    let device = FakeDevice::new(5);
    let mut log = open(device, 4);
    log.append(record(7, 1, "first")).unwrap();
    log.append(record(99, 2, "different run")).unwrap();

    assert_eq!(log.next_slot(), 2);
    assert_eq!(log.valid_count(), 2);
    assert_eq!(log.damaged_count(), 0);
    let device = log.device();
    for (slot, expected) in [(0, record(7, 1, "first")), (1, record(99, 2, "different run"))] {
        let sector = &device.sectors[slot];
        let length = expected.encoded_len();
        assert_eq!(Record::decode(&sector[..length]).unwrap(), expected);
        assert!(sector[length..].iter().all(|byte| *byte == 0));
    }

    let mut recovered = PreallocatedLog::open(log.into_inner(), FIRST_LBA, 4).unwrap();
    assert_eq!(recovered.next_slot(), 2);
    assert_eq!(recovered.valid_count(), 2);
    recovered.append(record(100, 3, "third")).unwrap();
    assert_eq!(recovered.next_slot(), 3);
}

#[test]
fn recovery_skips_damaged_slots_and_never_reuses_nonzero_slots() {
    let mut device = FakeDevice::new(6);
    device.set_record(0, record(1, 1, "valid"));
    device.sectors[1] = [0x55; SECTOR_SIZE];
    device.set_record(2, record(2, 2, "also valid"));
    let damaged_before = device.sectors[1];

    let mut log = open(device, 5);
    assert_eq!(log.next_slot(), 3);
    assert_eq!(log.valid_count(), 2);
    assert_eq!(log.damaged_count(), 1);
    log.append(record(3, 3, "new")).unwrap();
    assert_eq!(log.device().sectors[1], damaged_before);
    assert_eq!(log.device().sectors[3][0..4], *b"MLGR");
    assert!(log.device().sectors[4].iter().all(|byte| *byte == 0));
}

#[test]
fn nonzero_padding_and_bad_records_are_damaged() {
    let mut device = FakeDevice::new(5);
    device.set_record(0, record(1, 1, "padding"));
    let record_len = record(1, 1, "padding").encoded_len();
    device.sectors[0][record_len] = 1;
    device.set_record(1, record(2, 2, "checksum"));
    device.sectors[1][record(2, 2, "checksum").encoded_len() - 1] ^= 1;
    device.sectors[2] = [0x80; SECTOR_SIZE];
    device.set_record(3, record(3, 3, "valid"));

    let log = open(device, 5);
    assert_eq!(log.next_slot(), 4);
    assert_eq!(log.valid_count(), 1);
    assert_eq!(log.damaged_count(), 3);
}

#[test]
fn torn_record_is_damaged_and_is_not_reused() {
    let mut device = FakeDevice::new(3);
    device.set_record(0, record(1, 1, "torn"));
    device.sectors[0][31..].fill(0);
    let torn = device.sectors[0];

    let mut log = open(device, 3);
    assert_eq!(log.next_slot(), 1);
    assert_eq!(log.valid_count(), 0);
    assert_eq!(log.damaged_count(), 1);
    log.append(record(2, 2, "after tear")).unwrap();
    assert_eq!(log.device().sectors[0], torn);
}

#[test]
fn a_nonzero_target_is_not_overwritten_and_latches_recovery() {
    let mut log = open(FakeDevice::new(3), 3);
    log.device_mut().sectors[0][17] = 0x42;
    let before = log.device().sectors[0];

    assert_eq!(
        log.append(record(1, 1, "must not write")),
        Err(PreallocatedLogError::NonZeroSlot)
    );
    assert_eq!(log.state(), PreallocatedLogState::NeedsRecovery);
    assert_eq!(log.next_slot(), 0);
    assert_eq!(log.device().write_calls, 0);
    assert_eq!(log.device().sectors[0], before);
    assert_eq!(
        log.append(record(1, 2, "refused")),
        Err(PreallocatedLogError::NeedsRecovery)
    );
    assert_eq!(log.device().write_calls, 0);
}

#[test]
fn readback_failure_does_not_advance_and_refuses_further_writes() {
    let mut log = open(FakeDevice::new(3), 3);
    log.device_mut().fail_readback = true;

    assert_eq!(
        log.append(record(1, 1, "uncertain")),
        Err(PreallocatedLogError::Readback(SdHostError::RegisterFailed))
    );
    assert_eq!(log.state(), PreallocatedLogState::NeedsRecovery);
    assert_eq!(log.next_slot(), 0);
    assert_eq!(log.valid_count(), 0);
    assert_eq!(log.device().write_calls, 1);
    assert_eq!(
        log.append(record(1, 2, "refused")),
        Err(PreallocatedLogError::NeedsRecovery)
    );
    assert_eq!(log.device().write_calls, 1);
}

#[test]
fn readback_mismatch_latches_recovery() {
    let mut log = open(FakeDevice::new(3), 3);
    log.device_mut().corrupt_readback = true;

    assert_eq!(
        log.append(record(1, 1, "bad readback")),
        Err(PreallocatedLogError::ReadbackMismatch)
    );
    assert_eq!(log.state(), PreallocatedLogState::NeedsRecovery);
    assert_eq!(log.next_slot(), 0);
    assert_eq!(log.device().write_calls, 1);
}

#[test]
fn partial_and_unknown_write_outcomes_require_recovery() {
    for storage in [
        StorageModification::MayHaveBeenModified,
        StorageModification::Unknown,
    ] {
        let mut log = open(FakeDevice::new(3), 3);
        log.device_mut().script_write(
            write_error(WritePhase::DataTransfer, storage),
            storage == StorageModification::MayHaveBeenModified,
        );

        assert_eq!(
            log.append(record(1, 1, "partial")),
            Err(PreallocatedLogError::Write(write_error(
                WritePhase::DataTransfer,
                storage,
            )))
        );
        assert_eq!(log.state(), PreallocatedLogState::NeedsRecovery);
        assert_eq!(log.next_slot(), 0);
        assert_eq!(
            log.append(record(1, 2, "refused")),
            Err(PreallocatedLogError::NeedsRecovery)
        );
        assert_eq!(log.device().write_calls, 1);
    }
}

#[test]
fn prelaunch_not_modified_write_can_be_retried() {
    let mut log = open(FakeDevice::new(3), 3);
    let failure = write_error(WritePhase::BeforeLaunch, StorageModification::NotModified);
    log.device_mut().script_write(failure, false);

    assert_eq!(
        log.append(record(1, 1, "retry")),
        Err(PreallocatedLogError::Write(failure))
    );
    assert_eq!(log.state(), PreallocatedLogState::Ready);
    assert_eq!(log.next_slot(), 0);
    log.append(record(1, 1, "retry")).unwrap();
    assert_eq!(log.next_slot(), 1);
    assert_eq!(log.valid_count(), 1);
    assert_eq!(log.device().write_calls, 2);
}

#[test]
fn full_region_returns_full_without_writing() {
    let mut device = FakeDevice::new(1);
    device.set_record(0, record(1, 1, "full"));
    let mut log = PreallocatedLog::new(device, FIRST_LBA, 1).unwrap();
    assert_eq!(log.recover(), Err(PreallocatedLogError::Full));
    assert_eq!(log.next_slot(), 1);
    assert_eq!(log.valid_count(), 1);
    assert_eq!(
        log.append(record(2, 2, "no slot")),
        Err(PreallocatedLogError::Full)
    );
    assert_eq!(log.device().write_calls, 0);
}

#[test]
fn recovery_read_errors_latch_recovery() {
    let mut device = FakeDevice::new(2);
    device.fail_read_at = Some(1);
    let mut log = PreallocatedLog::new(device, FIRST_LBA, 2).unwrap();

    assert_eq!(
        log.recover(),
        Err(PreallocatedLogError::Read(SdHostError::Timeout))
    );
    assert_eq!(log.state(), PreallocatedLogState::NeedsRecovery);
    assert_eq!(log.device().write_calls, 0);
    assert_eq!(
        log.append(record(1, 1, "refused")),
        Err(PreallocatedLogError::NeedsRecovery)
    );
}

#[test]
fn geometry_is_checked_before_any_io() {
    let device = FakeDevice::new(1);
    assert_eq!(
        PreallocatedLog::new(device, FIRST_LBA, 0).err(),
        Some(PreallocatedLogError::InvalidGeometry)
    );

    let device = FakeDevice::new(1);
    assert_eq!(
        PreallocatedLog::new(device, 0, 1).err(),
        Some(PreallocatedLogError::InvalidGeometry)
    );

    let device = FakeDevice::new(1);
    assert_eq!(
        PreallocatedLog::new(device, u64::MAX, 2).err(),
        Some(PreallocatedLogError::GeometryOverflow)
    );

    let device = FakeDevice::new(1);
    assert_eq!(
        PreallocatedLog::new(device, u64::MAX / SECTOR_SIZE as u64, 2).err(),
        Some(PreallocatedLogError::GeometryOverflow)
    );

    let device = FakeDevice::new(1);
    assert_eq!(
        PreallocatedLog::new(device, FIRST_LBA + 1, 1).err(),
        Some(PreallocatedLogError::OutsideDevice)
    );
}

#[test]
fn borrowed_device_can_be_used_for_recovery_and_append() {
    let mut device = FakeDevice::new(2);
    {
        let mut log = PreallocatedLog::open(&mut device, FIRST_LBA, 2).unwrap();
        log.append(record(1, 1, "borrowed")).unwrap();
    }
    assert_eq!(device.write_calls, 1);
}
