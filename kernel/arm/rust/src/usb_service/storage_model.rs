//! A bulk-only stick model driven through the real packet and BOT code.

extern crate std;

use super::*;
use crate::discovery::{DeviceDescriptor, MAX_CONFIGURATION_SIZE};
use crate::dwc::engine::{Command, PacketIo, PacketResult, DATA1};
use crate::dwc::split::HCSPLT_COMPSPLT;
use crate::usb::{Setup, Speed};
use crate::usb_storage::{Progress, Request, Storage};
use std::vec;
use std::vec::Vec;

const CONFIG: [u8; 32] = [
    9, 2, 32, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 2, 8, 6, 0x50, 0, 7, 5, 0x81, 2, 0, 2, 0,
    7, 5, 0x02, 2, 0, 2, 0,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Command,
    DataIn,
    DataOut,
    StatusIn,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stall {
    None,
    Command,
    Data,
    Status,
}

struct Stick {
    speed: Speed,
    disk: Vec<u8>,
    connected: bool,
    phase: Phase,
    cbw: Vec<u8>,
    split_out: Vec<u8>,
    data_done: usize,
    expected: usize,
    expected_toggle: u32,
    lba: u32,
    write: bool,
    opcode: u8,
    saved_tag: [u8; 4],
    inquiry: Vec<u8>,
    sense: Vec<u8>,
    capacity: Vec<u8>,
    capacity_last: u32,
    capacity_block: u32,
    csw: [u8; 13],
    csw_pos: usize,
    residue: u32,
    wrong_tag: bool,
    wrong_signature: bool,
    residue_delta: u32,
    remove_after: usize,
    packets: usize,
    short_read: bool,
    short_used: bool,
    fail_next: bool,
    ready_senses: Vec<(u8, u8)>,
    ready_index: usize,
    sense_key: u8,
    sense_asc: u8,
    sense_pending: bool,
    sense_commands: usize,
    stall: Stall,
    stalled: bool,
    recoveries: usize,
    recovery_order: Vec<u8>,
    now_us: u64,
    longest_us: u64,
}

impl Stick {
    fn new(speed: Speed) -> Self {
        Self {
            speed,
            disk: vec![0; 8 * 512],
            connected: true,
            phase: Phase::Command,
            cbw: Vec::new(),
            split_out: Vec::new(),
            data_done: 0,
            expected: 0,
            expected_toggle: 0,
            lba: 0,
            write: false,
            opcode: 0,
            saved_tag: [0; 4],
            inquiry: Vec::new(),
            sense: Vec::new(),
            capacity: Vec::new(),
            capacity_last: 7,
            capacity_block: 512,
            csw: [0; 13],
            csw_pos: 0,
            residue: 0,
            wrong_tag: false,
            wrong_signature: false,
            residue_delta: 0,
            remove_after: 0,
            packets: 0,
            short_read: false,
            short_used: false,
            fail_next: false,
            ready_senses: Vec::new(),
            ready_index: 0,
            sense_key: 2,
            sense_asc: 0x20,
            sense_pending: false,
            sense_commands: 0,
            stall: Stall::None,
            stalled: false,
            recoveries: 0,
            recovery_order: Vec::new(),
            now_us: 0,
            longest_us: 0,
        }
    }

    fn command(&mut self) {
        assert!(self.cbw.len() == 31);
        assert_eq!(u32::from_le_bytes(self.cbw[..4].try_into().unwrap()), 0x4342_5355);
        assert_eq!(self.cbw[13], 0);
        self.expected = u32::from_le_bytes(self.cbw[8..12].try_into().unwrap()) as usize;
        self.write = self.cbw[12] & 0x80 == 0 && self.expected != 0;
        self.data_done = 0;
        let opcode = self.cbw[15];
        let cdb_length: usize = match opcode {
            0x00 | 0x03 | 0x12 => 6,
            _ => 10,
        };
        assert_eq!(self.cbw[14] as usize, cdb_length);
        self.opcode = opcode;
        self.lba = if cdb_length == 10 {
            u32::from_be_bytes(self.cbw[17..21].try_into().unwrap())
        } else {
            0
        };
        if opcode == 0x35 {
            assert_eq!(&self.cbw[17..21], &[0; 4]);
            assert_eq!(&self.cbw[22..24], &[0; 2]);
        }
        match opcode {
            0x12 => {
                self.phase = Phase::DataIn;
                let mut data = [0u8; 36];
                data[0] = 0;
                data[4] = 31;
                data[16..27].copy_from_slice(b"MODEL STICK");
                self.inquiry = data.to_vec();
            }
            0x03 => {
                self.sense_commands += 1;
                self.phase = Phase::DataIn;
                let mut data = [0u8; 18];
                data[0] = 0x70;
                data[2] = self.sense_key;
                data[12] = self.sense_asc;
                self.sense = data.to_vec();
                self.sense_pending = false;
            }
            0x25 => {
                self.phase = Phase::DataIn;
                self.capacity = self.capacity_last.to_be_bytes()
                    .into_iter()
                    .chain(self.capacity_block.to_be_bytes())
                    .collect();
            }
            0x00 => {
                if self.ready_index < self.ready_senses.len() {
                    let (key, asc) = self.ready_senses[self.ready_index];
                    self.ready_index += 1;
                    self.sense_key = key;
                    self.sense_asc = asc;
                    self.fail_next = true;
                }
                self.phase = Phase::StatusIn;
                self.prepare_status();
            }
            0x28 | 0x2a | 0x35 => {
                assert!((self.lba as usize + 1) * 512 <= self.disk.len());
                if opcode == 0x35 {
                    self.phase = Phase::StatusIn;
                    self.prepare_status();
                } else if opcode == 0x28 {
                    self.phase = Phase::DataIn;
                } else {
                    self.phase = Phase::DataOut;
                }
            }
            _ => panic!("unexpected SCSI opcode {opcode:#x}"),
        }
        self.expected_toggle = 0;
        self.cbw.clear();
    }

    fn prepare_status(&mut self) {
        self.expected_toggle = 0;
        self.phase = Phase::StatusIn;
        self.csw_pos = 0;
        self.residue = ((self.expected - self.data_done) as u32).wrapping_add(self.residue_delta);
        let tag = u32::from_le_bytes(self.cbw_tag());
        let tag = if self.wrong_tag { tag ^ 1 } else { tag };
        let signature: u32 = if self.wrong_signature { 0 } else { 0x5342_5355 };
        self.csw[..4].copy_from_slice(&signature.to_le_bytes());
        self.csw[4..8].copy_from_slice(&tag.to_le_bytes());
        self.csw[8..12].copy_from_slice(&self.residue.to_le_bytes());
        self.csw[12] = u8::from(self.fail_next);
        if self.fail_next {
            self.sense_pending = true;
            self.fail_next = false;
        }
    }

    fn cbw_tag(&self) -> [u8; 4] {
        // The tag is saved before the CBW is cleared.
        self.saved_tag
    }

    fn source(&self) -> &[u8] {
        match self.opcode {
            0x12 => &self.inquiry,
            0x03 => &self.sense,
            _ => &self.capacity,
        }
    }

    fn input_packet(&mut self, output: &mut [u8]) -> PacketResult {
        if self.phase == Phase::StatusIn {
            let count = (self.csw.len() - self.csw_pos).min(output.len());
            output[..count].copy_from_slice(&self.csw[self.csw_pos..self.csw_pos + count]);
            self.csw_pos += count;
            if self.csw_pos == self.csw.len() {
                self.phase = Phase::Command;
                self.expected_toggle = 0;
            } else {
                self.expected_toggle ^= DATA1;
            }
            return PacketResult::Complete(count);
        }
        if self.phase == Phase::DataOut {
            return PacketResult::Complete(0);
        }
        let source: Vec<u8> = if self.opcode == 0x28 {
            let start = self.lba as usize * 512;
            self.disk[start..start + 512].to_vec()
        } else {
            self.source().to_vec()
        };
        let remaining = source.len() - self.data_done;
        let mut count = remaining.min(output.len());
        if self.opcode == 0x28 && self.short_read && !self.short_used {
            self.short_used = true;
            count = count.saturating_sub(1);
        }
        output[..count].copy_from_slice(&source[self.data_done..self.data_done + count]);
        self.data_done += count;
        if count < output.len() || self.data_done == source.len() || self.short_used {
            self.prepare_status();
        } else {
            self.expected_toggle ^= DATA1;
        }
        PacketResult::Complete(count)
    }

    fn output_packet(&mut self, input: &[u8]) -> PacketResult {
        if self.phase != Phase::DataOut {
            self.cbw.extend_from_slice(input);
            if self.cbw.len() == 31 {
                self.saved_tag = self.cbw[4..8].try_into().unwrap();
                self.command();
            } else {
                self.expected_toggle ^= DATA1;
            }
            return PacketResult::Complete(0);
        }
        let start = self.lba as usize * 512 + self.data_done;
        self.disk[start..start + input.len()].copy_from_slice(input);
        self.data_done += input.len();
        if self.data_done == self.expected {
            self.prepare_status();
        } else {
            self.expected_toggle ^= DATA1;
        }
        PacketResult::Complete(0)
    }

}

impl PacketIo for Stick {
    fn submit(&mut self, command: Command, data: &mut [u8]) -> Result<PacketResult, Error> {
        if self.remove_after != 0 {
            self.packets += 1;
            if self.packets >= self.remove_after {
                self.connected = false;
            }
        }
        if !self.connected {
            return Err(Error::Disconnected);
        }
        self.now_us += 100;
        if command.route.speed != self.speed {
            return Err(Error::Unsupported);
        }
        assert_eq!(
            command.hctsiz & (3 << 29),
            self.expected_toggle,
            "wrong toggle in phase {:?}, opcode {:02x}",
            self.phase,
            self.opcode
        );
        if command.route.is_split() && command.hcsplt & HCSPLT_COMPSPLT == 0 {
            if command.input {
                return Ok(PacketResult::Ack);
            }
            self.split_out = data.to_vec();
            return Ok(PacketResult::Ack);
        }
        let phase = self.phase;
        if !self.stalled
            && ((self.stall == Stall::Command && phase == Phase::Command)
                || (self.stall == Stall::Data && matches!(phase, Phase::DataIn | Phase::DataOut))
                || (self.stall == Stall::Status && phase == Phase::StatusIn))
        {
            self.stalled = true;
            if matches!(phase, Phase::DataIn | Phase::DataOut) {
                self.prepare_status();
            }
            return Ok(PacketResult::Stall);
        }
        if command.input {
            Ok(self.input_packet(data))
        } else {
            let bytes = if command.route.is_split() {
                core::mem::take(&mut self.split_out)
            } else {
                data.to_vec()
            };
            Ok(self.output_packet(&bytes))
        }
    }

    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        self.now_us += u64::from(us);
        Ok(())
    }
}

