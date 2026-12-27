//! Tests of [`super::Wifi`] against a simulated chip: its SDIO registers, its
//! backplane with the core list, and a firmware which answers requests.

extern crate std;

use std::collections::{BTreeMap, VecDeque};
use std::string::String;
use std::vec::Vec;

use mantos_core::{Ethernet, EthernetError};

use super::*;
use crate::tab::sdmmc::dwmmc::{Data, MmcError, Response};

const EROM: u32 = 0x1810_0000;
const SDIO_CORE: u32 = 0x1800_3000;
const ARM: u32 = 0x1800_2000;
const ARM_WRAPPER: u32 = 0x1810_2000;
const MAC: [u8; 6] = [0x02, 1, 2, 3, 4, 5];

#[derive(Default)]
struct Chip {
    /// Function 0 and the registers of function 1.
    registers: BTreeMap<(u32, u32), u8>,
    memory: BTreeMap<u32, u8>,
    to_host: VecDeque<Vec<u8>>,
    reading: Option<(Vec<u8>, usize)>,
    /// Payloads of the frames from the host, with their channels.
    from_host: Vec<(u8, Vec<u8>)>,
    /// Stops giving credits.
    stalled: bool,
    now: u32,
}

impl Chip {
    fn new() -> Self {
        let mut chip = Self::default();
        chip.word(0x1800_00fc, EROM);
        chip.word(ARM + 4, 0x22); // two and two banks
        chip.word(ARM + 0x44, 15); // of 128 KiB
        chip.word(ARM_WRAPPER + 0x408, 0x21); // running, halted
        let mut list = Vec::new();
        // ChipCommon, only slave ports: a big region with a size descriptor,
        // which is skipped, then registers and wrapper.
        list.extend([
            component(0x800),
            ports(0, 1, 50),
            0x1900_0000 | 0x35,
            0x1000,
        ]);
        list.extend([0x1800_0000 | 0x5, 0x1810_0000 | 0x85]);
        list.extend([component(0x812), ports(1, 1, 49), 3, 0x1800_1000 | 0x5]);
        list.extend([0x1808_0000 | 0x25, 0x1810_1000 | 0xc5]);
        list.extend([
            component(0x829),
            ports(1, 1, 14),
            3,
            SDIO_CORE | 0x5,
            0x1810_3000 | 0xc5,
        ]);
        list.extend([
            component(0x83e),
            ports(1, 1, 4),
            3,
            ARM | 0x5,
            ARM_WRAPPER | 0xc5,
        ]);
        list.push(0xf);
        for (at, value) in (EROM..).step_by(4).zip(list) {
            chip.word(at, value);
        }
        chip
    }

    fn word(&mut self, address: u32, value: u32) {
        for (at, byte) in (address..).zip(value.to_le_bytes()) {
            self.memory.insert(at, byte);
        }
    }

    fn read_word(&self, address: u32) -> u32 {
        u32::from_le_bytes(core::array::from_fn(|i| self.byte(address + i as u32)))
    }

    fn byte(&self, address: u32) -> u8 {
        self.memory.get(&address).copied().unwrap_or(0)
    }

    fn window(&self) -> u32 {
        let byte = |i: u32| u32::from(*self.registers.get(&(1, 0x1_000a + i)).unwrap_or(&0));
        byte(0) << 8 | byte(1) << 16 | byte(2) << 24
    }

    fn push(&mut self, channel: u8, window: u8, payload: &[u8]) {
        let length = (12 + payload.len()) as u16;
        let mut frame = Vec::new();
        frame.extend(length.to_le_bytes());
        frame.extend((!length).to_le_bytes());
        frame.extend([0, channel, 0, 12, 0, window, 0, 0]);
        frame.extend(payload);
        self.to_host.push_back(frame);
        let status = self.read_word(SDIO_CORE + 0x20);
        self.word(SDIO_CORE + 0x20, status | 1 << 6);
    }

    fn event(&mut self, window: u8, code: u32, status: u32, flags: u8, data: &[u8]) {
        let mut payload = std::vec![0x20, 0, 0, 0];
        let mut frame = std::vec![0; 72];
        frame[12..14].copy_from_slice(&[0x88, 0x6c]);
        frame[19..24].copy_from_slice(&[0x00, 0x10, 0x18, 0, 1]);
        frame[27] = flags;
        frame[28..32].copy_from_slice(&code.to_be_bytes());
        frame[32..36].copy_from_slice(&status.to_be_bytes());
        frame[44..48].copy_from_slice(&(data.len() as u32).to_be_bytes());
        frame.extend(data);
        payload.extend(frame);
        self.push(1, window, &payload);
    }

