//! Measures how fast the Pi reads its SD card, at several settings, slowest
//! first. The card also starts Linux and is only read: [`command`] refuses
//! every command which is not in [`COMMANDS`], so none which writes can be sent.
//!
//! The first pass at each place is the reference; every later pass must give the
//! same data. The first failure ends the measurement.

use core::fmt::Write;

use crate::card::DiscoveredCard;
use crate::sdhost::*;

const CMD_SWITCH: u32 = 6;
const CMD_STOP: u32 = 12;
const CMD_READ_ONE: u32 = 17;
const CMD_READ_MANY: u32 = 18;
const CMD_APP: u32 = 55;
/// All that may be sent to the card. 6 is only sent after 55, as ACMD6 (bus
/// width), which the card forgets at its next reset.
pub const COMMANDS: [u32; 5] = [CMD_SWITCH, CMD_STOP, CMD_READ_ONE, CMD_READ_MANY, CMD_APP];

/// First sector read, 16 MiB into the card: the files of the boot partition.
pub const FIRST_LBA: u64 = 32768;
const SECTOR_WORDS: usize = 128;
/// Sectors of the largest measurement.
const MAX_SECTORS: usize = 512;
/// A buffer is made of blocks of 32 KiB, the largest which the kernel hands out.
const BLOCK_BYTES: usize = 32 * 1024;
#[cfg(target_arch = "arm")]
const BLOCK_ORDER: usize = mantos_core::blocks::order_for(BLOCK_BYTES);
pub const BLOCK_WORDS: usize = BLOCK_BYTES / 4;
/// The blocks each of the two buffers must have.
pub const BLOCKS: usize = MAX_SECTORS * SECTOR_WORDS / BLOCK_WORDS;
/// Sectors of one block, and of one CMD18. Every setting reads whole blocks.
const CHUNK: usize = BLOCK_WORDS / SECTOR_WORDS;
/// Limit for one command with its data. 32 KiB take 0.7 s at 400 kHz.
const TRANSFER_LIMIT_US: u32 = 2_000_000;
/// No setting starts later than this, and the watchdog gets no more refreshes.
const DEADLINE_US: u32 = 10_000_000;
const BUS_4_BIT: u32 = 1 << 2;

#[derive(Clone, Copy, PartialEq)]
enum Method {
    /// [`SdHost::read_sector`], as the module loader reads.
    Loader,
    /// CMD17 for each sector.
    Single,
    /// CMD18 and CMD12.
    Multiple,
}

#[derive(Clone, Copy)]
struct Setting {
    hz: u32,
    wide: bool,
    method: Method,
    sectors: usize,
}

const fn setting(hz: u32, wide: bool, method: Method, sectors: usize) -> Setting {
    Setting { hz, wide, method, sectors }
}

use Method::{Loader, Multiple, Single};

const SETTINGS: [Setting; 7] = [
    setting(400_000, false, Loader, 64),
    setting(400_000, false, Multiple, 64),
    setting(10_000_000, false, Loader, MAX_SECTORS),
    setting(10_000_000, false, Multiple, MAX_SECTORS),
    setting(25_000_000, false, Multiple, MAX_SECTORS),
    setting(25_000_000, true, Single, MAX_SECTORS),
    setting(25_000_000, true, Multiple, MAX_SECTORS),
];

/// What failed, and the register or value which showed it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Failure(pub &'static str, pub u32);

/// The divider of the core clock which gives at most `hz`.
fn divider(core_hz: u32, hz: u32) -> u32 {
    core_hz.div_ceil(hz).max(2).min(SDCDIV_MAX_CDIV + 2)
}

struct Bus<'a, T> {
    io: &'a mut T,
    config: u32,
}

