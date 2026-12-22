use std::collections::{BTreeMap, VecDeque};
use std::vec::Vec;

use mantos_arm_smoke::block::{Sector, SECTOR_SIZE};
use mantos_arm_smoke::card::{
    CardDiscovery, CardError, DiscoveredCard, DiscoveryOptions, Response, SettleState,
    TransportError, CMD0, CMD2, CMD3, CMD41, CMD55, CMD7, CMD9, OCR_POWER_UP_COMPLETE,
    OCR_VOLTAGE_33, R1_APP_CMD,
};
use mantos_arm_smoke::fat32::{DirectoryEntryInfo, Fat32};
use mantos_arm_smoke::sdhost::{
    register_address, RegisterError, RegisterIo, SdHost, SdHostCardTransport, CMD17, SDARG, SDCMD,
    SDCMD_BUSYWAIT, SDCMD_CMD_MASK, SDCMD_FAIL_FLAG, SDCMD_NEW_FLAG, SDCMD_WRITE_CMD, SDDATA,
    SDEDM, SDEDM_FSM_DATAMODE, SDEDM_FSM_READDATA, SDHSTS, SDHSTS_BUSY_IRPT, SDHSTS_CMD_TIME_OUT,
    SDRSP0,
};
use mantos_core::files::FileError;

const DEVICE_SECTORS: u64 = 560;
const FIRST_PARTITION_START: u64 = 8;
const SECOND_PARTITION_START: u64 = 300;
const PARTITION_SECTORS: u64 = 256;
const FIRST_DATA_LBA: u64 = FIRST_PARTITION_START + 9;
const SECOND_DATA_LBA: u64 = SECOND_PARTITION_START + 9;
const SECOND_FILE_LBA: u64 = SECOND_DATA_LBA + 1;
const RCA_RESPONSE: u32 = 0x1234_0000;
const RCA_ARGUMENT: u32 = 0x1234_0000;
const R1_OK: u32 = (4 << 9) | (1 << 8);
const READY_33: u32 = OCR_POWER_UP_COMPLETE | OCR_VOLTAGE_33;
const FIFO_AVAILABLE: u32 = 8 << 4;

fn reg(offset: u32) -> u32 {
    register_address(offset)
}

#[derive(Clone, Debug)]
enum Step {
    Settle(SettleState),
    Command {
        command: u8,
        argument: u32,
        response: Response,
    },
}

#[derive(Clone, Copy)]
struct ActiveRead {
    lba: u64,
    word: usize,
}

struct FakeIo {
    registers: BTreeMap<u32, u32>,
    steps: VecDeque<Step>,
    sectors: Vec<Sector>,
    block_addressing: bool,
    active_read: Option<ActiveRead>,
    fail_read_lba: Option<u64>,
    cmd17_arguments: Vec<u32>,
    cmd17_lbas: Vec<u64>,
    data_reads: usize,
}

impl FakeIo {
    fn new(sectors: Vec<Sector>, steps: Vec<Step>) -> Self {
        Self {
            registers: BTreeMap::new(),
            steps: steps.into_iter().collect(),
            sectors,
            block_addressing: false,
            active_read: None,
            fail_read_lba: None,
            cmd17_arguments: Vec::new(),
            cmd17_lbas: Vec::new(),
            data_reads: 0,
        }
    }

    fn command(command: u8, argument: u32, response: Response) -> Step {
        Step::Command {
            command,
            argument,
            response,
        }
    }

    fn set_response(&mut self, response: Response) {
        match response {
            Response::NoResponse => {}
            Response::R1(value)
            | Response::R3(value)
            | Response::R6(value)
            | Response::R7(value) => {
                self.registers.insert(reg(SDRSP0), value);
            }
            Response::R2(raw) => {
                for index in 0..4 {
                    self.registers
                        .insert(reg(SDRSP0 + index as u32 * 4), raw[3 - index]);
                }
            }
        }
    }

