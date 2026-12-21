use std::collections::{BTreeMap, VecDeque};

use mantos_arm_smoke::block::{BlockDevice, BlockError};
use mantos_arm_smoke::card::{
    CardDiscovery, CardError, CardTransport, Csd, CsdV1, CsdV2, DiscoveredCard, Response,
    SettleState, TransportError, CMD0, CMD2, CMD3, CMD41, CMD55, CMD7, CMD8, CMD9, OCR_CCS,
    OCR_POWER_UP_COMPLETE, OCR_VOLTAGE_33, R1_APP_CMD,
};
use mantos_arm_smoke::sdhost::{
    register_address, CommandClass, RegisterError, RegisterIo, SdHost, SdHostCardTransport,
    SdHostError, CMD17, CMD17_LAUNCH, SDARG, SDCDIV, SDCMD, SDCMD_CMD_MASK, SDCMD_FAIL_FLAG,
    SDCMD_LONG_RESPONSE, SDCMD_NEW_FLAG, SDCMD_NO_RESPONSE, SDDATA, SDEDM, SDEDM_FORCE_DATA_MODE,
    SDEDM_FSM_DATAMODE, SDEDM_FSM_READDATA, SDEDM_FSM_READWAIT, SDHBCT, SDHBLC, SDHCFG,
    SDHCFG_BUSY_IRPT_EN, SDHCFG_DATA_IRPT_EN, SDHSTS, SDHSTS_BLOCK_IRPT, SDHSTS_CMD_TIME_OUT,
    SDHSTS_CRC16_ERROR, SDHSTS_CRC7_ERROR, SDHSTS_DATA_FLAG, SDHSTS_ERROR_MASK, SDHSTS_FIFO_ERROR,
    SDRSP0, SDRSP1, SDRSP2, SDRSP3, SDTOUT, SDVDD, SECTOR_SIZE,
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

fn discovered_with_csd(csd: Csd) -> DiscoveredCard {
    let ocr =
        OCR_POWER_UP_COMPLETE | OCR_VOLTAGE_33 | if csd.block_addressing() { OCR_CCS } else { 0 };
    DiscoveredCard {
        cid: [0x11, 0x22, 0x33, 0x44],
        rca: 0x1234,
        ocr,
        csd,
    }
}

fn standard_card(c_size: u16) -> DiscoveredCard {
    let capacity_bytes = (u64::from(c_size) + 1) * 4 * SECTOR_SIZE as u64;
    discovered_with_csd(Csd::V1(CsdV1 {
        read_block_length: 9,
        c_size,
        c_size_mult: 0,
        capacity_bytes,
        sector_count: capacity_bytes / SECTOR_SIZE as u64,
    }))
}

fn high_capacity_card(c_size: u32) -> DiscoveredCard {
    let sector_count = (u64::from(c_size) + 1) << 10;
    discovered_with_csd(Csd::V2(CsdV2 {
        c_size,
        capacity_bytes: sector_count * SECTOR_SIZE as u64,
        sector_count,
    }))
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
fn configures_geometry_from_discovered_card_without_sector_io() {
    let card = standard_card(7);
    let mut host = SdHost::new(MockIo::new(), 1, true, 1024);

    assert_eq!(host.configure_from_card(&card), Ok(()));
    assert_eq!(host.sector_count(), 32);
    assert!(!host.block_addressing());
    assert_eq!(host.io().read_calls, 0);
    assert!(host.io().writes.is_empty());

    host.initialize().unwrap();
    host.io_mut().writes.clear();
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(host.read_sector(2, &mut output), Ok(()));
    assert!(host.io().writes.contains(&(reg(SDARG), 2 * 512)));
}

#[test]
fn byte_addressed_standard_capacity_reads_use_discovered_geometry() {
    let card = standard_card(7);
    let mut host = initialized(MockIo::new(), 1, true, 1024);
    assert_eq!(host.configure_from_card(&card), Ok(()));
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(BlockDevice::read_sector(&mut host, 2, &mut output), Ok(()));
    assert!(host.io().writes.contains(&(reg(SDARG), 1024)));
    assert_eq!(
        host.read_sector(card.sector_count(), &mut output),
        Err(SdHostError::OutOfBounds)
    );
}

#[test]
fn block_addressed_high_capacity_reads_use_discovered_geometry() {
    let card = high_capacity_card(3);
    let mut host = initialized(MockIo::new(), 1, false, 1024);
    assert_eq!(host.configure_from_card(&card), Ok(()));
    assert_eq!(host.sector_count(), 4096);
    let mut output = [0xa5; SECTOR_SIZE];

    assert_eq!(BlockDevice::read_sector(&mut host, 17, &mut output), Ok(()));
    assert!(host.io().writes.contains(&(reg(SDARG), 17)));
    assert_eq!(BlockDevice::sector_count(&host), 4096);
    assert_eq!(
        BlockDevice::read_sector(&mut host, 4096, &mut output),
        Err(BlockError::OutOfBounds)
    );
}

#[test]
fn geometry_update_changes_bounds_and_preserves_state_on_invalid_input() {
    let mut host = initialized(MockIo::new(), 4, true, 1024);
    let larger = high_capacity_card(0);
    assert_eq!(host.configure_from_card(&larger), Ok(()));
    let mut output = [0xa5; SECTOR_SIZE];
    assert_eq!(host.read_sector(1023, &mut output), Ok(()));
    assert_eq!(
        host.read_sector(1024, &mut output),
        Err(SdHostError::OutOfBounds)
    );

    let smaller = standard_card(0);
    assert_eq!(host.configure_from_card(&smaller), Ok(()));
    assert_eq!(host.sector_count(), 4);
    assert_eq!(
        host.read_sector(4, &mut output),
        Err(SdHostError::OutOfBounds)
    );

    let mut invalid = standard_card(1);
    if let Csd::V1(ref mut csd) = invalid.csd {
        csd.capacity_bytes += SECTOR_SIZE as u64;
    }
    assert_eq!(
        host.configure_from_card(&invalid),
        Err(SdHostError::InvalidGeometry)
    );
    assert_eq!(host.sector_count(), 4);
    assert!(!host.block_addressing());
}

#[test]
fn invalid_geometry_is_rejected_without_changing_existing_settings() {
    let mut host = SdHost::new(MockIo::new(), 4, true, 100);
    for (sectors, block_addressing) in [
        (0, true),
        (u64::MAX, false),
        (u32::MAX as u64 + 2, true),
        (u32::MAX as u64 / SECTOR_SIZE as u64 + 2, false),
    ] {
        assert_eq!(
            host.configure_geometry(sectors, block_addressing),
            Err(SdHostError::InvalidGeometry)
        );
        assert_eq!(host.sector_count(), 4);
        assert!(host.block_addressing());
    }
    assert_eq!(host.io().read_calls, 0);
    assert!(host.io().writes.is_empty());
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

#[derive(Clone, Debug)]
enum RegisterStep {
    Command {
        command: u8,
        argument: u32,
        response: Response,
        pending: usize,
    },
    Settle(SettleState, bool),
}

struct ActiveMockCommand {
    completion: u32,
    pending: usize,
}

struct CommandMockIo {
    defaults: BTreeMap<u32, u32>,
    reads: BTreeMap<u32, VecDeque<Result<u32, RegisterError>>>,
    writes: Vec<(u32, u32)>,
    steps: VecDeque<RegisterStep>,
    active: Option<ActiveMockCommand>,
}

impl CommandMockIo {
    fn new(steps: impl IntoIterator<Item = RegisterStep>) -> Self {
        let mut mock = Self {
            defaults: BTreeMap::new(),
            reads: BTreeMap::new(),
            writes: Vec::new(),
            steps: steps.into_iter().collect(),
            active: None,
        };
        mock.defaults.insert(reg(SDCMD), 0);
        mock.defaults.insert(reg(SDHSTS), 0);
        mock.defaults.insert(reg(SDEDM), 0);
        mock
    }

    fn command(command: u8, argument: u32, response: Response) -> RegisterStep {
        RegisterStep::Command {
            command,
            argument,
            response,
            pending: 0,
        }
    }

    fn pending_command(
        command: u8,
        argument: u32,
        response: Response,
        pending: usize,
    ) -> RegisterStep {
        RegisterStep::Command {
            command,
            argument,
            response,
            pending,
        }
    }

    fn settle(state: SettleState, ready: bool) -> RegisterStep {
        RegisterStep::Settle(state, ready)
    }

    fn set_response(&mut self, response: Response) {
        match response {
            Response::NoResponse => {}
            Response::R1(value)
            | Response::R3(value)
            | Response::R6(value)
            | Response::R7(value) => {
                self.defaults.insert(reg(SDRSP0), value);
            }
            Response::R2(raw) => {
                for index in 0..4 {
                    self.defaults
                        .insert(reg(SDRSP0 + index as u32 * 4), raw[3 - index]);
                }
            }
        }
    }

    fn assert_done(&self) {
        assert!(
            self.steps.is_empty(),
            "unused register steps: {:?}",
            self.steps
        );
        assert!(self.active.is_none(), "command left pending in mock");
    }
}

impl RegisterIo for CommandMockIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        if let Some(queue) = self.reads.get_mut(&address) {
            if let Some(value) = queue.pop_front() {
                return value;
            }
        }
        if address == reg(SDCMD) {
            if let Some(active) = &mut self.active {
                if active.pending != 0 {
                    active.pending -= 1;
                    return Ok(self.defaults.get(&address).copied().unwrap_or(0));
                }
                let completion = active.completion;
                self.active = None;
                self.defaults.insert(address, completion);
                return Ok(completion);
            }
        }
        Ok(self.defaults.get(&address).copied().unwrap_or(0))
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        self.writes.push((address, value));
        if address == reg(SDHSTS) {
            let status = self.defaults.get(&address).copied().unwrap_or(0);
            self.defaults.insert(address, status & !value);
        }
        if address == reg(SDARG) {
            self.defaults.insert(address, value);
        }
        if address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0 {
            match self.steps.pop_front() {
                Some(RegisterStep::Command {
                    command,
                    argument,
                    response,
                    pending,
                }) => {
                    assert_eq!(value & SDCMD_CMD_MASK, command as u32);
                    assert_eq!(self.defaults.get(&reg(SDARG)), Some(&argument));
                    self.set_response(response);
                    self.active = Some(ActiveMockCommand {
                        completion: 0,
                        pending,
                    });
                    self.defaults.insert(address, value);
                }
                other => panic!("unexpected command launch {value:#x}: {other:?}"),
            }
        }
        Ok(())
    }
}

fn settle_mock(io: &mut CommandMockIo, state: SettleState) -> Result<bool, TransportError> {
    match io.steps.pop_front() {
        Some(RegisterStep::Settle(expected, ready)) => {
            assert_eq!(state, expected);
            Ok(ready)
        }
        other => panic!("unexpected settling {state:?}: {other:?}"),
    }
}

fn put_field(raw: &mut [u32; 4], start: u8, size: u8, value: u32) {
    for index in 0..size {
        let position = start as u16 + index as u16;
        let word = 3 - (position / 32) as usize;
        let shift = position % 32;
        let mask = 1u32 << shift;
        if (value >> index) & 1 != 0 {
            raw[word] |= mask;
        } else {
            raw[word] &= !mask;
        }
    }
}

fn csd_v2(c_size: u32) -> [u32; 4] {
    let mut raw = [0; 4];
    put_field(&mut raw, 126, 2, 1);
    put_field(&mut raw, 48, 22, c_size);
    raw
}

fn discovery_steps() -> Vec<RegisterStep> {
    vec![
        CommandMockIo::settle(SettleState::PowerUp, true),
        CommandMockIo::pending_command(CMD0, 0, Response::NoResponse, 1),
        CommandMockIo::settle(SettleState::AfterReset, true),
        CommandMockIo::command(CMD8, 0x1aa, Response::R7(0x1aa)),
        CommandMockIo::command(CMD55, 0, Response::R1(R1_APP_CMD)),
        CommandMockIo::command(
            CMD41,
            OCR_CCS | OCR_VOLTAGE_33,
            Response::R3(OCR_POWER_UP_COMPLETE | OCR_VOLTAGE_33 | OCR_CCS),
        ),
        CommandMockIo::command(CMD2, 0, Response::R2([0x11, 0x22, 0x33, 0x44])),
        CommandMockIo::command(CMD3, 0, Response::R6(0x1234_0000)),
        CommandMockIo::command(CMD9, 0x1234_0000, Response::R2(csd_v2(0x3f_ffff))),
        CommandMockIo::command(CMD7, 0x1234_0000, Response::R1((4 << 9) | (1 << 8))),
    ]
}

#[test]
fn adapter_drives_discovery_with_mocked_register_commands() {
    let mock = CommandMockIo::new(discovery_steps());
    let transport = SdHostCardTransport::with_settle_callback(mock, 32, settle_mock);
    let mut discovery = CardDiscovery::new(transport, 64);

    let card = discovery.discover().unwrap();
    assert_eq!(card.cid, [0x11, 0x22, 0x33, 0x44]);
    assert_eq!(card.rca, 0x1234);
    assert_eq!(card.sector_count(), 0x1_0000_0000);
    discovery.transport().io().assert_done();
    assert_eq!(
        discovery
            .transport()
            .io()
            .writes
            .iter()
            .filter(|(address, value)| *address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0)
            .count(),
        8
    );
    assert!(!discovery
        .transport()
        .io()
        .writes
        .iter()
        .any(|(address, _)| *address == reg(SDDATA)));
}

#[test]
fn discovered_card_configures_host_without_sector_io() {
    let transport = SdHostCardTransport::with_settle_callback(
        CommandMockIo::new(discovery_steps()),
        32,
        settle_mock,
    );
    let mut discovery = CardDiscovery::new(transport, 64);
    let card = discovery.discover().unwrap();
    discovery.transport().io().assert_done();
    let mock = discovery.into_transport().into_io();
    let writes_before_configuration = mock.writes.len();
    let mut host = SdHost::new(mock, 1, false, 100);

    assert_eq!(host.configure_from_card(&card), Ok(()));
    assert_eq!(host.sector_count(), 0x1_0000_0000);
    assert!(host.block_addressing());
    assert_eq!(host.io().writes.len(), writes_before_configuration);
    assert!(!host
        .io()
        .writes
        .iter()
        .any(|(address, _)| *address == reg(SDDATA)));
}

#[test]
fn command_classes_and_launch_flags_match_native_sd() {
    assert_eq!(
        CommandClass::for_command(CMD0),
        Some(CommandClass::NoResponse)
    );
    assert_eq!(CommandClass::for_command(CMD2), Some(CommandClass::R2));
    assert_eq!(CommandClass::for_command(CMD3), Some(CommandClass::R6));
    assert_eq!(CommandClass::for_command(CMD41), Some(CommandClass::R3));
    assert_eq!(CommandClass::for_command(CMD9), Some(CommandClass::R2));
    assert_eq!(CommandClass::for_command(CMD8), Some(CommandClass::R7));
    assert_eq!(CommandClass::for_command(CMD17 as u8), None);

    let mut transport = SdHostCardTransport::new(MockIo::new(), 32);
    assert_eq!(
        transport.poll_command(CMD0, 0, CommandClass::NoResponse),
        Ok(Some(Response::NoResponse))
    );
    assert!(transport
        .io()
        .writes
        .contains(&(reg(SDCMD), SDCMD_NEW_FLAG | SDCMD_NO_RESPONSE | CMD0 as u32)));
    assert_eq!(
        transport.poll_command(CMD17 as u8, 0, CommandClass::R1),
        Err(SdHostError::UnsupportedCommand)
    );
    assert_eq!(
        transport.poll_command(CMD2, 0, CommandClass::R1),
        Err(SdHostError::UnsupportedCommand)
    );
}

#[test]
fn long_response_reverses_register_words_into_linux_order() {
    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDRSP0), 0x4444_4444);
    mock.defaults.insert(reg(SDRSP1), 0x3333_3333);
    mock.defaults.insert(reg(SDRSP2), 0x2222_2222);
    mock.defaults.insert(reg(SDRSP3), 0x1111_1111);
    let mut transport = SdHostCardTransport::new(mock, 32);

    assert_eq!(
        transport.poll_command(CMD2, 0, CommandClass::R2),
        Ok(Some(Response::R2([
            0x1111_1111,
            0x2222_2222,
            0x3333_3333,
            0x4444_4444
        ])))
    );
    assert!(transport.io().writes.contains(&(
        reg(SDCMD),
        SDCMD_NEW_FLAG | SDCMD_LONG_RESPONSE | CMD2 as u32
    )));
}