impl<T: RegisterIo> Bus<'_, T> {
    fn read(&mut self, offset: u32) -> Result<u32, Failure> {
        self.io
            .read(register_address(offset))
            .map_err(|_| Failure("register read", offset))
    }

    fn write(&mut self, offset: u32, value: u32) -> Result<(), Failure> {
        self.io
            .write(register_address(offset), value)
            .map_err(|_| Failure("register write", offset))
    }

    fn now(&mut self) -> u32 {
        self.io.micros().unwrap_or(0)
    }

    fn check_time(&mut self, started: u32, what: &'static str) -> Result<(), Failure> {
        if self.now().wrapping_sub(started) < TRANSFER_LIMIT_US {
            Ok(())
        } else {
            Err(Failure(what, self.read(SDEDM)?))
        }
    }

    fn check_status(&mut self, what: &'static str) -> Result<(), Failure> {
        let status = self.read(SDHSTS)?;
        if status & SDHSTS_ERROR_MASK == 0 {
            Ok(())
        } else {
            Err(Failure(what, status))
        }
    }

    fn wait_command(&mut self) -> Result<u32, Failure> {
        let started = self.now();
        loop {
            let command = self.read(SDCMD)?;
            if command & SDCMD_NEW_FLAG == 0 {
                return Ok(command);
            }
            self.check_time(started, "command not taken")?;
        }
    }

    /// Sends one of [`COMMANDS`] and returns its response.
    fn command(&mut self, number: u32, argument: u32, flags: u32) -> Result<u32, Failure> {
        if !COMMANDS.contains(&number) {
            return Err(Failure("command not allowed", number));
        }
        self.wait_command()?;
        let status = self.read(SDHSTS)?;
        self.write(
            SDHSTS,
            status | SDHSTS_BUSY_IRPT | SDHSTS_BLOCK_IRPT | SDHSTS_DATA_FLAG,
        )?;
        self.write(SDARG, argument)?;
        self.write(SDCMD, SDCMD_NEW_FLAG | flags | number)?;
        if self.wait_command()? & SDCMD_FAIL_FLAG != 0 {
            let status = self.read(SDHSTS)?;
            return Err(Failure("command failed", status));
        }
        self.check_status("command status")?;
        if flags & SDCMD_BUSYWAIT != 0 {
            let started = self.now();
            while self.read(SDHSTS)? & SDHSTS_BUSY_IRPT == 0 {
                self.check_time(started, "card stays busy")?;
            }
            self.write(SDHSTS, SDHSTS_BUSY_IRPT)?;
        }
        let response = self.read(SDRSP0)?;
        if response & R1_ERROR_MASK != 0 {
            return Err(Failure("card refused", response));
        }
        Ok(response)
    }

    /// One command which gives `blocks` blocks of `length` bytes.
    fn data(
        &mut self,
        number: u32,
        argument: u32,
        length: u32,
        blocks: u32,
        output: &mut [u32],
    ) -> Result<(), Failure> {
        let edm = self.read(SDEDM)? & SDEDM_FSM_MASK;
        if edm != SDEDM_FSM_IDENTMODE && edm != SDEDM_FSM_DATAMODE {
            return Err(Failure("controller busy", edm));
        }
        self.write(
            SDHCFG,
            self.config | SDHCFG_DATA_IRPT_EN | SDHCFG_BUSY_IRPT_EN,
        )?;
        self.write(SDHBCT, length)?;
        self.write(SDHBLC, blocks)?;
        self.command(number, argument, SDCMD_READ_CMD)?;

        let started = self.now();
        let mut done = 0;
        while done < output.len() {
            let available = (self.read(SDEDM)? >> 4 & SDEDM_THRESHOLD_MASK) as usize;
            let rest = output.len() - done;
            if available < rest.min(8) {
                self.check_status("data status")?;
                self.check_time(started, "no data")?;
                continue;
            }
            for word in &mut output[done..done + available.min(rest)] {
                *word = self.read(SDDATA)?;
            }
            done += available.min(rest);
        }
        self.check_status("data end status")?;
        if number == CMD_READ_MANY {
            self.command(CMD_STOP, 0, SDCMD_BUSYWAIT)?;
        }
        let started = self.now();
        loop {
            let edm = self.read(SDEDM)?;
            match edm & SDEDM_FSM_MASK {
                SDEDM_FSM_IDENTMODE | SDEDM_FSM_DATAMODE => break,
                SDEDM_FSM_READWAIT => {
                    self.write(SDEDM, edm | SDEDM_FORCE_DATA_MODE)?;
                    break;
                }
                _ => self.check_time(started, "transfer does not end")?,
            }
        }
        self.write(SDHCFG, self.config)
    }

    /// ACMD6, then the controller follows.
    fn four_bits(&mut self, rca: u16) -> Result<(), Failure> {
        self.command(CMD_APP, u32::from(rca) << 16, 0)?;
        self.command(CMD_SWITCH, 2, 0)?;
        self.config |= BUS_4_BIT;
        self.write(SDHCFG, self.config)
    }
}

