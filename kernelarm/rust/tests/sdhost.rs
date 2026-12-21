use std::collections::{BTreeMap, VecDeque};

use mantos_arm_smoke::block::{BlockDevice, BlockError};
use mantos_arm_smoke::sdhost::{
    register_address, RegisterError, RegisterIo, SdHost, SdHostError, CMD17_LAUNCH,
    SDARG, SDCDIV, SDCMD, SDCMD_FAIL_FLAG, SDCMD_NEW_FLAG, SDDATA, SDEDM, SDHBLC,
    SDHCFG, SDHSTS, SDHSTS_BLOCK_IRPT, SDHSTS_CMD_TIME_OUT, SDHSTS_CRC16_ERROR,
    SDHSTS_CRC7_ERROR, SDHSTS_DATA_FLAG, SDHSTS_ERROR_MASK, SDHSTS_FIFO_ERROR, SDHBCT,
    SDRSP0, SDTOUT, SDVDD, SECTOR_SIZE,
};

const R1_OK: u32 = (4 << 9) | (1 << 8);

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
}

impl MockIo {
    fn new() -> Self {
        let mut mock = Self::default();
        mock.defaults.insert(reg(SDCMD), 0);
        mock.defaults.insert(reg(SDHSTS), SDHSTS_DATA_FLAG | SDHSTS_BLOCK_IRPT);
        mock.defaults.insert(reg(SDRSP0), R1_OK);
        mock.defaults.insert(reg(SDEDM), 0);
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
}

impl RegisterIo for MockIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        self.read_calls += 1;
        if address == reg(SDDATA) {
            self.data_reads += 1;
        }
        if let Some(queue) = self.reads.get_mut(&address) {
            if let Some(value) = queue.pop_front() {
                return value;
            }
        }
        Ok(self.defaults.get(&address).copied().unwrap_or(0))
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        self.writes.push((address, value));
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
            (reg(SDARG), 2),
            (reg(SDHBCT), SECTOR_SIZE as u32),
            (reg(SDHBLC), 1),
            (reg(SDCMD), CMD17_LAUNCH),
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
fn reports_status_and_command_errors_without_partial_output() {
    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDHSTS), SDHSTS_CRC7_ERROR);
    let mut host = initialized(mock, 1, true, 1024);
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(
        host.read_sector(0, &mut output),
        Err(SdHostError::StatusFailed(SDHSTS_CRC7_ERROR))
    );
    assert!(host.io().writes.is_empty());
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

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
    let mut host = initialized(mock, 1, true, 16);
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
    assert_eq!(host.io().data_reads, 0);
    assert_eq!(output, [0xa5; SECTOR_SIZE]);

    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDHSTS), SDHSTS_DATA_FLAG);
    let mut host = initialized(mock, 1, true, 1024);
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::Timeout));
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
    assert_eq!(host.read_sector(2, &mut output), Err(SdHostError::OutOfBounds));
    assert_eq!(
        host.read_sector(u64::MAX, &mut output),
        Err(SdHostError::OutOfBounds)
    );
    assert_eq!(host.read_sector(0, &mut output), Err(SdHostError::NotInitialized));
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
fn error_mask_does_not_treat_normal_data_flags_as_errors() {
    assert_eq!(SDHSTS_ERROR_MASK & (SDHSTS_DATA_FLAG | SDHSTS_BLOCK_IRPT), 0);
}