#[test]
fn short_response_classes_preserve_payloads() {
    let cases = [
        (CMD55, CommandClass::R1, Response::R1(0x1234_5678)),
        (CMD41, CommandClass::R3, Response::R3(0x8123_4567)),
        (CMD3, CommandClass::R6, Response::R6(0x1234_0000)),
        (CMD8, CommandClass::R7, Response::R7(0x0000_01aa)),
    ];
    for (command, class, expected) in cases {
        let mut mock = MockIo::new();
        mock.defaults.insert(
            reg(SDRSP0),
            match expected {
                Response::R1(value)
                | Response::R3(value)
                | Response::R6(value)
                | Response::R7(value) => value,
                _ => unreachable!(),
            },
        );
        let mut transport = SdHostCardTransport::new(mock, 32);
        assert_eq!(
            transport.poll_command(command, 0, class),
            Ok(Some(expected))
        );
    }
}

#[test]
fn command_status_crc_and_r1_errors_are_reported() {
    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    mock.script(SDHSTS, &[0, SDHSTS_CRC7_ERROR]);
    let mut transport = SdHostCardTransport::new(mock, 32);
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Err(SdHostError::StatusFailed(SDHSTS_CRC7_ERROR))
    );

    let mut mock = MockIo::new();
    mock.script(SDCMD, &[0, SDCMD_FAIL_FLAG]);
    mock.script(SDHSTS, &[0, SDHSTS_CMD_TIME_OUT]);
    let mut transport = SdHostCardTransport::new(mock, 32);
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Err(SdHostError::Timeout)
    );

    let mut mock = MockIo::new();
    mock.script(SDHSTS, &[0, SDHSTS_CRC16_ERROR]);
    let mut transport = SdHostCardTransport::new(mock, 32);
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Err(SdHostError::StatusFailed(SDHSTS_CRC16_ERROR))
    );

    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDRSP0), 1 << 19);
    let mut transport = SdHostCardTransport::new(mock, 32);
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Ok(Some(Response::R1(1 << 19)))
    );
}