fn crc32(words: impl Iterator<Item = u32>) -> u32 {
    let mut crc = !0u32;
    for byte in words.flat_map(u32::to_le_bytes) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Fills the blocks of `output` from [`FIRST_LBA`] on.
fn pass<T: RegisterIo>(
    host: &mut SdHost<T>,
    card: &DiscoveredCard,
    config: u32,
    method: Method,
    output: &mut [&mut [u32]],
) -> Result<(), Failure> {
    let size = if method == Multiple { CHUNK } else { 1 };
    let chunks = output
        .iter_mut()
        .flat_map(|block| block.chunks_mut(size * SECTOR_WORDS));
    for (number, chunk) in chunks.enumerate() {
        let lba = FIRST_LBA + (number * size) as u64;
        if method == Loader {
            let mut sector = [0u8; SECTOR_SIZE];
            host.read_sector(lba, &mut sector)
                .map_err(|_| Failure("loader read", lba as u32))?;
            for (word, bytes) in chunk.iter_mut().zip(sector.chunks_exact(4)) {
                *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            }
        } else {
            let argument = card
                .sector_argument(lba)
                .map_err(|_| Failure("sector outside the card", lba as u32))?;
            let command = if method == Multiple { CMD_READ_MANY } else { CMD_READ_ONE };
            let blocks = (chunk.len() / SECTOR_WORDS) as u32;
            Bus { io: host.io_mut(), config }.data(
                command,
                argument,
                SECTOR_SIZE as u32,
                blocks,
                chunk,
            )?;
        }
    }
    Ok(())
}

/// Runs the settings on an initialized host whose card is selected. Each one
/// reads twice. `progress` is called after each setting whose data was right.
/// Returns `true` if all settings passed.
pub fn measure<T: RegisterIo>(
    host: &mut SdHost<T>,
    card: &DiscoveredCard,
    core_hz: u32,
    reference: &mut [&mut [u32]],
    work: &mut [&mut [u32]],
    mut progress: impl FnMut(),
    log: &mut impl Write,
) -> bool {
    assert!(reference.len() == BLOCKS && work.len() == BLOCKS);
    assert!(reference.iter().chain(work.iter()).all(|block| block.len() == BLOCK_WORDS));
    let started = host.io_mut().micros().unwrap_or(0);
    let mut config = SDHCFG_WIDE_INT_BUS | SDHCFG_SLOW_CARD;
    // Blocks of the reference which hold data.
    let (mut wide, mut known) = (false, 0);
    let mut passed = 0;
    for setting in SETTINGS {
        let now = host.io_mut().micros().unwrap_or(0);
        if now.wrapping_sub(started) >= DEADLINE_US {
            let _ = writeln!(log, "sdspeed: time is over");
            break;
        }
        let divider = divider(core_hz, setting.hz);
        let bits = if setting.wide { 4 } else { 1 };
        let method = match setting.method {
            Loader => "CMD17 loader",
            Single => "CMD17",
            Multiple => "CMD18",
        };
        let _ = write!(
            log,
            "sdspeed: {} kHz {bits} bit {method}, {} KiB:",
            core_hz / divider / 1000,
            setting.sectors / 2,
        );
        let words = setting.sectors * SECTOR_WORDS;
        let blocks = setting.sectors / CHUNK;
        let result = (|| {
            let mut bus = Bus { io: host.io_mut(), config };
            if setting.wide && !wide {
                bus.four_bits(card.rca)?;
                config = bus.config;
                wide = true;
            }
            host.set_clock_divider(divider - 2)
                .map_err(|_| Failure("clock", divider))?;
            let mut times = [0; 2];
            for time in &mut times {
                for block in &mut work[..blocks] {
                    block.fill(0);
                }
                let before = host.io_mut().micros().unwrap_or(0);
                pass(host, card, config, setting.method, &mut work[..blocks])?;
                *time = host.io_mut().micros().unwrap_or(0).wrapping_sub(before);
                let seen = known.min(blocks) * BLOCK_WORDS;
                let differs = |&at: &usize| {
                    work[at / BLOCK_WORDS][at % BLOCK_WORDS]
                        != reference[at / BLOCK_WORDS][at % BLOCK_WORDS]
                };
                if let Some(at) = (0..seen).find(differs) {
                    return Err(Failure("data differs at word", at as u32));
                }
                while known < blocks {
                    reference[known].copy_from_slice(work[known]);
                    known += 1;
                }
            }
            Ok(times)
        })();
        match result {
            Ok([first, second]) => {
                let rate = words as u64 * 4000 / u64::from(first.max(second).max(1));
                let _ = writeln!(log, " {first} us, {second} us, {rate} KB/s, same data");
                passed += 1;
                progress();
            }
            Err(Failure(what, value)) => {
                let _ = writeln!(log, " {what} {value:#x}; stopped");
                // A card which still sends is stopped. Its reset ends that too.
                let _ = Bus { io: host.io_mut(), config }.command(CMD_STOP, 0, SDCMD_BUSYWAIT);
                break;
            }
        }
    }
    let used = || reference[..known].iter().flat_map(|block| block.iter().copied());
    let _ = writeln!(
        log,
        "sdspeed: done, {passed}/{} settings, {} KiB from sector {FIRST_LBA}, crc32 {:08x}, {} words not zero",
        SETTINGS.len(),
        known * BLOCK_BYTES / 1024,
        crc32(used()),
        used().filter(|&word| word != 0).count(),
    );
    passed == SETTINGS.len()
}

/// The card of the Pi, its core clock and its memory.
#[cfg(target_arch = "arm")]
pub mod pi {
    use core::ptr::{addr_of_mut, write_volatile};

    use crate::{
        board, card::DiscoveredCard, console, memory,
        mmio::Mmio,
        native_card::{self, native_log_feed_watchdog},
        sdhost::SdHost,
    };

    /// Assumed if the firmware does not tell: the highest the Pi 1 uses, so
    /// that the card never gets a faster clock than intended.
    const HIGHEST_CORE_HZ: u32 = 400_000_000;

    pub struct Card {
        host: SdHost<Mmio>,
        card: DiscoveredCard,
        core_hz: u32,
    }

    /// The clock which the SD host divides.
    unsafe fn core_clock() -> u32 {
        const CLOCK_RATE: u32 = 0x0003_0002;
        const CORE: u32 = 4;
        let rate = board::mailbox_bus().and_then(|bus| {
            board::property(CLOCK_RATE, [CORE, 0], bus, 1_000_000).0.ok()
        });
        match rate {
            Some([CORE, hz]) if (100_000_000..=600_000_000).contains(&hz) => {
                let _ = core::fmt::Write::write_fmt(
                    &mut console::Console,
                    format_args!("sdspeed: core clock {hz} Hz\n"),
                );
                hz
            }
            _ => {
                console::write(b"sdspeed: core clock unknown, taking 400 MHz\n");
                HIGHEST_CORE_HZ
            }
        }
    }

    /// Finds the card.
    ///
    /// # Safety
    /// As for [`native_card::initialize`].
    pub unsafe fn find(dtb: usize) -> Option<Card> {
        let core_hz = core_clock();
        let found = native_card::initialize(dtb, memory::MEMORY_START as u64);
        board::drain();
        match found {
            Ok((host, card)) => Some(Card { host, card, core_hz }),
            Err(_) => {
                console::write(b"sdspeed: no card\n");
                None
            }
        }
    }

    fn feed() {
        // SAFETY: Only the boot thread runs.
        unsafe {
            native_log_feed_watchdog();
            write_volatile(addr_of_mut!(native_card::NATIVE_LOG_LAST_FEED), board::now());
            board::drain();
        }
    }

    /// Memory for one buffer. It is not given back: this happens once.
    unsafe fn buffer() -> Option<[&'static mut [u32]; super::BLOCKS]> {
        let mut blocks: [&'static mut [u32]; super::BLOCKS] = Default::default();
        for place in &mut blocks {
            let block = memory::allocate_block(super::BLOCK_ORDER)?.cast::<u32>();
            block.write_bytes(0, super::BLOCK_WORDS);
            *place = core::slice::from_raw_parts_mut(block, super::BLOCK_WORDS);
        }
        Some(blocks)
    }

    /// Measures and reports to the kernel log.
    ///
    /// # Safety
    /// Call once at boot, after [`memory::initialize`], before interrupts and
    /// threads.
    pub unsafe fn run(card: Option<Card>) {
        if let Some(mut found) = card {
            if let (Some(mut reference), Some(mut work)) = (buffer(), buffer()) {
                board::drain();
                super::measure(
                    &mut found.host,
                    &found.card,
                    found.core_hz,
                    &mut reference,
                    &mut work,
                    feed,
                    &mut console::Console,
                );
                board::drain();
            } else {
                console::write(b"sdspeed: no memory for the buffers\n");
            }
        }
        // The measurement is over, once: the rest of the boot gets its full time.
        feed();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::card::{Csd, CsdV2};
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    /// A controller and card which give each word the number of its place.
    #[derive(Default)]
    struct Fake {
        registers: [u32; 24],
        left: usize,
        next: u32,
        sent: Vec<u32>,
        now: u32,
        /// Spoils the data of reads after this many commands.
        spoil_after: Option<usize>,
    }

    impl RegisterIo for Fake {
        fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
            let offset = address - register_address(0);
            Ok(match offset {
                SDEDM => SDEDM_FSM_DATAMODE | (self.left.min(16) as u32) << 4,
                SDHSTS => SDHSTS_BUSY_IRPT,
                SDDATA => {
                    self.left -= 1;
                    let word = self.next;
                    self.next += 1;
                    if self.spoil_after.is_some_and(|after| self.sent.len() > after) {
                        !word
                    } else {
                        word
                    }
                }
                _ => self.registers[offset as usize / 4],
            })
        }

        fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
            let offset = address - register_address(0);
            self.registers[offset as usize / 4] = value;
            if offset == SDCMD && value & SDCMD_NEW_FLAG != 0 {
                self.registers[offset as usize / 4] = value & !SDCMD_NEW_FLAG;
                let number = value & SDCMD_CMD_MASK;
                self.sent.push(number);
                if value & SDCMD_READ_CMD != 0 {
                    let words = self.registers[SDHBCT as usize / 4] / 4
                        * self.registers[SDHBLC as usize / 4];
                    self.left = words as usize;
                    let lba = self.registers[SDARG as usize / 4];
                    self.next = (lba - FIRST_LBA as u32) * SECTOR_WORDS as u32;
                }
            }
            Ok(())
        }

        fn micros(&mut self) -> Option<u32> {
            self.now += 1;
            Some(self.now / 64)
        }
    }

    fn run(spoil_after: Option<usize>) -> (bool, String, Vec<u32>, usize) {
        let mut host = SdHost::new(
            Fake { spoil_after, ..Fake::default() },
            1 << 20,
            true,
            usize::MAX,
        );
        host.initialize().unwrap();
        let card = DiscoveredCard {
            cid: [0; 4],
            rca: 7,
            ocr: 0,
            csd: Csd::V2(CsdV2 {
                c_size: 1023,
                capacity_bytes: 512 << 20,
                sector_count: 1 << 20,
            }),
        };
        let mut memory = vec![0; 2 * BLOCKS * BLOCK_WORDS];
        let mut blocks: Vec<&mut [u32]> = memory.chunks_mut(BLOCK_WORDS).collect();
        let (reference, work) = blocks.split_at_mut(BLOCKS);
        let (mut log, mut refreshed) = (String::new(), 0);
        let passed = measure(
            &mut host,
            &card,
            250_000_000,
            reference,
            work,
            || refreshed += 1,
            &mut log,
        );
        (passed, log, host.into_io().sent, refreshed)
    }

    #[test]
    fn all_settings_read_the_same_data_and_send_only_reading_commands() {
        let (passed, log, sent, refreshed) = run(None);
        assert!(passed, "{log}");
        assert_eq!(refreshed, SETTINGS.len());
        assert!(sent.iter().all(|number| COMMANDS.contains(number)), "{sent:?}");
        assert!(log.contains("25000 kHz 4 bit CMD18, 256 KiB"), "{log}");
        let expected: Vec<u32> = (0..(BLOCKS * BLOCK_WORDS) as u32).collect();
        let crc = crc32(expected.into_iter());
        assert!(log.contains(&std::format!("256 KiB from sector 32768, crc32 {crc:08x}")), "{log}");
    }

    #[test]
    fn different_data_ends_the_measurement() {
        let (passed, log, _, refreshed) = run(Some(100));
        assert!(!passed && log.contains("data differs"), "{log}");
        assert!(refreshed < SETTINGS.len());
    }

    #[test]
    fn the_clock_is_never_faster_than_asked() {
        for core in [250_000_000, 333_000_000, 400_000_000] {
            for hz in [400_000, 10_000_000, 25_000_000] {
                assert!(core / divider(core, hz) <= hz);
            }
        }
    }
}