impl Host for Stick {
    fn control(&mut self, _: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
        self.recover(setup);
        Ok(data.len())
    }

    fn routed_control(
        &mut self,
        _: Route,
        _: u8,
        setup: Setup,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        self.recover(setup);
        Ok(data.len())
    }

    fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
        unreachable!()
    }

    fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
        unreachable!()
    }

    fn bulk_step(
        &mut self,
        transfer: &mut crate::dwc::engine_run::Run,
        data: &mut [u8],
    ) -> Result<Option<usize>, Error> {
        match transfer.step(data, self)? {
            crate::dwc::engine_run::Step::Pending => Ok(None),
            crate::dwc::engine_run::Step::Done(count) => Ok(Some(count)),
        }
    }

    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        PacketIo::delay_us(self, us)
    }
}

impl Stick {
    fn recover(&mut self, setup: Setup) {
        match setup.request {
            0xff => {
                self.recovery_order.push(0);
                self.phase = Phase::Command;
                self.cbw.clear();
                self.split_out.clear();
            }
            1 => {
                self.recovery_order.push(if setup.index & 0x80 != 0 { 2 } else { 1 });
            }
            _ => {}
        }
        self.recoveries += 1;
    }
}

fn info(speed: Speed) -> DeviceInfo {
    info_with_packet(speed, if speed == Speed::High { 512 } else { 64 })
}