#[test]
fn bounded_polling_resumes_without_launching_twice() {
    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDCMD), 0);
    mock.script(SDCMD, &[SDCMD_NEW_FLAG, 0]);
    let mut transport = SdHostCardTransport::new(mock, 8);
    assert_eq!(transport.poll_command(CMD7, 0, CommandClass::R1), Ok(None));
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Ok(Some(Response::R1(R1_OK)))
    );
    assert_eq!(transport.io().read_calls, 7);
    assert_eq!(
        transport
            .io()
            .writes
            .iter()
            .filter(|(address, value)| *address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0)
            .count(),
        1
    );

    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDCMD), 0);
    mock.script(SDCMD, &[SDCMD_NEW_FLAG]);
    let mut transport = SdHostCardTransport::new(mock, 4);
    assert_eq!(transport.poll_command(CMD7, 0, CommandClass::R1), Ok(None));
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Err(SdHostError::Timeout)
    );
    assert_eq!(
        transport.poll_command(CMD7, 0, CommandClass::R1),
        Err(SdHostError::Timeout)
    );
    assert_eq!(transport.io().read_calls, 4);
    assert_eq!(
        transport
            .io()
            .writes
            .iter()
            .filter(|(address, value)| *address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0)
            .count(),
        1
    );
}

#[test]
fn settling_is_explicit_and_callback_driven() {
    fn settle(_io: &mut MockIo, state: SettleState) -> Result<bool, TransportError> {
        Ok(state == SettleState::PowerUp)
    }

    let mut transport = SdHostCardTransport::with_settle_callback(MockIo::new(), 32, settle);
    assert_eq!(transport.try_settle(SettleState::PowerUp), Ok(true));
    assert_eq!(transport.try_settle(SettleState::AfterReset), Ok(false));
    let mut without_callback = SdHostCardTransport::new(MockIo::new(), 32);
    assert_eq!(
        without_callback.try_settle(SettleState::PowerUp),
        Err(TransportError::Failed)
    );
}

#[test]
fn discovery_rejects_adapter_transport_failures() {
    fn settle(_io: &mut MockIo, _state: SettleState) -> Result<bool, TransportError> {
        Ok(true)
    }

    let mut mock = MockIo::new();
    mock.defaults.insert(reg(SDEDM), SDEDM_FSM_READDATA);
    let transport = SdHostCardTransport::with_settle_callback(mock, 32, settle);
    let mut discovery = CardDiscovery::new(transport, 64);
    assert_eq!(discovery.discover(), Err(CardError::TransportFailed));
}

#[test]
fn discovery_timeout_uses_the_shared_operation_budget() {
    fn settle(_io: &mut MockIo, _state: SettleState) -> Result<bool, TransportError> {
        Ok(true)
    }

    let transport = SdHostCardTransport::with_settle_callback(MockIo::new(), 0, settle);
    let mut discovery = CardDiscovery::new(transport, 2);
    assert_eq!(discovery.discover(), Err(CardError::Timeout));
    assert_eq!(discovery.transport().io().read_calls, 0);
}
