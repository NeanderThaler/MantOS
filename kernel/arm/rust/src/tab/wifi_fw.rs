//! The running firmware: SDPCM frames over function 2, BCDC requests, events,
//! setting up the chip, scanning, keys and Ethernet frames.
//!
//! Adapted from Linux's `brcmfmac` (`sdio.c`, `bcdc.c`, `fwil.c`, `fweh.c`,
//! `cfg80211.c`, `common.c`):
//! Copyright (c) 2010, 2012, 2013 Broadcom Corporation
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
//! SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
//! OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
//! CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

use core::fmt::Write;
use core::ops::Range;

use super::super::sdio::{Host, Sdio};
use super::chip::{self, Backplane, Cores, CHIPCOMMON, INT_STATUS, WIDE_ACCESS};
use super::nvram;
use super::scan::{self, Network, Networks};
use super::sdpcm::{self, Frame, Sdpcm, HEADER};
use super::{Error, CHIP_CLOCK};

/// Where the BCM4354's RAM starts.
const RAM_BASE: u32 = 0x18_0000;
const SIZE: usize = 4096;
/// A BCDC request: command, length, flags and status.
const BCDC_REQUEST: usize = 16;
const ARGUMENTS: usize = HEADER + BCDC_REQUEST;
const BCDC_SET: u32 = 2;
const BCDC_ERROR: u32 = 1;
/// The first read of a frame.
const FIRST_READ: usize = 64;
const F2_BLOCK: usize = 256;
const MAX_ETHERNET: usize = 1514;
const ETHERNET_QUEUE: usize = 4;

// Function 1 registers.
const WATERMARK: u32 = 0x1_0008;
const DEVICE_CONTROL: u32 = 0x1_0009;
const FRAME_CONTROL: u32 = 0x1_000d;
const MESSAGE_BUSY_CONTROL: u32 = 0x1_001d;
const SLEEP_CONTROL: u32 = 0x1_001f;
const KEEP_AWAKE: u8 = 1;
const HT_CLOCK_REQUEST: u8 = 0x10;
const HT_CLOCK_ON: u8 = 0x80;
const FORCE_HT_CLOCK: u8 = 0x02;
// SDIO core registers and their bits.
const HOST_INT_MASK: u32 = 0x24;
const TO_CHIP_MAILBOX: u32 = 0x40;
const TO_CHIP_MAILBOX_DATA: u32 = 0x48;
const TO_HOST_MAILBOX_DATA: u32 = 0x4c;
const HOST_INTS: u32 = 0xf0 | 1 << 29;
const FRAME_WAITS: u32 = 1 << 6;
const MAILBOX: u32 = 1 << 7;
const MAILBOX_ACK: u32 = 2;
const FIRMWARE_HALTED: u32 = 0x10;
const PROTOCOL_VERSION: u32 = 4;

// Firmware commands.
const UP: u32 = 2;
const SET_INFRASTRUCTURE: u32 = 20;
const SET_SSID: u32 = 26;
const GET_VARIABLE: u32 = 262;
const SET_VARIABLE: u32 = 263;

// Events.
const DEAUTH: u32 = 5;
const DEAUTH_IND: u32 = 6;
const DISASSOC_IND: u32 = 12;
const LINK: u32 = 16;
const SCAN_RESULT: u32 = 69;
const PARTIAL: u32 = 8;
/// Those above, and join, authentication, supplicant and interface events.
const EVENTS: [u32; 10] = [
    0,
    3,
    DEAUTH,
    DEAUTH_IND,
    7,
    DISASSOC_IND,
    LINK,
    46,
    54,
    SCAN_RESULT,
];

const SCAN_ID: u16 = 0x1234;
const CREDIT_MICROS: u32 = 1_000_000;
const REPLY_MICROS: u32 = 2_500_000;
const SCAN_MICROS: u32 = 15_000_000;

/// What the caller decides.
pub struct Settings {
    /// Two letters, such as `*b"DE"`; `None` keeps the one of the NVRAM.
    pub country: Option<[u8; 2]>,
    /// `None` keeps the address of the firmware.
    pub mac: Option<[u8; 6]>,
    /// Called while waiting, at least every few seconds, to feed the watchdog.
    pub tick: fn(),
}