fn info_with_packet(speed: Speed, packet: u16) -> DeviceInfo {
    let mut configuration = [0; MAX_CONFIGURATION_SIZE];
    configuration[..CONFIG.len()].copy_from_slice(&CONFIG);
    configuration[22..24].copy_from_slice(&packet.to_le_bytes());
    configuration[29..31].copy_from_slice(&packet.to_le_bytes());
    DeviceInfo {
        address: 4,
        route: if speed == Speed::High {
            Route::direct(Speed::High)
        } else {
            Route::via_hub(1, 2, Speed::Full, 64)
        },
        descriptor: DeviceDescriptor {
            usb: 0x200,
            class: 0,
            subclass: 0,
            protocol: 0,
            ep0_max_packet: 64,
            vendor: 1,
            product: 2,
            configurations: 1,
        },
        configuration,
        configuration_len: CONFIG.len(),
        hid: mantos_core::hid::HidConfigurations::new(),
    }
}

fn drive(storage: &mut Storage, stick: &mut Stick, external: &mut [u8]) -> Result<Progress, Error> {
    let start = stick.now_us;
    let now_ms = stick.now_us / 1000;
    let result = storage.step(stick, external, now_ms);
    stick.longest_us = stick.longest_us.max(stick.now_us - start);
    assert!(stick.now_us - start <= 2_000, "USB round exceeded 2 ms");
    if matches!(&result, Ok(Progress::Pending)) && stick.now_us == start {
        stick.now_us += 100_000;
    }
    result
}

