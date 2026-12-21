use std::collections::{BTreeMap, VecDeque};

use mantos_arm_smoke::block::{BlockDevice, BlockError};
use mantos_arm_smoke::sdhost::{
    register_address, RegisterError, RegisterIo, SdHost, SdHostError, CMD17, CMD17_LAUNCH, SDARG,
    SDCDIV, SDCMD, SDCMD_CMD_MASK, SDCMD_FAIL_FLAG, SDCMD_NEW_FLAG, SDDATA, SDEDM,
    SDEDM_FORCE_DATA_MODE, SDEDM_FSM_DATAMODE, SDEDM_FSM_READDATA, SDEDM_FSM_READWAIT, SDHBCT,
    SDHBLC, SDHCFG, SDHCFG_BUSY_IRPT_EN, SDHCFG_DATA_IRPT_EN, SDHSTS, SDHSTS_BLOCK_IRPT,
    SDHSTS_CMD_TIME_OUT, SDHSTS_CRC16_ERROR, SDHSTS_CRC7_ERROR, SDHSTS_DATA_FLAG,
    SDHSTS_ERROR_MASK, SDHSTS_FIFO_ERROR, SDRSP0, SDTOUT, SDVDD, SECTOR_SIZE,
};

const R1_OK: u32 = (4 << 9) | (1 << 8);
const FIFO_AVAILABLE: u32 = 8 << 4;
const FIFO_EMPTY: u32 = 0;

fn reg(offset: u32) -> u32 {
    register_address(offset)
}

#[derive(Default)]
struct MockIo {
    defaults: BTreeMap<u32, u32>,
    reads: BTreeMap<u32, VecDeque<Result<u32, RegisterError>>>,
    writes: Vec<(u32, u32)>,
    read_calls: usize,
    data_reads: usize,
    data_active: bool,
    fifo_empty: bool,
    complete_transfer: bool,
    final_fsm: u32,
    final_status_error: bool,
    fail_write_at: Option<usize>,
    write_calls: usize,
}

impl MockIo {
    fn new() -> Self {
        let mut mock = Self::default();
        mock.defaults.insert(reg(SDCMD), 0);
        mock.defaults
            .insert(reg(SDHSTS), SDHSTS_DATA_FLAG | SDHSTS_BLOCK_IRPT);
        mock.defaults.insert(reg(SDRSP0), R1_OK);
        mock.defaults.insert(reg(SDEDM), 0);
        mock.complete_transfer = true;
        mock.final_fsm = SDEDM_FSM_DATAMODE;
        mock
    }

    fn script(&mut self, offset: u32, values: &[u32]) {
        let queue = self.reads.entry(reg(offset)).or_default();
        for &value in values {
            queue.push_back(Ok(value));
        }
    }

    fn queue_data(&mut self, values: &[u32]) {
        let queue = self.reads.entry(reg(SDDATA)).or_default();
        for &value in values {
            queue.push_back(Ok(value));
        }
    }

    fn launch_cmd17(&mut self) {
        self.data_active = true;
    }
}

impl RegisterIo for MockIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        self.read_calls += 1;
        if address == reg(SDDATA) {
            self.data_reads += 1;
            self.fifo_empty = self.data_reads >= SECTOR_SIZE / 4;
            if self.final_status_error && self.fifo_empty {
                self.defaults.insert(reg(SDHSTS), SDHSTS_CRC16_ERROR);
            }
        }
        if address == reg(SDHSTS) {
            if let Some(value) = self.reads.get_mut(&address) {
                if let Some(value) = value.pop_front() {
                    return value;
                }
            }
            return Ok(self.defaults.get(&address).copied().unwrap_or(0));
        }
        if let Some(queue) = self.reads.get_mut(&address) {
            if let Some(value) = queue.pop_front() {
                return value;
            }
        }
        if address == reg(SDEDM) && self.data_active {
            if self.fifo_empty && self.complete_transfer {
                self.data_active = false;
                return Ok(self.final_fsm);
            }
            let available = if self.fifo_empty {
                FIFO_EMPTY
            } else {
                FIFO_AVAILABLE
            };
            return Ok((available | SDEDM_FSM_READDATA) as u32);
        }
        Ok(self.defaults.get(&address).copied().unwrap_or(0))
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        self.write_calls += 1;
        self.writes.push((address, value));
        if self.fail_write_at == Some(self.write_calls) {
            return Err(RegisterError::Failed);
        }
        if address == reg(SDHSTS) {
            let status = self.defaults.get(&address).copied().unwrap_or(0);
            self.defaults.insert(address, status & !value);
        }
        if address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0 && value & SDCMD_CMD_MASK == CMD17 {
            self.launch_cmd17();
        }
        Ok(())
    }
}