/// The memory of a [`Wifi`]; best a static.
pub struct Buffers {
    tx: [u8; SIZE],
    rx: [u8; SIZE],
    networks: Networks,
    /// Frames read while a request or credit wait is in progress.
    ethernet: [u8; MAX_ETHERNET * ETHERNET_QUEUE],
    ethernet_frames: [(usize, usize); ETHERNET_QUEUE],
    ethernet_head: usize,
    ethernet_count: usize,
}

impl Buffers {
    pub const fn new() -> Self {
        Self {
            tx: [0; SIZE],
            rx: [0; SIZE],
            networks: Networks::new(),
            ethernet: [0; MAX_ETHERNET * ETHERNET_QUEUE],
            ethernet_frames: [(0, 0); ETHERNET_QUEUE],
            ethernet_head: 0,
            ethernet_count: 0,
        }
    }
}

/// What one frame from the chip brought, in `rx`.
enum Received {
    /// Nothing, or an event, which has been noted.
    Nothing,
    Reply(Range<usize>),
    Ethernet(Range<usize>),
}

/// The Wi-Fi chip with its firmware running.
pub struct Wifi<'a, H> {
    chip: Backplane<H>,
    cores: Cores,
    sdpcm: Sdpcm,
    buffers: &'a mut Buffers,
    request_id: u16,
    /// Function 2 may have frames which were not read yet.
    pending: bool,
    scan_status: Option<u32>,
    connected: bool,
    mac: [u8; 6],
    tick: fn(),
}

impl<'a, H: Host> Wifi<'a, H> {
    /// Loads and starts the firmware and sets up the chip. Function 1 must be
    /// enabled, with the block sizes of functions 1 and 2 set and the crystal
    /// (ALP) clock forced on.
    pub fn boot(
        log: &mut impl Write,
        sdio: Sdio<H>,
        firmware: &[u8],
        nvram: &[u8],
        settings: &Settings,
        buffers: &'a mut Buffers,
    ) -> Result<Self, Error> {
        buffers.ethernet_head = 0;
        buffers.ethernet_count = 0;
        let mut chip = Backplane::new(sdio);
        let cores = chip::find_cores(&mut chip, log)?;
        let _ = writeln!(log, "Wi-Fi: halting the processor");
        chip::halt(&mut chip, &cores)?;
        if cores.sdio.revision >= 12 {
            let control = chip.sdio.read_byte(1, SLEEP_CONTROL)?;
            chip.sdio
                .write_byte(1, SLEEP_CONTROL, control | KEEP_AWAKE)?;
        }
        let ram = chip::ram_size(&mut chip, &cores)?;
        let _ = writeln!(log, "Wi-Fi: {} KiB of RAM at {RAM_BASE:#x}", ram >> 10);

        let settings_length = nvram::convert(nvram, &mut buffers.tx)
            .ok_or(Error::Invalid("NVRAM is empty or too long"))?;
        if firmware.len() < 4 || firmware.len() + settings_length > ram as usize {
            return Err(Error::Invalid("firmware does not fit"));
        }
        let reset_vector = [firmware[0], firmware[1], firmware[2], firmware[3]];
        let _ = writeln!(log, "Wi-Fi: loading {} bytes of firmware", firmware.len());
        let start = chip.sdio.host.micros();
        chip::load(
            &mut chip,
            RAM_BASE,
            firmware,
            &mut buffers.rx,
            settings.tick,
        )?;
        chip::load(
            &mut chip,
            RAM_BASE + ram - settings_length as u32,
            &buffers.tx[..settings_length],
            &mut buffers.rx,
            settings.tick,
        )?;
        let took = chip.sdio.host.micros().wrapping_sub(start) / 1000;
        let _ = writeln!(
            log,
            "Wi-Fi: firmware and {settings_length} bytes of NVRAM verified in {took} ms"
        );
        chip::start(&mut chip, &cores, reset_vector)?;

        let mut wifi = Self {
            chip,
            cores,
            sdpcm: Sdpcm::new(),
            buffers,
            request_id: 0,
            pending: false,
            scan_status: None,
            connected: false,
            mac: [0; 6],
            tick: settings.tick,
        };
        wifi.start_function_2(log)?;
        wifi.set_up(log, settings)?;
        Ok(wifi)
    }