fn initialize(storage: &mut Storage, stick: &mut Stick) {
    let mut external = [0; 512];
    for _ in 0..1000 {
        if drive(storage, stick, &mut external).unwrap() == Progress::Initialized {
            return;
        }
    }
    panic!("stick did not initialize");
}

fn command(storage: &mut Storage, stick: &mut Stick, request: Request, lba: u64, buffer: &mut [u8]) -> Result<(), Error> {
    storage.start(request, lba, buffer.len())?;
    for _ in 0..1000 {
        match drive(storage, stick, buffer)? {
            Progress::CommandDone => return Ok(()),
            Progress::CommandFailed => return Err(Error::Transfer),
            _ => {}
        }
    }
    Err(Error::Timeout)
}

#[test]
fn normal_read_write_sync_and_full_speed_split() {
    for (speed, packet) in [(Speed::High, 512), (Speed::Full, 64), (Speed::Full, 8)] {
        let mut stick = Stick::new(speed);
        for (index, byte) in stick.disk.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let mut storage = Storage::from_info(&info_with_packet(speed, packet)).unwrap();
        initialize(&mut storage, &mut stick);
        assert_eq!(storage.sector_count(), 8);
        let mut buffer = [0; 512];
        command(&mut storage, &mut stick, Request::Read, 3, &mut buffer).unwrap();
        assert_eq!(&buffer[..], &stick.disk[3 * 512..4 * 512]);
        buffer.fill(0xa5);
        command(&mut storage, &mut stick, Request::Write, 5, &mut buffer).unwrap();
        command(&mut storage, &mut stick, Request::Sync, 5, &mut []).unwrap();
        assert!(stick.disk[5 * 512..6 * 512].iter().all(|byte| *byte == 0xa5));
        std::println!("{speed:?}/{packet}: longest storage step {} us", stick.longest_us);
    }
}

fn storage_throughput(network_busy: bool, storage_yield: bool) -> u64 {
    let mut stick = Stick::new(Speed::High);
    stick.disk = vec![0; 128 * 512];
    stick.capacity_last = 127;
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    initialize(&mut storage, &mut stick);
    let started = stick.now_us;
    let mut buffer = [0; 512];
    for lba in 0..128 {
        storage.start(Request::Read, lba, 512).unwrap();
        loop {
            match drive(&mut storage, &mut stick, &mut buffer).unwrap() {
                Progress::CommandDone => break,
                Progress::CommandFailed => panic!("read failed"),
                _ => {}
            }
            let busy = network_busy || (storage_yield && storage.busy());
            if !busy {
                stick.now_us = (stick.now_us / 10_000 + 1) * 10_000;
            }
        }
    }
    65_536_000 / (stick.now_us - started)
}

#[test]
fn storage_rounds_yield_and_measure_throughput() {
    let idle = storage_throughput(false, false);
    let storage_busy = storage_throughput(false, true);
    let network_busy = storage_throughput(true, true);
    std::println!(
        "64 KiB read: idle without storage yield={idle} KB/s, idle with storage yield={storage_busy} KB/s, busy network={network_busy} KB/s"
    );
    assert!(storage_busy > idle * 4);
    assert_eq!(storage_busy, network_busy);
}

#[test]
fn oversized_external_buffer_is_rejected_before_dma() {
    let mut stick = Stick::new(Speed::High);
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    initialize(&mut storage, &mut stick);
    storage.start(Request::Read, 0, 512).unwrap();
    let packets = stick.packets;
    let mut buffer = [0; 1024];
    assert_eq!(drive(&mut storage, &mut stick, &mut buffer), Err(Error::Buffer));
    assert_eq!(stick.packets, packets);
}

#[test]
fn short_answer_and_wrong_tag_are_errors() {
    for short in [true, false] {
        let mut stick = Stick::new(Speed::High);
        let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
        initialize(&mut storage, &mut stick);
        stick.short_read = short;
        stick.wrong_tag = !short;
        let mut buffer = [0; 512];
        assert_eq!(
            command(&mut storage, &mut stick, Request::Read, 0, &mut buffer),
            Err(Error::Transfer)
        );
    }
}