fn initialized(
    mock: MockIo,
    sector_count: u64,
    block_addressing: bool,
    max_polls: usize,
) -> SdHost<MockIo> {
    let mut host = SdHost::new(mock, sector_count, block_addressing, max_polls);
    host.initialize().unwrap();
    host.io_mut().writes.clear();
    host.io_mut().read_calls = 0;
    host.io_mut().data_reads = 0;
    host.io_mut().write_calls = 0;
    host.io_mut().data_active = false;
    host
}

#[test]
fn initializes_only_controller_registers() {
    let mut host = SdHost::new(MockIo::new(), 1, true, 100);
    assert!(!host.is_initialized());
    assert_eq!(host.initialize(), Ok(()));
    assert!(host.is_initialized());

    let writes = &host.io().writes;
    assert!(writes.contains(&(reg(SDVDD), 0)));
    assert!(writes.contains(&(reg(SDVDD), 1)));
    assert!(writes.contains(&(reg(SDTOUT), 0x00f0_0000)));
    assert!(writes.contains(&(reg(SDCDIV), 0)));
    assert!(writes.contains(&(reg(SDHCFG), 0)));
    assert!(writes.contains(&(reg(SDEDM), (4 << 9) | (4 << 14))));
    assert!(!writes
        .iter()
        .any(|&(address, value)| address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0));
}

#[test]
fn launches_cmd17_with_new_read_and_short_response_flags() {
    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_NEW_FLAG, 0]);
    mock.script(SDHSTS, &[0, 0]);
    let mut host = initialized(mock, 4, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(host.read_sector(2, &mut output), Ok(()));
    assert_eq!(
        host.io().writes,
        [
            (
                reg(SDHCFG),
                (1 << 1) | (1 << 3) | SDHCFG_DATA_IRPT_EN | SDHCFG_BUSY_IRPT_EN,
            ),
            (reg(SDHBCT), SECTOR_SIZE as u32),
            (reg(SDHBLC), 1),
            (reg(SDARG), 2),
            (reg(SDCMD), CMD17_LAUNCH),
            (reg(SDHCFG), (1 << 1) | (1 << 3)),
        ]
    );
    assert_eq!(CMD17_LAUNCH, 0x8051);
}