    /// Waits for the fast clock of the running firmware, then for function 2.
    fn start_function_2(&mut self, log: &mut impl Write) -> Result<(), Error> {
        let _ = writeln!(log, "Wi-Fi: processor started, waiting for the HT clock");
        self.chip.sdio.write_byte(1, CHIP_CLOCK, HT_CLOCK_REQUEST)?;
        let start = self.chip.sdio.host.micros();
        let clock = loop {
            let clock = self.chip.sdio.read_byte(1, CHIP_CLOCK)?;
            if clock & HT_CLOCK_ON != 0 {
                break clock;
            }
            self.wait(start, 2_000_000, "no HT clock; the firmware did not start")?;
        };
        self.chip
            .sdio
            .write_byte(1, CHIP_CLOCK, clock | FORCE_HT_CLOCK)?;
        let sdio_core = self.cores.sdio.base;
        self.chip
            .write32(sdio_core + TO_CHIP_MAILBOX_DATA, PROTOCOL_VERSION << 16)?;
        (self.tick)();
        let _ = writeln!(log, "Wi-Fi: HT clock on, enabling function 2");
        self.chip.sdio.enable_within(2, 3_000_000)?;
        self.chip.write32(sdio_core + HOST_INT_MASK, HOST_INTS)?;
        let sdio = &mut self.chip.sdio;
        sdio.write_byte(1, WATERMARK, 0x40)?;
        let control = sdio.read_byte(1, DEVICE_CONTROL)?;
        sdio.write_byte(1, DEVICE_CONTROL, control | 0x10)?;
        sdio.write_byte(1, MESSAGE_BUSY_CONTROL, 0xc0)?;
        let _ = writeln!(log, "Wi-Fi: function 2 ready");
        Ok(())
    }