    /// The firmware: answers a request and reacts to a scan.
    fn respond(&mut self, sequence: u8, request: &[u8]) {
        let word = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap());
        let (command, id) = (word(0), word(8) >> 16);
        let arguments = &request[16..];
        let name = arguments
            .split(|&byte| byte == 0)
            .next()
            .unwrap_or_default();
        let mut data: Vec<u8> = arguments.to_vec();
        let mut error = 0;
        if command == 262 {
            data.fill(0);
            let value: &[u8] = match name {
                b"ver" => b"wl0: Version 7.26\nmore",
                b"cur_etheraddr" => &MAC,
                b"country" => b"DE\0\0\x01\0\0\0DE\0\0",
                _ => {
                    error = -23i32 as u32;
                    &[]
                }
            };
            data[..value.len()].copy_from_slice(value);
        }
        let window = sequence.wrapping_add(if self.stalled { 1 } else { 9 });
        // A reply to an earlier request, which must be skipped.
        for (id, error) in [(id.wrapping_sub(1), 1), (id, error)] {
            let mut reply = Vec::new();
            let flags = id << 16 | u32::from(error != 0);
            for field in [command, data.len() as u32, flags, error] {
                reply.extend(field.to_le_bytes());
            }
            reply.extend(&data);
            self.push(0, window, &reply);
        }
        if name == b"escan" {
            let home = super::super::scan::tests::result(
                7,
                b"home",
                6,
                -42,
                super::super::scan::tests::RSN_PSK,
            );
            let mut long = home.clone();
            // Longer than the first read and the F2 block.
            long.resize(700, 0);
            self.event(window, 69, 8, 0, &long);
            self.event(window, 69, 8, 0, &home);
            self.event(window, 69, 0, 0, &[]);
        }
    }
}

fn component(part: u32) -> u32 {
    part << 8 | 1
}

fn ports(master: u32, slave: u32, revision: u32) -> u32 {
    master << 14 | slave << 19 | revision << 24 | 1
}

impl Host for Chip {
    fn command(&mut self, command: u8, argument: u32, _: Response) -> Result<u32, MmcError> {
        assert_eq!(command, 52);
        let key = (argument >> 28 & 7, argument >> 9 & 0x1_ffff);
        if argument >> 31 != 0 {
            self.registers.insert(key, argument as u8);
        }
        let mut value = self.registers.get(&key).copied().unwrap_or(0);
        if key == (1, 0x1_000e) {
            value |= 0xc0;
        }
        if key == (0, 3) {
            value = self.registers.get(&(0, 2)).copied().unwrap_or(0);
        }
        Ok(value.into())
    }

    fn transfer(
        &mut self,
        _: u8,
        argument: u32,
        block_size: usize,
        data: Data<'_>,
    ) -> Result<u32, MmcError> {
        assert_eq!(data.len() % block_size, 0);
        let function = argument >> 28 & 7;
        let at = self.window() | (argument >> 9 & 0x7fff);
        match data {
            Data::Write(data) if function == 2 => {
                let length = usize::from(u16::from_le_bytes([data[0], data[1]]));
                let (channel, sequence) = (data[5], data[4]);
                let payload = data[12..length].to_vec();
                self.from_host.push((channel, payload.clone()));
                if channel == 0 {
                    self.respond(sequence, &payload);
                }
            }
            Data::Read(data) if function == 2 => {
                let (frame, position) = self
                    .reading
                    .take()
                    .or_else(|| self.to_host.pop_front().map(|frame| (frame, 0)))
                    .unwrap_or_default();
                for (i, byte) in data.iter_mut().enumerate() {
                    *byte = frame.get(position + i).copied().unwrap_or(0);
                }
                if position + data.len() < frame.len() {
                    self.reading = Some((frame, position + data.len()));
                }
            }
            Data::Write(data) => {
                if at == SDIO_CORE + 0x20 {
                    let acknowledged = u32::from_le_bytes(data.try_into().unwrap());
                    let status = self.read_word(at) & !acknowledged;
                    self.word(at, status);
                } else {
                    for (at, byte) in (at..).zip(data) {
                        self.memory.insert(at, *byte);
                    }
                }
            }
            Data::Read(data) => {
                for (at, byte) in (at..).zip(data) {
                    *byte = self.byte(at);
                }
            }
        }
        Ok(0)
    }