#[test]
fn stall_in_each_phase_recovers_and_keeps_device() {
    for stall in [Stall::Command, Stall::Data, Stall::Status] {
        let mut stick = Stick::new(Speed::High);
        let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
        initialize(&mut storage, &mut stick);
        stick.stall = stall;
        let mut buffer = [0; 512];
        command(&mut storage, &mut stick, Request::Read, 0, &mut buffer).unwrap();
        assert_eq!(storage.sector_count(), 8);
        let expected: &[u8] = match stall {
            Stall::Command => &[0, 2, 1],
            Stall::Data | Stall::Status => &[2],
            Stall::None => &[],
        };
        assert_eq!(stick.recovery_order, expected);
        command(&mut storage, &mut stick, Request::Read, 1, &mut buffer).unwrap();
    }
}

#[test]
fn status_error_returns_sense_then_fails_request() {
    let mut stick = Stick::new(Speed::High);
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    initialize(&mut storage, &mut stick);
    stick.fail_next = true;
    let mut buffer = [0; 512];
    assert_eq!(
        command(&mut storage, &mut stick, Request::Read, 0, &mut buffer),
        Err(Error::Transfer)
    );
    assert_eq!(stick.sense_commands, 1);
    assert_eq!(storage.sector_count(), 8);
    command(&mut storage, &mut stick, Request::Read, 1, &mut buffer).unwrap();
}

#[test]
fn initialization_retries_ready_sense_but_rejects_no_medium() {
    for (key, asc) in [(6, 0), (2, 0x04)] {
        let mut stick = Stick::new(Speed::High);
        stick.ready_senses = vec![(key, asc)];
        let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
        initialize(&mut storage, &mut stick);
        assert_eq!(storage.sector_count(), 8);
        assert_eq!(stick.ready_index, 1);
    }

    let mut stick = Stick::new(Speed::High);
    stick.ready_senses = vec![(2, 0x3a)];
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    let mut external = [0; 512];
    let mut failed = false;
    for _ in 0..100 {
        if drive(&mut storage, &mut stick, &mut external).is_err() {
            failed = true;
            break;
        }
    }
    assert!(failed, "no-medium initialization was accepted");
}

#[test]
fn ready_retry_has_a_five_second_deadline() {
    let mut stick = Stick::new(Speed::High);
    stick.ready_senses = vec![(6, 0); 100];
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    let mut external = [0; 512];
    let mut result = Ok(Progress::Pending);
    for _ in 0..1000 {
        result = drive(&mut storage, &mut stick, &mut external);
        if result.is_err() {
            break;
        }
    }
    assert_eq!(result, Err(Error::Timeout));
}

#[test]
fn bad_signature_and_residue_are_rejected() {
    for wrong_signature in [true, false] {
        let mut stick = Stick::new(Speed::High);
        let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
        initialize(&mut storage, &mut stick);
        stick.wrong_signature = wrong_signature;
        stick.residue_delta = if wrong_signature { 0 } else { 1 };
        let mut buffer = [0; 512];
        assert_eq!(
            command(&mut storage, &mut stick, Request::Read, 0, &mut buffer),
            Err(Error::Transfer)
        );
    }
}

#[test]
fn removal_in_the_middle_ends_the_request() {
    let mut stick = Stick::new(Speed::High);
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    initialize(&mut storage, &mut stick);
    stick.remove_after = 3;
    let mut buffer = [0; 512];
    assert_eq!(
        command(&mut storage, &mut stick, Request::Read, 0, &mut buffer),
        Err(Error::Disconnected)
    );
}

#[test]
fn removal_and_bad_capacity_end_without_hanging() {
    let mut stick = Stick::new(Speed::High);
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    initialize(&mut storage, &mut stick);
    stick.connected = false;
    let mut buffer = [0; 512];
    assert_eq!(
        command(&mut storage, &mut stick, Request::Read, 0, &mut buffer),
        Err(Error::Disconnected)
    );

    let mut stick = Stick::new(Speed::High);
    stick.capacity_last = u32::MAX;
    let mut storage = Storage::from_info(&info(Speed::High)).unwrap();
    let mut external = [0; 512];
    for _ in 0..1000 {
        if drive(&mut storage, &mut stick, &mut external).is_err() {
            return;
        }
    }
    panic!("bad capacity was accepted");
}