    fn launch_discovery(&mut self, command: u8, launch: u32) {
        let step = self
            .steps
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected discovery command {command}"));
        match step {
            Step::Command {
                command: expected_command,
                argument: expected_argument,
                response,
            } => {
                assert_eq!(command, expected_command);
                assert_eq!(
                    self.registers.get(&reg(SDARG)),
                    Some(&expected_argument),
                    "wrong argument for CMD{command}"
                );
                self.set_response(response);
                if command == CMD7 {
                    assert_ne!(launch & SDCMD_BUSYWAIT, 0);
                    self.registers.insert(reg(SDHSTS), SDHSTS_BUSY_IRPT);
                }
                self.registers.insert(reg(SDCMD), 0);
            }
            other => panic!("unexpected settling step during command: {other:?}"),
        }
    }

    fn launch_read(&mut self) {
        let argument = self.registers.get(&reg(SDARG)).copied().unwrap_or(0);
        let lba = if self.block_addressing {
            argument as u64
        } else {
            assert_eq!(
                argument as u64 % SECTOR_SIZE as u64,
                0,
                "standard-capacity CMD17 argument is not a sector offset"
            );
            argument as u64 / SECTOR_SIZE as u64
        };
        self.cmd17_arguments.push(argument);
        self.cmd17_lbas.push(lba);

        if self.fail_read_lba == Some(lba) {
            self.active_read = None;
            self.registers.insert(reg(SDCMD), SDCMD_FAIL_FLAG);
            self.registers.insert(reg(SDHSTS), SDHSTS_CMD_TIME_OUT);
            return;
        }

        assert!(
            (lba as usize) < self.sectors.len(),
            "CMD17 read outside the fake card: LBA {lba}"
        );
        self.active_read = Some(ActiveRead { lba, word: 0 });
        self.registers.insert(reg(SDRSP0), R1_OK);
        self.registers.insert(reg(SDHSTS), 0);
        self.registers.insert(reg(SDCMD), 0);
    }
}

impl RegisterIo for FakeIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        if address == reg(SDDATA) {
            self.data_reads += 1;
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
            return Ok(0);
        }

        Ok(self.registers.get(&address).copied().unwrap_or(0))
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        if address == reg(SDCMD) && value & SDCMD_NEW_FLAG != 0 {
            assert_eq!(
                value & SDCMD_WRITE_CMD,
                0,
                "the read-only pipeline attempted a card write"
            );
            let command = (value & SDCMD_CMD_MASK) as u8;
            if command == CMD17 as u8 {
                self.launch_read();
            } else {
                self.launch_discovery(command, value);
            }
            return Ok(());
        }

        if address == reg(SDHSTS) {
            let status = self.registers.get(&address).copied().unwrap_or(0);
            self.registers.insert(address, status & !value);
        } else {
            self.registers.insert(address, value);
        }
        Ok(())
    }
}

impl RegisterIo for &mut FakeIo {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        (**self).read(address)
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        (**self).write(address, value)
    }
}

fn settle(io: &mut FakeIo, state: SettleState) -> Result<bool, TransportError> {
    match io.steps.pop_front() {
        Some(Step::Settle(expected)) => {
            assert_eq!(state, expected);
            Ok(true)
        }
        other => panic!("unexpected settling step: {other:?}"),
    }
}