    fn micros(&mut self) -> u32 {
        self.now = self.now.wrapping_add(1000);
        self.now
    }
}

const SETTINGS: Settings = Settings {
    country: Some(*b"DE"),
    mac: None,
    tick: || {},
};

fn firmware() -> Vec<u8> {
    (0..10_001u32).map(|i| (i * 7 + 1) as u8).collect()
}

fn booted(buffers: &mut Buffers) -> (Wifi<'_, Chip>, String) {
    let mut sdio = Sdio::new(Chip::new());
    sdio.set_block_size(1, 64).unwrap();
    sdio.set_block_size(2, 256).unwrap();
    let mut log = String::new();
    let wifi = Wifi::boot(&mut log, sdio, &firmware(), b"a=1\n", &SETTINGS, buffers);
    match wifi {
        Ok(wifi) => (wifi, log),
        Err(error) => panic!("{error:?}\n{log}"),
    }
}

#[test]
fn loads_the_firmware_where_the_cores_say_and_sets_up_the_chip() {
    let mut buffers = Buffers::new();
    let (wifi, log) = booted(&mut buffers);
    let chip = &wifi.chip.sdio.host;
    let firmware = firmware();
    for (i, byte) in firmware.iter().enumerate() {
        assert_eq!(chip.byte(0x18_0000 + i as u32), *byte, "{i}");
    }
    assert_eq!(
        chip.read_word(0),
        u32::from_le_bytes(firmware[..4].try_into().unwrap())
    );
    let end = 0x18_0000 + 512 * 1024;
    let nvram = b"a=1\0boardrev=0xff\0\0\0\x05\0\xfa\xff";
    for (at, byte) in (end - nvram.len() as u32..end).zip(nvram) {
        assert_eq!(chip.byte(at), *byte);
    }
    // The processor runs, not halted and out of reset.
    assert_eq!(chip.read_word(ARM_WRAPPER + 0x408), 1);
    assert_eq!(chip.read_word(ARM_WRAPPER + 0x800), 0);
    assert_eq!(wifi.mac(), MAC);
    for line in [
        "core 0x800 rev 50 at 0x18000000, wrapper 0x18100000",
        "core 0x812 rev 49 at 0x18001000, wrapper 0x18101000",
        "512 KiB of RAM",
        "Wi-Fi: wl0: Version 7.26\n",
        "country DE revision 1",
        "no WPA supplicant in the firmware (-23)",
    ] {
        assert!(log.contains(line), "{line} missing in\n{log}");
    }
}

#[test]
fn scans_installs_keys_and_moves_frames() {
    let mut buffers = Buffers::new();
    let (mut wifi, _) = booted(&mut buffers);
    let mut log = String::new();
    let found = wifi.scan(&mut log).unwrap();
    assert_eq!(found.len(), 1);
    assert!(
        log.contains("\"home\" ch 6 -42 dBm WPA2-PSK 07:07:07:07:07:07"),
        "{log}"
    );

    wifi.install_key(2, &[9; 16], None, 0x0605_0403_0201)
        .unwrap();
    let request = wifi.chip.sdio.host.from_host.last().unwrap().1.clone();
    let key = &request[16 + b"wsec_key\0".len()..];
    assert_eq!(key.len(), 164);
    assert_eq!(
        (key[0], key[4], key[8], key[23], key[112]),
        (2, 16, 9, 9, 4)
    );
    assert_eq!(key[116], 2, "a group key is the primary key");
    assert_eq!(key[140..146], [3, 4, 5, 6, 1, 2]);
    wifi.install_key(0, &[9; 16], Some([8; 6]), 0).unwrap();
    let request = &wifi.chip.sdio.host.from_host.last().unwrap().1;
    let key = &request[16 + 9..];
    assert_eq!((key[116], &key[156..162]), (0, &[8; 6][..]));

    let mut frame = [0x11; 1500];
    frame[12..14].copy_from_slice(&[0x88, 0x8e]);
    wifi.transmit_frame(&frame).unwrap();
    let (channel, sent) = wifi.chip.sdio.host.from_host.last().unwrap();
    assert_eq!((*channel, &sent[..4]), (2, &[0x20, 0, 0, 0][..]));
    assert_eq!(sent[4..], frame);
    assert_eq!(
        wifi.transmit_frame(&[0; 1515]),
        Err(EthernetError::InvalidCount)
    );

    // Data behind four bytes of signalling, after a link event.
    let mut payload = std::vec![0x20, 0, 0, 1, 0, 0, 0, 0];
    payload.extend(frame);
    let chip = &mut wifi.chip.sdio.host;
    chip.event(100, 16, 0, 1, &[]);
    chip.push(2, 100, &payload);
    let mut received = [0; 1514];
    assert_eq!(wifi.receive(&mut received), Ok(None));
    assert!(wifi.connected());
    assert_eq!(wifi.receive(&mut received), Ok(Some(1500)));
    assert_eq!(received[..1500], frame);
    assert_eq!(wifi.receive(&mut received), Ok(None));
    wifi.chip.sdio.host.event(100, 6, 0, 0, &[]);
    assert_eq!(wifi.receive(&mut received), Ok(None));
    assert!(!wifi.connected());
}