    fn set_up(&mut self, log: &mut impl Write, settings: &Settings) -> Result<(), Error> {
        // Otherwise the firmware may send several frames in one.
        let result = self.set_int("bus:txglom", 0);
        allow_refusal(log, "turning off glomming", result)?;
        let mut version = [0; 128];
        self.get("ver", &mut version)?;
        let line = version.split(|&byte| byte == 0 || byte == b'\n').next();
        let line = core::str::from_utf8(line.unwrap_or_default()).unwrap_or("?");
        let _ = writeln!(log, "Wi-Fi: {line}");
        if let Some(mac) = settings.mac {
            self.set("cur_etheraddr", &mac)?;
        }
        let mut mac = [0; 6];
        self.get("cur_etheraddr", &mut mac)?;
        self.mac = mac;
        let [a, b, c, d, e, f] = mac;
        let _ = writeln!(
            log,
            "Wi-Fi: address {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}"
        );
        if let Some([first, second]) = settings.country {
            // Name, any revision (-1), code.
            let country = [
                first, second, 0, 0, 0xff, 0xff, 0xff, 0xff, first, second, 0, 0,
            ];
            let result = self.set("country", &country);
            allow_refusal(log, "setting the country", result)?;
        }
        let mut country = [0; 12];
        self.get("country", &mut country)?;
        let code = core::str::from_utf8(&country[..2]).unwrap_or("?");
        let _ = writeln!(
            log,
            "Wi-Fi: country {code} revision {}",
            i32::from_le_bytes([country[4], country[5], country[6], country[7],])
        );
        let mut mask = [0; 18];
        for event in EVENTS {
            mask[event as usize / 8] |= 1 << (event % 8);
        }
        self.set("event_msgs", &mask)?;
        let mut supplicant = [0; 4];
        match self.get("sup_wpa", &mut supplicant) {
            Ok(()) => {
                let value = u32::from_le_bytes(supplicant);
                let _ = writeln!(
                    log,
                    "Wi-Fi: firmware has a WPA supplicant (sup_wpa {value})"
                );
            }
            Err(Error::Firmware(status)) => {
                let _ = writeln!(log, "Wi-Fi: no WPA supplicant in the firmware ({status})");
            }
            Err(error) => return Err(error),
        }
        self.command(UP, 0)?;
        self.command(SET_INFRASTRUCTURE, 1)
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether the chip is joined to a network.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Reads a firmware variable (iovar). `value` also holds its arguments, if
    /// it takes any.
    pub fn get(&mut self, name: &str, value: &mut [u8]) -> Result<(), Error> {
        let length = self.variable(name, value)?;
        let reply = self.request(GET_VARIABLE, false, length)?;
        for (to, from) in value.iter_mut().zip(&self.buffers.rx[reply]) {
            *to = *from;
        }
        Ok(())
    }

    /// Sets a firmware variable.
    pub fn set(&mut self, name: &str, value: &[u8]) -> Result<(), Error> {
        let length = self.variable(name, value)?;
        self.request(SET_VARIABLE, true, length)?;
        Ok(())
    }

    pub fn set_int(&mut self, name: &str, value: u32) -> Result<(), Error> {
        self.set(name, &value.to_le_bytes())
    }

    /// A firmware command (ioctl) with a number as its argument.
    pub fn command(&mut self, command: u32, value: u32) -> Result<(), Error> {
        self.buffers.tx[ARGUMENTS..ARGUMENTS + 4].copy_from_slice(&value.to_le_bytes());
        self.request(command, true, 4)?;
        Ok(())
    }

    /// Asks the chip to join the network of this name. Events report the
    /// outcome, and the access point then starts the WPA2 handshake.
    pub fn join(&mut self, ssid: &[u8]) -> Result<(), Error> {
        let length = ssid.len().min(32);
        let mut parameters = [0; 36];
        parameters[..4].copy_from_slice(&(length as u32).to_le_bytes());
        parameters[4..4 + length].copy_from_slice(&ssid[..length]);
        self.buffers.tx[ARGUMENTS..ARGUMENTS + 36].copy_from_slice(&parameters);
        self.request(SET_SSID, true, 36)?;
        Ok(())
    }

    /// Installs a CCMP key of the WPA2 handshake (`wsec_key`). `peer` is the
    /// access point's address for the pairwise key and `None` for a group key,
    /// `rsc` the last packet number received with the key.
    pub fn install_key(
        &mut self,
        index: u8,
        key: &[u8; 16],
        peer: Option<[u8; 6]>,
        rsc: u64,
    ) -> Result<(), Error> {
        // `struct brcmf_wsec_key_le`.
        let mut wsec = [0; 164];
        wsec[0..4].copy_from_slice(&u32::from(index).to_le_bytes());
        wsec[4..8].copy_from_slice(&16u32.to_le_bytes());
        wsec[8..24].copy_from_slice(key);
        wsec[112..116].copy_from_slice(&4u32.to_le_bytes()); // AES CCM
                                                             // The primary key is the one for sending to all.
        let flags: u32 = if peer.is_none() { 2 } else { 0 };
        wsec[116..120].copy_from_slice(&flags.to_le_bytes());
        wsec[132..136].copy_from_slice(&1u32.to_le_bytes()); // packet number set
        wsec[140..144].copy_from_slice(&((rsc >> 16) as u32).to_le_bytes());
        wsec[144..146].copy_from_slice(&(rsc as u16).to_le_bytes());
        wsec[156..162].copy_from_slice(&peer.unwrap_or_default());
        self.set("wsec_key", &wsec)
    }

    /// Scans all channels, reports each network and returns them. Takes a few
    /// seconds.
    pub fn scan(&mut self, log: &mut impl Write) -> Result<&[Network], Error> {
        // No power saving while scanning.
        self.set_int("mpc", 0)?;
        self.buffers.networks.clear();
        self.scan_status = None;
        self.set("escan", &scan::request(SCAN_ID))?;
        let _ = writeln!(log, "Wi-Fi: scanning");
        let start = self.chip.sdio.host.micros();
        let ended = loop {
            self.receive_wait()?;
            if let Some(status) = self.scan_status.take() {
                break Ok(status);
            }
            if let Err(error) = self.wait(start, SCAN_MICROS, "scan did not finish") {
                break Err(error);
            }
        };
        for network in self.buffers.networks.list() {
            let _ = writeln!(log, "Wi-Fi: {network}");
        }
        let count = self.buffers.networks.list().len();
        let _ = writeln!(log, "Wi-Fi: {count} networks");
        let status = ended?;
        if status != 0 {
            let _ = writeln!(log, "Wi-Fi: the scan ended with status {status}");
        }
        self.set_int("mpc", 1)?;
        Ok(self.buffers.networks.list())
    }

    /// Puts `name`, a zero and `value` in place, returning their length.
    fn variable(&mut self, name: &str, value: &[u8]) -> Result<usize, Error> {
        let length = name.len() + 1 + value.len();
        let out = self
            .buffers
            .tx
            .get_mut(ARGUMENTS..ARGUMENTS + length)
            .ok_or(Error::Invalid("request too long"))?;
        out[..name.len()].copy_from_slice(name.as_bytes());
        out[name.len()] = 0;
        out[name.len() + 1..].copy_from_slice(value);
        Ok(length)
    }

    /// Sends a BCDC request whose `length` bytes of arguments are in place, and
    /// returns where the reply's data is.
    fn request(&mut self, command: u32, set: bool, length: usize) -> Result<Range<usize>, Error> {
        self.request_id = self.request_id.wrapping_add(1);
        let id = u32::from(self.request_id);
        let flags = id << 16 | if set { BCDC_SET } else { 0 };
        let header = &mut self.buffers.tx[HEADER..ARGUMENTS];
        for (field, value) in header
            .chunks_exact_mut(4)
            .zip([command, length as u32, flags, 0])
        {
            field.copy_from_slice(&value.to_le_bytes());
        }
        self.send(sdpcm::CONTROL, BCDC_REQUEST + length)?;
        let start = self.chip.sdio.host.micros();
        loop {
            if let Some(reply) = self.receive_reply()? {
                let data = reply.start + BCDC_REQUEST..reply.end;
                if let Some(header) = self.buffers.rx[reply].get(..BCDC_REQUEST) {
                    let word =
                        |at: usize| u32::from_le_bytes(core::array::from_fn(|i| header[at + i]));
                    // An older reply is skipped.
                    if word(8) >> 16 == id {
                        return if word(8) & BCDC_ERROR != 0 {
                            Err(Error::Firmware(word(12) as i32))
                        } else {
                            Ok(data)
                        };
                    }
                }
            }
            self.wait(start, REPLY_MICROS, "no reply from the firmware")?;
        }
    }

    /// Feeds the watchdog, and gives up after `limit` microseconds.
    fn wait(&mut self, start: u32, limit: u32, what: &'static str) -> Result<(), Error> {
        (self.tick)();
        if self.chip.sdio.host.micros().wrapping_sub(start) > limit {
            return Err(Error::Timeout(what));
        }
        Ok(())
    }

    /// Sends the `length` bytes of payload which follow the header in `tx`, once
    /// the chip has a credit.
    fn send(&mut self, channel: u8, length: usize) -> Result<(), Error> {
        let start = self.chip.sdio.host.micros();
        while !self.sdpcm.can_send(channel) {
            // Credits arrive with received frames.
            self.receive_wait()?;
            self.wait(start, CREDIT_MICROS, "the chip gives no credit")?;
        }
        let total = self.sdpcm.send(channel, &mut self.buffers.tx, length);
        let padded = total.next_multiple_of(if total > 512 { F2_BLOCK } else { 4 });
        self.buffers.tx[total..padded].fill(0);
        self.chip.set_window(CHIPCOMMON)?;
        if let Err(error) = self
            .chip
            .sdio
            .write(2, WIDE_ACCESS, &self.buffers.tx[..padded])
        {
            self.abort(2)?;
            return Err(error.into());
        }
        Ok(())
    }

    /// Gives up a broken transfer of function 2: 1 a read, 2 a write.
    fn abort(&mut self, termination: u8) -> Result<(), Error> {
        self.chip.sdio.write_byte(0, 0x06, 2)?;
        self.chip.sdio.write_byte(1, FRAME_CONTROL, termination)?;
        Ok(())
    }

    /// Whether the chip says that frames wait; also reads its mailbox.
    fn interrupted(&mut self) -> Result<bool, Error> {
        let core = self.cores.sdio.base;
        let status = self.chip.read32(core + INT_STATUS)? & (FRAME_WAITS | MAILBOX);
        if status != 0 {
            self.chip.write32(core + INT_STATUS, status)?;
        }
        if status & MAILBOX != 0 {
            let data = self.chip.read32(core + TO_HOST_MAILBOX_DATA)?;
            self.chip.write32(core + TO_CHIP_MAILBOX, MAILBOX_ACK)?;
            if data & FIRMWARE_HALTED != 0 {
                return Err(Error::Invalid("the firmware halted"));
            }
        }
        Ok(status & FRAME_WAITS != 0)
    }

    /// The next frame of function 2 in `rx`, if one waits.
    fn read_frame(&mut self) -> Result<Option<Frame>, Error> {
        if !self.pending {
            self.pending = self.interrupted()?;
            if !self.pending {
                return Ok(None);
            }
        }
        self.chip.set_window(CHIPCOMMON)?;
        let rx = &mut self.buffers.rx;
        if let Err(error) = self
            .chip
            .sdio
            .read_fifo(2, WIDE_ACCESS, &mut rx[..FIRST_READ])
        {
            self.abort(1)?;
            return Err(error.into());
        }
        let frame = match self.sdpcm.receive(&rx[..HEADER]) {
            Ok(Some(frame)) if frame.length <= rx.len() => frame,
            Ok(None) => {
                self.pending = false;
                return Ok(None);
            }
            _ => {
                self.abort(1)?;
                return Err(Error::Invalid("broken or too long frame"));
            }
        };
        if frame.length > FIRST_READ {
            let rest = frame.length - FIRST_READ;
            let rest = rest.next_multiple_of(if rest > F2_BLOCK { F2_BLOCK } else { 4 });
            let end = (FIRST_READ + rest).min(rx.len());
            if let Err(error) = self
                .chip
                .sdio
                .read_fifo(2, WIDE_ACCESS, &mut rx[FIRST_READ..end])
            {
                self.abort(1)?;
                return Err(error.into());
            }
        }
        Ok(Some(frame))
    }

    /// Keeps a frame which arrives while another operation is waiting. Drops it
    /// if there is no room, as the network may send more than the queue holds,
    /// and the operation must not fail for that.
    fn queue_ethernet(&mut self, range: Range<usize>) {
        let length = range.len();
        if self.buffers.ethernet_count == ETHERNET_QUEUE || length > MAX_ETHERNET {
            return;
        }
        let slot = (self.buffers.ethernet_head + self.buffers.ethernet_count) % ETHERNET_QUEUE;
        let start = slot * MAX_ETHERNET;
        let buffers = &mut self.buffers;
        buffers.ethernet[start..start + length].copy_from_slice(&buffers.rx[range]);
        buffers.ethernet_frames[slot] = (start, length);
        buffers.ethernet_count += 1;
    }

    /// Reads during a wait without losing an Ethernet frame.
    fn receive_wait(&mut self) -> Result<(), Error> {
        if let Received::Ethernet(range) = self.receive_one()? {
            self.queue_ethernet(range);
        }
        Ok(())
    }

    /// Reads a reply, queueing an interleaved Ethernet frame.
    fn receive_reply(&mut self) -> Result<Option<Range<usize>>, Error> {
        match self.receive_one()? {
            Received::Reply(reply) => Ok(Some(reply)),
            Received::Ethernet(range) => {
                self.queue_ethernet(range);
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Reads at most one frame and takes note of events.
    fn receive_one(&mut self) -> Result<Received, Error> {
        let Some(frame) = self.read_frame()? else {
            return Ok(Received::Nothing);
        };
        let payload = frame.offset..frame.length;
        match frame.channel {
            sdpcm::CONTROL => Ok(Received::Reply(payload)),
            sdpcm::EVENT | sdpcm::DATA => {
                // The BCDC header ends with the data's offset in words.
                let Some(&skip) = self.buffers.rx[payload.clone()].get(3) else {
                    return Ok(Received::Nothing);
                };
                let data = payload.start + 4 + 4 * usize::from(skip)..payload.end;
                let Some(ethertype) = self
                    .buffers
                    .rx
                    .get(data.clone())
                    .and_then(|f| f.get(12..14))
                else {
                    return Ok(Received::Nothing);
                };
                if ethertype == [0x88, 0x6c] {
                    self.event(data);
                } else if frame.channel == sdpcm::DATA {
                    return Ok(Received::Ethernet(data));
                }
                Ok(Received::Nothing)
            }
            sdpcm::GLOM => Err(Error::Invalid("frames glommed, though turned off")),
            _ => Ok(Received::Nothing),
        }
    }

    /// An event: an Ethernet frame with Broadcom's header (OUI 00:10:18,
    /// subtype 1) and the event, big-endian.
    fn event(&mut self, frame: Range<usize>) {
        let frame = &self.buffers.rx[frame];
        if frame.len() < 72 || frame[19..24] != [0x00, 0x10, 0x18, 0, 1] {
            return;
        }
        let word = |at: usize| u32::from_be_bytes(core::array::from_fn(|i| frame[at + i]));
        let (link_up, code, status) = (frame[27] & 1 != 0, word(28), word(32));
        let length = word(44) as usize;
        let data = frame[72..].get(..length).unwrap_or_default();
        match code {
            SCAN_RESULT if status == PARTIAL => self.buffers.networks.add(data),
            SCAN_RESULT => self.scan_status = Some(status),
            LINK => self.connected = link_up,
            DEAUTH | DEAUTH_IND | DISASSOC_IND => self.connected = false,
            _ => {}
        }
    }
}

/// Goes on without something the firmware refuses.
fn allow_refusal(log: &mut impl Write, what: &str, result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Err(Error::Firmware(status)) => {
            let _ = writeln!(log, "Wi-Fi: {what} refused, status {status}");
            Ok(())
        }
        result => result,
    }
}

/// Ethernet frames, for the network stack. EAPOL (ethertype 0x888e) frames pass
/// like all others.
#[cfg(any(target_arch = "arm", test))]
mod ethernet {
    use mantos_core::{Ethernet, EthernetError};

    use super::*;
    use crate::usb;

    fn device(error: Error) -> EthernetError<usb::Error> {
        EthernetError::Device(match error {
            Error::Timeout(_) => usb::Error::Timeout,
            _ => usb::Error::Transfer,
        })
    }

    impl<H: Host> Ethernet for Wifi<'_, H> {
        type Error = usb::Error;

        fn receive(
            &mut self,
            buffer: &mut [u8],
        ) -> Result<Option<usize>, EthernetError<usb::Error>> {
            if self.buffers.ethernet_count != 0 {
                let slot = self.buffers.ethernet_head;
                let (start, length) = self.buffers.ethernet_frames[slot];
                // The frame leaves the queue also if the buffer is too small.
                self.buffers.ethernet_head = (slot + 1) % ETHERNET_QUEUE;
                self.buffers.ethernet_count -= 1;
                let frame = &self.buffers.ethernet[start..start + length];
                buffer
                    .get_mut(..length)
                    .ok_or(EthernetError::BufferTooSmall)?
                    .copy_from_slice(frame);
                return Ok(Some(length));
            }
            let Received::Ethernet(range) = self.receive_one().map_err(device)? else {
                return Ok(None);
            };
            let frame = &self.buffers.rx[range];
            buffer
                .get_mut(..frame.len())
                .ok_or(EthernetError::BufferTooSmall)?
                .copy_from_slice(frame);
            Ok(Some(frame.len()))
        }

        fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<usb::Error>> {
            if !(14..=MAX_ETHERNET).contains(&frame.len()) {
                return Err(EthernetError::InvalidCount);
            }
            // BCDC header: version 2, priority 0, interface 0, no offset.
            let tx = &mut self.buffers.tx[HEADER..];
            tx[..4].copy_from_slice(&[0x20, 0, 0, 0]);
            tx[4..4 + frame.len()].copy_from_slice(frame);
            self.send(sdpcm::DATA, 4 + frame.len()).map_err(device)
        }
    }
}

#[cfg(test)]
#[path = "wifi_mock.rs"]
mod mock;