#[test]
fn transfers_a_staged_little_endian_sector() {
    let mut mock = MockIo::new();
    mock.queue_data(&[0x0403_0201, 0x0807_0605]);
    let mut host = initialized(mock, 4, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(host.read_sector(1, &mut output), Ok(()));
    assert_eq!(&output[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(output[8..].iter().all(|&byte| byte == 0));
    assert_eq!(host.io().data_reads, SECTOR_SIZE / 4);
}

#[test]
fn rejects_response_errors_without_touching_data_or_output() {
    let response = R1_OK | (1 << 19);
    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDRSP0), response);
    let mut host = initialized(mock, 1, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::ResponseFailed(response))
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(host.io().data_reads, 0);
}

#[test]
fn clears_stale_error_status_before_launch() {
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    host.io_mut()
        .defaults
        .insert(reg(SDHSTS), SDHSTS_CRC7_ERROR);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(host.read_sector(0, &mut output), Ok(()));
    assert_eq!(host.io().writes[0], (reg(SDHSTS), SDHSTS_CRC7_ERROR));
    assert!(!host.io().writes.contains(&(reg(SDCMD), SDCMD_FAIL_FLAG)));
}

#[test]
fn reports_status_and_command_errors_without_partial_output() {
    let mut output = [0xa5; SECTOR_SIZE];
    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    mock.script(SDHSTS, &[0, SDHSTS_CRC16_ERROR]);
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(SDHSTS_CRC16_ERROR))
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(host.io().data_reads, 0);

    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    mock.script(SDHSTS, &[0, 0]);
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::CommandFailed(SDCMD_FAIL_FLAG))
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    mock.script(SDHSTS, &[0, SDHSTS_CMD_TIME_OUT]);
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    mock.script(SDHSTS, &[0, SDHSTS_FIFO_ERROR]);
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(SDHSTS_FIFO_ERROR))
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn bounds_command_and_data_polling() {
    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDCMD), SDCMD_NEW_FLAG);
    mock.script(SDCMD, &[0]);
    let mut host = initialized(mock, 1, true, 4);
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
    assert_eq!(host.io().read_calls, 4);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDHSTS), 0);
    mock.fifo_empty = true;
    mock.complete_transfer = false;
    let mut host = initialized(mock, 1, true, 16);
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
    assert_eq!(host.io().data_reads, 0);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDHSTS), SDHSTS_DATA_FLAG);
    mock.complete_transfer = false;
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
    assert_eq!(host.io().data_reads, SECTOR_SIZE / 4);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut mock = MockIo::new();
    mock.final_status_error = true;
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(SDHSTS_CRC16_ERROR))
    );
    assert_eq!(host.io().data_reads, SECTOR_SIZE / 4);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn validates_sector_bounds_lengths_and_addresses_before_io() {
    let mut host = SdHost::new(MockIo::new(), 2, true, 100);
    let mut output = [0xa5; SECTOR_SIZE];
    let mut short = [0xa5; SECTOR_SIZE - 1];
    let mut long = [0xa5; SECTOR_SIZE + 1];

    assert_eq!(
        host.read_sector(0, &mut short),
        Err(SdHostError::InvalidBufferLength)
    );
    assert_eq!(
        host.read_sector(0, &mut long),
        Err(SdHostError::InvalidBufferLength)
    );
    assert_eq!(
        host.read_sector(2, &mut output),
        Err(SdHostError::OutOfBounds)
    );
    assert_eq!(
        host.read_sector(u64::MAX, &mut output),
        Err(SdHostError::OutOfBounds)
    );
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::NotInitialized)
    );
    assert_eq!(host.io().read_calls, 0);
    assert!(host.io().writes.is_empty());

    let overflow_lba = u64::MAX / SECTOR_SIZE as u64 + 1;
    let mut host = SdHost::new(MockIo::new(), u64::MAX, true, 100);
    assert_eq!(
        host.read_sector(overflow_lba, &mut output),
        Err(SdHostError::OffsetOverflow)
    );

    let byte_address_lba = u32::MAX as u64 / SECTOR_SIZE as u64 + 1;
    let mut host = SdHost::new(MockIo::new(), u64::MAX, false, 100);
    assert_eq!(
        host.read_sector(byte_address_lba, &mut output),
        Err(SdHostError::AddressTooLarge)
    );

    let block_address_lba = u32::MAX as u64 + 1;
    let mut host = SdHost::new(MockIo::new(), u64::MAX, true, 100);
    assert_eq!(
        host.read_sector(block_address_lba, &mut output),
        Err(SdHostError::AddressTooLarge)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
    assert_eq!(short, [0xa5; SECTOR_SIZE - 1]);
    assert_eq!(long, [0xa5; SECTOR_SIZE + 1]);
}

#[test]
fn sector_writes_are_unsupported_and_do_not_touch_registers() {
    let mut host = initialized(MockIo::new(), 1, true, 100);
    let input = [0x5a; SECTOR_SIZE];
    assert_eq!(
        host.write_sector(0, &input),
        Err(SdHostError::WriteUnsupported)
    );
    assert_eq!(host.write_sector(1, &input), Err(SdHostError::OutOfBounds));
    assert_eq!(
        host.write_sector(0, &input[..SECTOR_SIZE - 1]),
        Err(SdHostError::InvalidBufferLength)
    );
    assert!(host.io().writes.is_empty());
    assert_eq!(host.io().read_calls, 0);
}