#[test]
fn queues_ethernet_frames_read_while_waiting_for_a_reply() {
    let mut buffers = Buffers::new();
    let (mut wifi, _) = booted(&mut buffers);
    let mut frame = [0x11; 64];
    frame[12..14].copy_from_slice(&[0x08, 0x00]);
    let mut payload = std::vec![0x20, 0, 0, 1, 0, 0, 0, 0];
    payload.extend(frame);
    wifi.chip.sdio.host.push(2, 100, &payload);

    let mut address = [0; 6];
    wifi.get("cur_etheraddr", &mut address).unwrap();
    let mut received = [0; 64];
    assert_eq!(wifi.receive(&mut received), Ok(Some(64)));
    assert_eq!(received, frame);
}

#[test]
fn queues_ethernet_frames_read_while_waiting_for_credit() {
    let mut buffers = Buffers::new();
    let (mut wifi, _) = booted(&mut buffers);
    wifi.chip.sdio.host.stalled = true;
    wifi.set_int("mpc", 0).unwrap();
    let mut frame = [0x22; 64];
    frame[12..14].copy_from_slice(&[0x08, 0x00]);
    let mut payload = std::vec![0x20, 0, 0, 1, 0, 0, 0, 0];
    payload.extend(frame);
    wifi.chip.sdio.host.push(2, 100, &payload);

    assert_eq!(wifi.transmit_frame(&frame), Ok(()));
    let mut received = [0; 64];
    assert_eq!(wifi.receive(&mut received), Ok(Some(64)));
    assert_eq!(received, frame);
}

#[test]
fn drops_frames_which_do_not_fit_the_queue_without_failing_the_request() {
    let mut buffers = Buffers::new();
    let (mut wifi, _) = booted(&mut buffers);
    for number in 0..6 {
        let mut frame = [number; 64];
        frame[12..14].copy_from_slice(&[0x08, 0x00]);
        let mut payload = std::vec![0x20, 0, 0, 1, 0, 0, 0, 0];
        payload.extend(frame);
        wifi.chip.sdio.host.push(2, 100, &payload);
    }

    let mut address = [0; 6];
    wifi.get("cur_etheraddr", &mut address).unwrap();
    let mut received = [0; 64];
    for number in 0..4 {
        assert_eq!(wifi.receive(&mut received), Ok(Some(64)));
        assert_eq!(received[0], number);
    }
}

#[test]
fn reports_refusals_missing_credits_and_a_halted_firmware() {
    let mut buffers = Buffers::new();
    let (mut wifi, _) = booted(&mut buffers);
    assert_eq!(wifi.get("sup_wpa", &mut [0; 4]), Err(Error::Firmware(-23)));
    wifi.chip.sdio.host.stalled = true;
    wifi.set_int("mpc", 0).unwrap();
    assert_eq!(
        wifi.set_int("mpc", 0),
        Err(Error::Timeout("the chip gives no credit"))
    );

    let chip = &mut wifi.chip.sdio.host;
    chip.word(SDIO_CORE + 0x20, 1 << 7);
    chip.word(SDIO_CORE + 0x4c, 0x10);
    assert_eq!(
        wifi.receive(&mut [0; 64]),
        Err(EthernetError::Device(crate::usb::Error::Transfer))
    );
}
