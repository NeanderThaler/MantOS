//! Measures how fast the Pi reads its SD card, at several settings, slowest
//! first. The card also starts Linux and is only read: [`command`] refuses
//! every command which is not in [`COMMANDS`], so none which writes can be sent.
//!
//! The first pass at each place is the reference; every later pass must give the
//! same data. The first failure ends the measurement.

use core::fmt::Write;

use crate::card::DiscoveredCard;
use crate::sdhost::*;

const APP: u32 = crate::card::CMD55 as u32;
/// All that is sent to the card. 6 is only sent after 55, as ACMD6 (bus
/// width), which the card forgets at its next reset.
pub const COMMANDS: [u32; 5] = [CMD6, CMD12, CMD17, CMD18, APP];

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
/// No setting starts later than this, and the watchdog gets no more refreshes.
const DEADLINE_US: u32 = 10_000_000;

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
    method: Method,
    output: &mut [&mut [u32]],
) -> Result<(), Failure> {
    let size = if method == Multiple { CHUNK } else { 1 };
    let chunks = output
        .iter_mut()
        .flat_map(|block| block.chunks_mut(size * SECTOR_WORDS));
    for (number, chunk) in chunks.enumerate() {
        let lba = FIRST_LBA + (number * size) as u64;
        // SAFETY: Any bytes make words, and the words are borrowed as long.
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(chunk.as_mut_ptr().cast::<u8>(), chunk.len() * 4)
        };
        match method {
            Loader => host.read_sector(lba, bytes),
            Single => host.read_command(CMD17, lba, bytes),
            Multiple => host.read_command(CMD18, lba, bytes),
        }
        .map_err(|_| Failure("read failed at sector", lba as u32))?;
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
    // Blocks of the reference which hold data.
    let (mut wide, mut known) = (false, 0);
    let mut passed = 0;
    for setting in SETTINGS {
        let now = host.io_mut().micros().unwrap_or(0);
        if now.wrapping_sub(started) >= DEADLINE_US {
            let _ = writeln!(log, "sdspeed: time is over");
            break;
        }
        let divider = clock_divider(core_hz, setting.hz);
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
            if setting.wide && !wide {
                host.set_bus_width(card.rca, true)
                    .map_err(|_| Failure("four data lines refused by card", card.rca.into()))?;
                wide = true;
            }
            host.set_clock(core_hz, setting.hz)
                .map_err(|_| Failure("clock", divider))?;
            let mut times = [0; 2];
            for time in &mut times {
                for block in &mut work[..blocks] {
                    block.fill(0);
                }
                let before = host.io_mut().micros().unwrap_or(0);
                pass(host, setting.method, &mut work[..blocks])?;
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
                host.stop();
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

    pub struct Card {
        host: SdHost<Mmio>,
        card: DiscoveredCard,
        core_hz: u32,
    }

    /// Finds the card.
    ///
    /// # Safety
    /// As for [`native_card::initialize`].
    pub unsafe fn find(dtb: usize) -> Option<Card> {
        let core_hz = native_card::core_clock();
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
    use mantos_core::block::BlockDevice;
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
        /// The card refuses every CMD18.
        refuses_runs: bool,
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
                let failed = self.refuses_runs && value & SDCMD_CMD_MASK == CMD18;
                self.registers[offset as usize / 4] =
                    value & !SDCMD_NEW_FLAG | if failed { SDCMD_FAIL_FLAG } else { 0 };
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

    /// Reads 100 sectors with fast reads; returns the commands and why they
    /// were given up.
    fn read_fast(refuses_runs: bool) -> (Vec<u32>, Option<SdHostError>) {
        let fake = Fake { refuses_runs, ..Fake::default() };
        let mut host = SdHost::new(fake, 1 << 20, true, usize::MAX);
        host.initialize().unwrap();
        host.use_fast_reads(7, 250_000_000).unwrap();
        let mut data = vec![0; 100 * SECTOR_SIZE];
        host.read_sectors(FIRST_LBA, &mut data).unwrap();
        for (number, word) in data.chunks_exact(4).enumerate() {
            assert_eq!(word, (number as u32).to_le_bytes());
        }
        let fallback = host.fallback();
        (host.into_io().sent, fallback)
    }

    #[test]
    fn a_long_read_is_split_into_runs_with_four_data_lines() {
        let (sent, fallback) = read_fast(false);
        assert_eq!(sent, [APP, CMD6, CMD18, CMD12, CMD18, CMD12]);
        assert_eq!(fallback, None);
    }

    #[test]
    fn a_refused_run_is_read_sector_by_sector() {
        let (sent, fallback) = read_fast(true);
        // Stop, back to one data line, then CMD17 for all of it.
        assert_eq!(sent[..6], [APP, CMD6, CMD18, CMD12, APP, CMD6]);
        assert_eq!(sent[6..], [CMD17; 100]);
        assert!(fallback.is_some());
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
                assert!(core / clock_divider(core, hz) <= hz);
            }
        }
    }
}