#[test]
fn register_failures_leave_output_unchanged() {
    let mut mock = MockIo::new();
    mock.reads
        .entry(reg(SDDATA))
        .or_default()
        .push_back(Err(RegisterError::Failed));
    let mut host = initialized(mock, 1, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::RegisterFailed)
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn block_device_adapter_reads_and_rejects_writes() {
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(BlockDevice::read_sector(&mut host, 0, &mut output), Ok(()));
    assert!(output.iter().all(|&byte| byte == 0));

    let input = [0x5a; SECTOR_SIZE];
    assert_eq!(
        BlockDevice::write_sector(&mut host, 0, &input),
        Err(BlockError::WriteUnsupported)
    );
}

#[test]
fn rejects_a_busy_controller_before_launching_cmd17() {
    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDEDM), SDEDM_FSM_READDATA);
    let mut host = initialized(mock, 1, true, 100);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::ControllerBusy(SDEDM_FSM_READDATA))
    );
    assert!(host.io().writes.is_empty());
    assert_eq!(host.io().data_reads, 0);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn empty_fifo_does_not_read_data_even_when_status_flag_is_set() {
    let mut mock = MockIo::new();
    mock.fifo_empty = true;
    mock.complete_transfer = false;
    let mut host = initialized(mock, 1, true, 32);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
    assert_eq!(host.io().data_reads, 0);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn partial_data_failure_leaves_the_output_unchanged() {
    let mut mock = MockIo::new();
    mock.queue_data(&[0x0403_0201, 0x0807_0605]);
    mock.reads
        .entry(reg(SDDATA))
        .or_default()
        .push_back(Err(RegisterError::Failed));
    let mut host = initialized(mock, 1, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::RegisterFailed)
    );
    assert_eq!(host.io().data_reads, 3);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn register_write_failures_stop_the_sequence() {
    let mut mock = MockIo::new();
    mock.fail_write_at = Some(1);
    let mut host = SdHost::new(mock, 1, true, 100);
    assert_eq!(host.initialize(), Err(SdHostError::RegisterFailed));
    assert!(!host.is_initialized());
    assert!(!host
        .io()
        .writes
        .iter()
        .any(|&(address, value)| address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0));

    let mut host = initialized(MockIo::new(), 1, true, 100);
    host.io_mut().fail_write_at = Some(1);
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::RegisterFailed)
    );
    assert_eq!(
        host.io().writes,
        [(
            reg(SDHCFG),
            (1 << 1) | (1 << 3) | SDHCFG_DATA_IRPT_EN | SDHCFG_BUSY_IRPT_EN,
        )]
    );
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn byte_addressing_uses_the_sector_byte_offset() {
    let mut host = initialized(MockIo::new(), 4, false, 1024);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(host.read_sector(2, &mut output), Ok(()));
    assert_eq!(host.io().writes[3], (reg(SDARG), 2 * SECTOR_SIZE as u32));
}

#[test]
fn command_failure_clears_only_error_status_bits() {
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    host.io_mut().script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    host.io_mut()
        .script(SDHSTS, &[0, SDHSTS_CRC16_ERROR | SDHSTS_DATA_FLAG]);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(
            SDHSTS_CRC16_ERROR | SDHSTS_DATA_FLAG
        ))
    );
    assert!(host.io().writes.contains(&(reg(SDHSTS), SDHSTS_ERROR_MASK)));
    assert!(!host.io().writes.contains(&(reg(SDHSTS), SDHSTS_DATA_FLAG)));
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn unexpected_low_fifo_fsm_checks_status_before_data() {
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    host.io_mut()
        .script(SDEDM, &[SDEDM_FSM_DATAMODE, SDEDM_FSM_DATAMODE]);
    host.io_mut().script(SDHSTS, &[0, 0, SDHSTS_CRC16_ERROR]);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(SDHSTS_CRC16_ERROR))
    );
    assert_eq!(host.io().data_reads, 0);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn read_wait_low_fifo_defers_status_check_until_pio_completion() {
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    host.io_mut().script(
        SDEDM,
        &[
            SDEDM_FSM_DATAMODE,
            SDEDM_FSM_READWAIT,
            FIFO_AVAILABLE | SDEDM_FSM_READWAIT,
        ],
    );
    host.io_mut().script(SDHSTS, &[0, 0, SDHSTS_CRC16_ERROR]);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(SDHSTS_CRC16_ERROR))
    );
    assert_eq!(host.io().data_reads, SECTOR_SIZE / 4);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);
}

#[test]
fn read_wait_completion_forces_data_mode() {
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    host.io_mut().final_fsm = SDEDM_FSM_READWAIT;
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(host.read_sector(0, &mut output), Ok(()));
    assert!(host
        .io()
        .writes
        .contains(&(reg(SDEDM), SDEDM_FSM_READWAIT | SDEDM_FORCE_DATA_MODE)));
    assert_eq!(host.io().data_reads, SECTOR_SIZE / 4);
}

#[test]
fn error_mask_does_not_treat_normal_data_flags_as_errors() {
    assert_eq!(
        SDHSTS_ERROR_MASK & (SDHSTS_DATA_FLAG | SDHSTS_BLOCK_IRPT),
        0
    );
}