fn settle_ref(io: &mut &mut FakeIo, state: SettleState) -> Result<bool, TransportError> {
    settle(io, state)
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

fn csd_v1(read_block_length: u8, c_size: u16, c_size_mult: u8) -> [u32; 4] {
    let mut raw = [0; 4];
    put_field(&mut raw, 126, 2, 0);
    put_field(&mut raw, 80, 4, read_block_length as u32);
    put_field(&mut raw, 62, 12, c_size as u32);
    put_field(&mut raw, 47, 3, c_size_mult as u32);
    raw
}

fn discovery_steps() -> Vec<Step> {
    vec![
        Step::Settle(SettleState::PowerUp),
        FakeIo::command(CMD0, 0, Response::NoResponse),
        Step::Settle(SettleState::AfterReset),
        FakeIo::command(CMD55, 0, Response::R1(R1_APP_CMD)),
        FakeIo::command(CMD41, OCR_VOLTAGE_33, Response::R3(READY_33)),
        FakeIo::command(CMD2, 0, Response::R2([0x11, 0x22, 0x33, 0x44])),
        FakeIo::command(CMD3, 0, Response::R6(RCA_RESPONSE)),
        FakeIo::command(CMD9, RCA_ARGUMENT, Response::R2(csd_v1(9, 34, 2))),
        FakeIo::command(CMD7, RCA_ARGUMENT, Response::R1(R1_OK)),
    ]
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn set_partition(sector: &mut [u8], index: usize, partition_type: u8, start: u32, count: u32) {
    let offset = 446 + index * 16;
    sector[offset] = 0;
    sector[offset + 4] = partition_type;
    put_u32(sector, offset + 8, start);
    put_u32(sector, offset + 12, count);
}

fn valid_bpb() -> Sector {
    let mut sector = [0; SECTOR_SIZE];
    sector[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    put_u16(&mut sector, 11, SECTOR_SIZE as u16);
    sector[13] = 1;
    put_u16(&mut sector, 14, 1);
    sector[16] = 2;
    put_u32(&mut sector, 32, PARTITION_SECTORS as u32);
    put_u32(&mut sector, 36, 4);
    put_u32(&mut sector, 44, 2);
    sector[510] = 0x55;
    sector[511] = 0xaa;
    sector
}

fn set_fat(sectors: &mut [Sector], fat_lba: u64, cluster: u32, value: u32) {
    let offset = cluster as usize * 4;
    let lba = fat_lba + (offset / SECTOR_SIZE) as u64;
    put_u32(&mut sectors[lba as usize], offset % SECTOR_SIZE, value);
}

fn add_partition(sectors: &mut [Sector], start: u64, name: [u8; 11], contents: &[u8]) {
    sectors[start as usize] = valid_bpb();
    for fat_lba in [start + 1, start + 5] {
        set_fat(sectors, fat_lba, 2, 0x0fff_fff8);
        set_fat(sectors, fat_lba, 3, 0x0fff_fff8);
    }

    let mut root = [0; SECTOR_SIZE];
    root[..11].copy_from_slice(&name);
    root[11] = 0x20;
    put_u16(&mut root, 26, 3);
    put_u32(&mut root, 28, contents.len() as u32);
    sectors[(start + 9) as usize] = root;

    let mut file = [0; SECTOR_SIZE];
    file[..contents.len()].copy_from_slice(contents);
    sectors[(start + 10) as usize] = file;
}

fn storage_image() -> Vec<Sector> {
    let mut sectors = vec![[0; SECTOR_SIZE]; DEVICE_SECTORS as usize];
    let mut mbr = [0; SECTOR_SIZE];
    set_partition(
        &mut mbr,
        0,
        0x0c,
        FIRST_PARTITION_START as u32,
        PARTITION_SECTORS as u32,
    );
    set_partition(
        &mut mbr,
        2,
        0x0c,
        SECOND_PARTITION_START as u32,
        PARTITION_SECTORS as u32,
    );
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    sectors[0] = mbr;
    add_partition(
        &mut sectors,
        FIRST_PARTITION_START,
        *b"HELLO   TXT",
        b"hello",
    );
    add_partition(&mut sectors, SECOND_PARTITION_START, *b"P3ONLY  TXT", b"p3");
    sectors
}

fn initialized_host(sectors: Vec<Sector>, steps: Vec<Step>) -> SdHost<FakeIo> {
    let io = FakeIo::new(sectors, steps);
    let mut host = SdHost::new(io, DEVICE_SECTORS, false, 4096);
    host.initialize().unwrap();
    assert!(host.is_initialized());
    host
}

fn discover_initialized(host: &mut SdHost<FakeIo>) -> DiscoveredCard {
    let transport = SdHostCardTransport::with_settle_callback(host.io_mut(), 32, settle_ref);
    let mut discovery = CardDiscovery::with_options(
        transport,
        DiscoveryOptions {
            max_polls: 64,
            probe_cmd8: false,
        },
    );
    let card = discovery.discover().unwrap();
    assert!(discovery.transport().io().steps.is_empty());
    card
}

fn mounted_pipeline() -> (Fat32<SdHost<FakeIo>>, Vec<Sector>) {
    let original = storage_image();
    let mut host = initialized_host(original.clone(), discovery_steps());
    let card = discover_initialized(&mut host);
    assert_eq!(card.sector_count(), host.sector_count());
    assert_eq!(card.block_addressing(), false);
    assert_eq!(
        card.sector_argument(SECOND_PARTITION_START),
        Ok((SECOND_PARTITION_START * SECTOR_SIZE as u64) as u32)
    );

    let fat = Fat32::mount_partition_at(host, 2).unwrap();
    (fat, original)
}

#[test]
fn discovery_geometry_mounts_selected_partition_and_reads_file() {
    let (mut fat, original) = mounted_pipeline();
    assert_eq!(fat.geometry().partition().index(), 2);
    assert_eq!(
        fat.geometry().partition().start_lba(),
        SECOND_PARTITION_START
    );
    assert_eq!(
        fat.geometry().data_start_absolute_lba().unwrap(),
        SECOND_DATA_LBA
    );

    let mut output = [0u8; 16];
    let length = fat.read_file("/P3ONLY.TXT", &mut output).unwrap();
    assert_eq!(&output[..length], b"p3");

    let mut entries = [DirectoryEntryInfo::EMPTY; 2];
    assert_eq!(fat.list_directory("/", &mut entries), Ok(1));
    assert_eq!(&entries[0].name[..entries[0].name_len], b"P3ONLY.TXT");
    assert_eq!(entries[0].first_cluster, 3);
    assert_eq!(entries[0].file_size, 2);
    assert_eq!(
        fat.read_file("/HELLO.TXT", &mut [0u8; 16]),
        Err(FileError::NotFound)
    );

    let io = fat.into_inner().into_io();
    assert_eq!(io.sectors, original, "FAT32 changed fake card storage");
    assert!(io.steps.is_empty());
    assert!(io.active_read.is_none());
    assert!(io.cmd17_arguments.len() >= 2);
    assert_eq!(
        &io.cmd17_arguments[..2],
        &[0, (SECOND_PARTITION_START * SECTOR_SIZE as u64) as u32]
    );
    assert!(io
        .cmd17_arguments
        .iter()
        .zip(io.cmd17_lbas.iter())
        .all(|(argument, lba)| *argument as u64 == lba * SECTOR_SIZE as u64));
    assert!(io.cmd17_lbas.contains(&SECOND_FILE_LBA));
    assert!(io.cmd17_lbas[1..].iter().all(|lba| {
        (SECOND_PARTITION_START..SECOND_PARTITION_START + PARTITION_SECTORS).contains(lba)
    }));
    assert!(!io.cmd17_lbas.contains(&FIRST_DATA_LBA));
    assert!(!io.cmd17_lbas.contains(&(FIRST_PARTITION_START + 1)));
}

#[test]
fn discovery_timeout_stops_before_block_reads() {
    let mut host = initialized_host(storage_image(), discovery_steps());
    let transport = SdHostCardTransport::with_settle_callback(host.io_mut(), 0, settle_ref);
    let mut discovery = CardDiscovery::with_options(
        transport,
        DiscoveryOptions {
            max_polls: 2,
            probe_cmd8: false,
        },
    );

    assert_eq!(discovery.discover(), Err(CardError::Timeout));
    drop(discovery);
    let io = host.io();
    assert!(io.cmd17_arguments.is_empty());
    assert!(io.cmd17_lbas.is_empty());
    assert_eq!(io.data_reads, 0);
}

#[test]
fn fat32_data_read_error_is_propagated_without_storage_changes() {
    let (mut fat, original) = mounted_pipeline();
    fat.device_mut().io_mut().fail_read_lba = Some(SECOND_FILE_LBA);
    let mut output = [0xa5; 16];

    assert_eq!(
        fat.read_file("/P3ONLY.TXT", &mut output),
        Err(FileError::Io)
    );
    assert_eq!(output, [0xa5; 16]);

    let io = fat.into_inner().into_io();
    assert!(io.cmd17_lbas.contains(&SECOND_FILE_LBA));
    assert_eq!(io.sectors, original, "failed read changed fake storage");
    assert!(io.active_read.is_none());
}
