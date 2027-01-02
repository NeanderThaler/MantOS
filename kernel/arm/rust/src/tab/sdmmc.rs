//! The microSD card slot: the SD memory card protocol, on the controller of
//! [`dwmmc`].
//!
//! Nothing is expected from the bootloader: the driver sets the pins and
//! switches the card off and on with GPY2[0] ("TF_EN" in Samsung's kernel). The
//! card identifies itself at 400 kHz and then runs with four data lines at up
//! to 25 MHz from the MPLL. Without a running MPLL, and after a transfer which
//! failed, it runs at 12 MHz from the crystal.
//!
//! [`SdCard::init`] does not touch the PMIC. The slot also has two of its
//! regulators, and Samsung's kernel switches the one of the signal lines off
//! when it shuts down: call [`enable_card_rails`] first.

#[path = "sd_dwmmc.rs"]
pub mod dwmmc;

use self::dwmmc::{update, Data, DwMmc, MmcError, Response, Slot};
use super::i2c::{self, pmic_update, I2c};
use super::{Mmio, Registers};
use crate::block::{validate_sectors, BlockDevice, BlockError, Sector, SECTOR_SIZE};

const GPIO_BASE: usize = 0x1340_0000;
const MAX_READ_SECTORS: usize = 128;
/// The clock for data: the most a card takes without a switch to high speed.
const DATA_HZ: u32 = 25_000_000;

/// PMIC registers and the values which switch on, at 2.8 V, LDO13 (the card's
/// signal lines) and LDO19 (its supply in the mainline device tree).
const PMIC_CARD_RAILS: [(u8, u8); 2] = [(0x49, 0xe8), (0x4f, 0xe8)];

/// Switches on the PMIC's two regulators of the slot.
pub fn enable_card_rails<I: I2c>(pmic: &mut I) -> Result<(), i2c::Error> {
    for (register, value) in PMIC_CARD_RAILS {
        pmic_update(pmic, register, |_| value)?;
    }
    Ok(())
}

/// Switches LDO19 off. A card which Linux left signaling at 1.8 V only returns
/// to 3.3 V without its supply.
pub fn disable_card_supply<I: I2c>(pmic: &mut I) -> Result<(), i2c::Error> {
    pmic_update(pmic, PMIC_CARD_RAILS[1].0, |old| old & 0x3f)?;
    Ok(())
}

/// The registers of LDO13 and LDO19, for messages.
pub fn card_rails<I: I2c>(pmic: &mut I) -> Result<[u8; 2], i2c::Error> {
    let mut values = [0; 2];
    for ((register, _), value) in PMIC_CARD_RAILS.iter().zip(&mut values) {
        pmic.transfer(i2c::PMIC_ADDRESS, &[*register], core::slice::from_mut(value))?;
    }
    Ok(values)
}

// GPIO banks: configuration, then data, pull and drive strength.
const GPX2: usize = 0x0_0c40;
const GPC2: usize = 0x1_0040;
const GPY2: usize = 0x1_0100;
const CON: usize = 0x0;
const DAT: usize = 0x4;
const PUD: usize = 0x8;
const DRV: usize = 0xc;
/// GPC2 pins 0 (CLK), 1 (CMD) and 3 to 6 (data): their 4-bit and 2-bit fields.
const PINS_4: u32 = 0x0fff_f0ff;
const PINS_2: u32 = 0x3fcf;
const PINS_FUNCTION_SD: u32 = 0x0222_2022;
const PINS_PULL_DOWN: u32 = 0x1545;
/// All but the clock.
const PINS_PULL_UP: u32 = 0x3fcc;

/// Error bits of the card status, including "card is locked".
const CARD_ERRORS: u32 = 0xfff9_8008;
/// CMD12 may report OUT_OF_RANGE when a run ends at the last sector.
const STOP_ERRORS: u32 = CARD_ERRORS & !(1 << 31);
/// Ready for data, in the transfer state.
const CARD_READY: u32 = 1 << 8 | 4 << 9;
const CARD_STATE: u32 = 1 << 8 | 0xf << 9;
/// Error bits of the response to CMD3.
const R6_ERRORS: u32 = 0xe000;
const CHECK_PATTERN: u32 = 0x1aa;
const OCR_VOLTAGES: u32 = 0x00ff_8000;
/// The host supports block addresses; the card uses them.
const OCR_BLOCK_ADDRESSING: u32 = 1 << 30;
const OCR_READY: u32 = 1 << 31;

// Microseconds.
const POWER_UP_TIMEOUT: u32 = 1_000_000;
const PROGRAMMING_TIMEOUT: u32 = 1_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdError {
    NoCard,
    /// The controller or the transfer failed.
    Controller(MmcError),
    /// The card reported an error in its status.
    Card {
        command: u8,
        status: u32,
    },
    /// The card did not finish powering up (ACMD41).
    PowerUpTimeout,
    /// The card did not return to the transfer state after a write.
    ProgrammingTimeout,
    /// A card which this driver cannot handle.
    Unsupported,
    /// The sector is beyond the card, or the card is not initialized.
    OutOfRange,
}

impl From<MmcError> for SdError {
    fn from(error: MmcError) -> Self {
        match error {
            MmcError::Response { command, response } => SdError::Card {
                command,
                status: response,
            },
            error => SdError::Controller(error),
        }
    }
}

/// The last read or write which failed, for messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Failure {
    pub command: u8,
    pub lba: u64,
    pub error: SdError,
    /// [`DwMmc::state`] before the transfer was ended.
    pub state: [u32; 4],
    /// Failures so far, this one included.
    pub count: u32,
}

/// What the card said about itself.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Identity {
    /// Lowest bits first.
    pub cid: [u32; 4],
    pub ocr: u32,
    pub clock_hz: u32,
}

/// The card in the slot. It can only be read; see [`SdCard::allow_writes`].
pub struct SdCard<R, C> {
    mmc: DwMmc<R, C>,
    gpio: R,
    /// Zero until [`SdCard::init`] succeeded.
    sectors: u64,
    block_addressing: bool,
    /// The card's relative address, in bits 31:16.
    rca: u32,
    identity: Identity,
    failure: Option<Failure>,
}

impl<C: FnMut() -> u32> SdCard<Mmio, C> {
    /// Touches nothing. `now` counts microseconds and may wrap.
    ///
    /// # Safety
    /// The device registers must be mapped at their physical addresses, and
    /// nothing else may use the slot's controller, pins or clock fields.
    pub unsafe fn new(now: C) -> Self {
        // SAFETY: Promised by the caller.
        let (mmc, gpio) = unsafe { (DwMmc::new(Slot::MicroSd, now), Mmio::new(GPIO_BASE)) };
        Self::with(mmc, gpio)
    }
}

impl<R: Registers, C: FnMut() -> u32> SdCard<R, C> {
    fn with(mmc: DwMmc<R, C>, gpio: R) -> Self {
        Self {
            mmc,
            gpio,
            sectors: 0,
            block_addressing: false,
            rca: 0,
            identity: Identity::default(),
            failure: None,
        }
    }

    pub fn identity(&self) -> Identity {
        self.identity
    }

    pub fn failure(&self) -> Option<Failure> {
        self.failure
    }

    /// [`DwMmc::state`], after a failed [`SdCard::init`].
    pub fn controller_state(&self) -> [u32; 4] {
        self.mmc.state()
    }

    /// Releases the lines and switches the card off with GPY2[0]. Switch its
    /// supply off after this, not before, or the lines feed the card.
    pub fn power_off(&mut self) {
        let gpio = &mut self.gpio;
        update(gpio, GPC2 + CON, PINS_4, 0);
        update(gpio, GPC2 + PUD, PINS_2, PINS_PULL_DOWN);
        update(gpio, GPY2 + DAT, 1, 0);
        update(gpio, GPY2 + CON, 0xf, 1);
        update(gpio, GPY2 + PUD, 3, 0);
        gpio.sync();
    }

    /// Reads the card detect switch, GPX2[4], which a card pulls low.
    pub fn card_present(&mut self) -> bool {
        update(&mut self.gpio, GPX2 + CON, 0xf << 16, 0);
        update(&mut self.gpio, GPX2 + PUD, 3 << 8, 0);
        self.gpio.sync();
        self.mmc.delay(10);
        self.gpio.read(GPX2 + DAT) & 1 << 4 == 0
    }

    /// Powers the card up and identifies it. May be called again, for instance
    /// after an error or for another card.
    pub fn init(&mut self) -> Result<(), SdError> {
        self.sectors = 0;
        if !self.card_present() {
            return Err(SdError::NoCard);
        }
        self.power_cycle();
        self.mmc.reset()?;
        self.mmc.set_clock(400_000)?;
        self.mmc.delay(1000);

        self.mmc.command(0, 0, Response::None)?;
        let version_2 = match self.mmc.command(8, CHECK_PATTERN, Response::Short) {
            Ok(echo) if echo & 0xfff == CHECK_PATTERN => true,
            Ok(_) => return Err(SdError::Unsupported),
            // A card of version 1 does not know CMD8.
            Err(error) if error.is_no_response() => false,
            Err(error) => return Err(error.into()),
        };
        let ocr = self.power_up(version_2)?;
        self.mmc.command(2, 0, Response::Long)?;
        self.identity.cid = self.mmc.long_response();
        self.identity.ocr = ocr;
        let response = self.mmc.command(3, 0, Response::Short)?;
        if response & R6_ERRORS != 0 {
            return Err(SdError::Card {
                command: 3,
                status: response,
            });
        }
        self.rca = response & 0xffff_0000;
        self.mmc.command(9, self.rca, Response::Long)?;
        let sectors = csd_sectors(self.mmc.long_response()).ok_or(SdError::Unsupported)?;
        self.checked(7, self.rca)?;
        // ACMD6: four data lines.
        self.checked(55, self.rca)?;
        self.checked(6, 2)?;
        self.mmc.use_four_lines();
        self.block_addressing = ocr & OCR_BLOCK_ADDRESSING != 0;
        if !self.block_addressing {
            self.checked(16, SECTOR_SIZE as u32)?;
        }
        self.identity.clock_hz = self.mmc.set_fast_clock(DATA_HZ)?;
        self.sectors = sectors;
        Ok(())
    }

    /// Reads one sector (CMD17). `buffer` is unchanged on every error.
    pub fn read_block(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), SdError> {
        let mut data = [0; SECTOR_SIZE];
        self.transfer(17, lba, Data::Read(&mut data))?;
        *buffer = data;
        Ok(())
    }

    /// Gives up the read-only guarantee.
    pub fn allow_writes(self) -> WritableSdCard<R, C> {
        WritableSdCard(self)
    }

    /// CMD24, then waits until the card has stored the data.
    fn write_block(&mut self, lba: u64, buffer: &Sector) -> Result<(), SdError> {
        self.transfer(24, lba, Data::Write(buffer))?;
        let start = self.mmc.micros();
        loop {
            let late = self.mmc.micros().wrapping_sub(start) >= PROGRAMMING_TIMEOUT;
            // Waits while the card is busy, then asks for the outcome.
            if self.checked(13, self.rca)? & CARD_STATE == CARD_READY {
                return Ok(());
            }
            if late {
                return Err(SdError::ProgrammingTimeout);
            }
            self.mmc.delay(100);
        }
    }

    fn transfer(&mut self, command: u8, lba: u64, data: Data<'_>) -> Result<(), SdError> {
        if lba >= self.sectors {
            return Err(SdError::OutOfRange);
        }
        let unit = if self.block_addressing {
            1
        } else {
            SECTOR_SIZE as u64
        };
        let address = u32::try_from(lba * unit).map_err(|_| SdError::OutOfRange)?;
        let result = self
            .mmc
            .transfer(command, address, SECTOR_SIZE, data, |status| {
                status & CARD_ERRORS == 0
            });
        self.finish_transfer(command, lba, result)
    }

    fn finish_transfer(
        &mut self,
        command: u8,
        lba: u64,
        result: Result<u32, MmcError>,
    ) -> Result<(), SdError> {
        if let Err(error) = result {
            self.failure = Some(Failure {
                command,
                lba,
                error: error.into(),
                state: self.mmc.state(),
                count: self.failure.map_or(1, |failure| failure.count + 1),
            });
            // End the transfer, so that the next one can work. CMD13 takes the
            // "illegal command" which CMD12 may have left behind.
            let _ = self.mmc.abort(12, 0, Response::Short);
            let _ = self.mmc.command(13, self.rca, Response::Short);
            // A transfer which fails at the fast clock is not tried with it
            // again: the card stays on the crystal until it is initialized anew.
            let refused = matches!(error, MmcError::Response { .. });
            if !refused && self.identity.clock_hz > dwmmc::INPUT_HZ {
                if let Ok(hz) = self.mmc.set_crystal_clock(DATA_HZ) {
                    self.identity.clock_hz = hz;
                }
            }
        }
        result?;
        Ok(())
    }

    fn read_run(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), SdError> {
        self.transfer(18, lba, Data::Read(buffer))?;
        let result = self.mmc.abort(12, 0, Response::Short).and_then(|status| {
            if status & STOP_ERRORS == 0 {
                Ok(status)
            } else {
                Err(MmcError::Response {
                    command: 12,
                    response: status,
                })
            }
        });
        self.finish_transfer(12, lba, result)
    }

    /// A command which the card answers with its status.
    fn checked(&mut self, command: u8, argument: u32) -> Result<u32, SdError> {
        let status = self.mmc.command(command, argument, Response::Short)?;
        if status & CARD_ERRORS != 0 {
            return Err(SdError::Card { command, status });
        }
        Ok(status)
    }

    /// Repeats ACMD41 until the card is ready and returns its OCR.
    fn power_up(&mut self, version_2: bool) -> Result<u32, SdError> {
        let argument = OCR_VOLTAGES | if version_2 { OCR_BLOCK_ADDRESSING } else { 0 };
        let start = self.mmc.micros();
        loop {
            let late = self.mmc.micros().wrapping_sub(start) >= POWER_UP_TIMEOUT;
            // Its status may still report the CMD8 of a version 1 card.
            self.mmc.command(55, 0, Response::Short)?;
            let ocr = self.mmc.command(41, argument, Response::Unchecked)?;
            if ocr & OCR_READY != 0 {
                return Ok(ocr);
            }
            if late {
                return Err(SdError::PowerUpTimeout);
            }
            self.mmc.delay(1000);
        }
    }

    fn power_cycle(&mut self) {
        let gpio = &mut self.gpio;
        // The pins must not feed the card while it is off.
        update(gpio, GPC2 + CON, PINS_4, 0);
        update(gpio, GPC2 + PUD, PINS_2, PINS_PULL_DOWN);
        update(gpio, GPY2 + DAT, 1, 0);
        update(gpio, GPY2 + CON, 0xf, 1);
        update(gpio, GPY2 + PUD, 3, 0);
        gpio.sync();
        self.mmc.delay(30_000);
        update(&mut self.gpio, GPY2 + DAT, 1, 1);
        self.gpio.sync();
        self.mmc.delay(10_000);
        let gpio = &mut self.gpio;
        update(gpio, GPC2 + DRV, PINS_2, PINS_2);
        update(gpio, GPC2 + PUD, PINS_2, PINS_PULL_UP);
        update(gpio, GPC2 + CON, PINS_4, PINS_FUNCTION_SD);
        gpio.sync();
    }
}

impl<R: Registers, C: FnMut() -> u32> BlockDevice for SdCard<R, C> {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_block(lba, buffer)
            .map_err(|_| BlockError::ReadFailed)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        if count == 0 {
            return Err(BlockError::InvalidBufferLength);
        }
        if count == 1 {
            return self.read_sector(lba, buffer);
        }
        for (index, part) in buffer
            .chunks_mut(MAX_READ_SECTORS * SECTOR_SIZE)
            .enumerate()
        {
            let run_lba = lba + (index * MAX_READ_SECTORS) as u64;
            self.read_run(run_lba, part)
                .map_err(|_| BlockError::ReadFailed)?;
        }
        Ok(())
    }
}

/// A card which may also be written, from [`SdCard::allow_writes`].
pub struct WritableSdCard<R, C>(SdCard<R, C>);

impl<R: Registers, C: FnMut() -> u32> WritableSdCard<R, C> {
    pub fn card(&self) -> &SdCard<R, C> {
        &self.0
    }

    /// Writes one sector. After an error the sector's content is unknown.
    pub fn write_block(&mut self, lba: u64, buffer: &Sector) -> Result<(), SdError> {
        self.0.write_block(lba, buffer)
    }
}

impl<R: Registers, C: FnMut() -> u32> BlockDevice for WritableSdCard<R, C> {
    fn sector_count(&self) -> u64 {
        self.0.sectors
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.0.read_sector_data(lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        self.0.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_block(lba, buffer)
            .map_err(|_| BlockError::WriteFailed)
    }
}

/// The number of sectors according to the card specific data (CMD9).
fn csd_sectors(csd: [u32; 4]) -> Option<u64> {
    let all = csd
        .iter()
        .rev()
        .fold(0u128, |all, &word| all << 32 | u128::from(word));
    let bits = |low: u32, count: u32| (all >> low) as u64 & ((1 << count) - 1);
    match bits(126, 2) {
        0 => {
            let block_shift = bits(80, 4);
            let count = bits(62, 12) + 1;
            (9..=11)
                .contains(&block_shift)
                .then(|| count << (bits(47, 3) + 2 + block_shift - 9))
        }
        1 => Some((bits(48, 22) + 1) * 1024),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::boxed::Box;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::vec::Vec;

    use super::dwmmc::*;
    use super::*;

    const WORDS: usize = SECTOR_SIZE / 4;
    // BYTCNT is private to the controller module; its register offset is 0x20.
    const TEST_BYTCNT: usize = 0x20;

    #[derive(Clone, Copy, Default, PartialEq)]
    enum Fault {
        #[default]
        None,
        StuckReset,
        DeadController,
        Silent,
        NeverReady,
        /// The card answers CMD17, CMD18 and CMD24 with "out of range".
        CardError,
        /// CMD12 reports "out of range" at the end of a run.
        StopOutOfRange,
        DataCrc,
        NoData,
        ShortData,
        StuckBusy,
        /// After a write the card stays in the programming state.
        StuckProgramming,
    }

    /// The controller with a card behind it. Also stands in for the CMU and the
    /// GPIO registers, which only remember what is written.
    #[derive(Default)]
    struct Sim {
        values: BTreeMap<usize, u32>,
        writes: usize,
        fault: Fault,
        version_1: bool,
        csd: [u32; 4],
        /// Command index, argument, command register, card clock divider.
        commands: Vec<(u8, u32, u32, u32)>,
        fifo: RefCell<VecDeque<u32>>,
        written: Vec<u32>,
        busy: bool,
        programming: u32,
        polls: u32,
    }

    impl Sim {
        fn value(&self, offset: usize) -> u32 {
            self.values.get(&offset).copied().unwrap_or(0)
        }

        fn raise(&mut self, bits: u32) {
            *self.values.entry(RINTSTS).or_default() |= bits;
        }

        fn run(&mut self, command: u32) {
            let index = (command & 0x3f) as u8;
            let argument = self.value(CMDARG);
            let divider = self.value(CLKDIV);
            self.commands.push((index, argument, command, divider));
            self.raise(INT_COMMAND_DONE);
            let silent = self.fault == Fault::Silent || (index == 8 && self.version_1);
            if silent && index != 0 {
                return self.raise(INT_RESPONSE_TIMEOUT);
            }
            let response = match index {
                8 => argument,
                41 => {
                    self.polls += 1;
                    match self.polls {
                        3.. if self.fault != Fault::NeverReady => {
                            let block = !self.version_1 && argument & OCR_BLOCK_ADDRESSING != 0;
                            OCR_READY | OCR_VOLTAGES | u32::from(block) << 30
                        }
                        _ => OCR_VOLTAGES,
                    }
                }
                3 => 0x1234_0500,
                9 => {
                    for (i, word) in self.csd.into_iter().enumerate() {
                        self.values.insert(RESP0 + 4 * i, word);
                    }
                    return;
                }
                13 if self.programming > 0 => {
                    if self.fault != Fault::StuckProgramming {
                        self.programming -= 1;
                    }
                    7 << 9
                }
                12 if self.fault == Fault::StopOutOfRange => 1 << 31,
                17 | 18 | 24 if self.fault == Fault::CardError => 1 << 31,
                _ => CARD_READY,
            };
            self.values.insert(RESP0, response);
            if (index == 17 || index == 18) && response & CARD_ERRORS == 0 {
                let words = match self.fault {
                    Fault::NoData => return,
                    Fault::ShortData => 100,
                    _ => self.value(TEST_BYTCNT) / 4,
                };
                self.fifo.borrow_mut().extend((0..words).map(pattern));
                let crc = if self.fault == Fault::DataCrc {
                    INT_DATA_CRC
                } else {
                    0
                };
                self.raise(INT_DATA_OVER | crc);
            }
        }
    }

    fn pattern(word: u32) -> u32 {
        word.wrapping_mul(0x0101_0307)
    }

    impl Registers for Sim {
        fn read(&self, offset: usize) -> u32 {
            match offset {
                STATUS => {
                    let empty = self.fifo.borrow().is_empty();
                    u32::from(empty) << 2 | u32::from(self.busy) << 9
                }
                0x200 | 0x204 => self.fifo.borrow_mut().pop_front().unwrap(),
                _ => self.value(offset),
            }
        }

        fn write(&mut self, offset: usize, mut value: u32) {
            self.writes += 1;
            match offset {
                CTRL if self.fault != Fault::StuckReset => value &= !CTRL_RESETS,
                RINTSTS => value = self.value(RINTSTS) & !value,
                CMD if self.fault != Fault::DeadController => {
                    value &= !CMD_START;
                    self.values.insert(offset, value);
                    if value & CMD_UPDATE_CLOCK == 0 {
                        self.run(value);
                    }
                    return;
                }
                0x200 | 0x204 => {
                    self.written.push(value);
                    if self.written.len() == WORDS {
                        self.busy = self.fault == Fault::StuckBusy;
                        self.programming = 2;
                        let crc = if self.fault == Fault::DataCrc {
                            INT_DATA_CRC
                        } else {
                            0
                        };
                        self.raise(INT_DATA_OVER | crc);
                    }
                }
                _ => {}
            }
            self.values.insert(offset, value);
        }
    }

    type Clock = Box<dyn FnMut() -> u32>;

    /// CSD of version 2 with C_SIZE 30386.
    const CSD_2: [u32; 4] = [0x0000_0000, 0x76b2_0000, 0x0000_0000, 0x4000_0000];
    /// CSD of version 1 with 1 KiB blocks: (3750 + 1) << 9 of them.
    const CSD_1: [u32; 4] = [0x0000_0000, 0xa9c3_8000, 0x000a_03a9, 0x0000_0000];

    fn card(version_1: bool, fault: Fault, lanes: u32) -> SdCard<Sim, Clock> {
        let host = Sim {
            values: BTreeMap::from([(HCON, lanes << 7), (VERID, 0x5342_250a)]),
            version_1,
            fault,
            csd: if version_1 { CSD_1 } else { CSD_2 },
            ..Sim::default()
        };
        // It wraps during the first delay.
        let mut time = u32::MAX - 1000;
        let clock: Clock = Box::new(move || {
            time = time.wrapping_add(50);
            time
        });
        let mmc = DwMmc::mock(host, Sim::default(), Slot::MicroSd, clock);
        SdCard::with(mmc, Sim::default())
    }

    fn host(card: &mut SdCard<Sim, Clock>) -> &mut Sim {
        card.mmc.registers().0
    }

    fn ready(fault: Fault) -> SdCard<Sim, Clock> {
        let mut card = card(false, Fault::None, 1);
        card.init().unwrap();
        host(&mut card).commands.clear();
        host(&mut card).fault = fault;
        card
    }

    fn sent(card: &mut SdCard<Sim, Clock>) -> Vec<(u8, u32)> {
        host(card).commands.iter().map(|c| (c.0, c.1)).collect()
    }

    #[test]
    fn identifies_a_high_capacity_card() {
        let mut card = card(false, Fault::None, 1);
        assert_eq!(card.init(), Ok(()));
        let poll = [(55, 0), (41, 0x40ff_8000)];
        let mut expected = [(0, 0), (8, 0x1aa)].to_vec();
        expected.extend([poll, poll, poll].concat());
        expected.extend([(2, 0), (3, 0), (9, 0x1234_0000), (7, 0x1234_0000)]);
        expected.extend([(55, 0x1234_0000), (6, 2)]);
        assert_eq!(sent(&mut card), expected);
        let host = host(&mut card);
        // 80 clocks before CMD0 only, and identification at 400 kHz.
        let initializing = host.commands.iter().filter(|c| c.2 & CMD_SEND_INIT != 0);
        assert_eq!(initializing.map(|c| c.0).collect::<Vec<_>>(), [0]);
        assert!(host.commands.iter().all(|c| c.3 == 15));
        assert_eq!((host.value(CLKDIV), host.value(CTYPE)), (0, 1));
        assert_eq!(card.sector_count(), 30_387 * 1024);
        assert_eq!(card.gpio.value(GPY2 + DAT), 1);
        assert_eq!(card.gpio.value(GPC2 + CON), PINS_FUNCTION_SD);
    }

    #[test]
    fn identifies_a_version_1_card_and_addresses_it_in_bytes() {
        let mut card = card(true, Fault::None, 1);
        assert_eq!(card.init(), Ok(()));
        assert!(sent(&mut card).contains(&(41, 0x00ff_8000)));
        assert_eq!(sent(&mut card).last(), Some(&(16, 512)));
        assert_eq!(card.sector_count(), 3751 << 10);
        host(&mut card).commands.clear();
        card.read_block(3, &mut [0; SECTOR_SIZE]).unwrap();
        assert_eq!(sent(&mut card), [(17, 3 * 512)]);
        host(&mut card).commands.clear();
        let mut run = [0; 2 * SECTOR_SIZE];
        card.read_sectors(3, &mut run).unwrap();
        assert_eq!(sent(&mut card), [(18, 3 * 512), (12, 0)]);
    }

    #[test]
    fn leaves_an_empty_slot_alone() {
        let mut card = card(false, Fault::None, 1);
        card.gpio.values.insert(GPX2 + DAT, 1 << 4);
        assert_eq!(card.init(), Err(SdError::NoCard));
        let (host, cmu) = card.mmc.registers();
        assert_eq!((host.writes, cmu.writes), (0, 0));
        assert_eq!(card.gpio.value(GPY2 + CON), 0);
        assert_eq!(card.sector_count(), 0);
    }

    #[test]
    fn gives_up_on_hardware_which_does_not_answer() {
        let timeout = |wait| SdError::Controller(MmcError::Timeout(wait));
        let silent = SdError::Controller(MmcError::Command {
            command: 55,
            status: INT_RESPONSE_TIMEOUT,
        });
        for (fault, error) in [
            (Fault::StuckReset, timeout(Wait::Reset)),
            (Fault::DeadController, timeout(Wait::ClockUpdate)),
            (Fault::NeverReady, SdError::PowerUpTimeout),
            (Fault::Silent, silent),
        ] {
            let mut card = card(false, fault, 1);
            assert_eq!(card.init(), Err(error));
            assert_eq!(card.sector_count(), 0);
        }
    }

    #[test]
    fn reads_through_a_fifo_of_either_width() {
        for lanes in [1, 2] {
            let mut card = card(false, Fault::None, lanes);
            card.init().unwrap();
            let mut sector = [0; SECTOR_SIZE];
            assert_eq!(card.read_sector(9, &mut sector), Ok(()));
            for (word, bytes) in sector.chunks_exact(4).enumerate() {
                assert_eq!(bytes, pattern(word as u32).to_le_bytes());
            }
            assert_eq!(sent(&mut card).last(), Some(&(17, 9)));
        }
    }

    #[test]
    fn reads_runs_with_cmd18_and_cmd12() {
        let mut card = ready(Fault::None);
        let mut buffer = [0; 3 * SECTOR_SIZE];
        assert_eq!(card.read_sectors(9, &mut buffer), Ok(()));
        assert_eq!(sent(&mut card), [(18, 9), (12, 0)]);
        let expected: Vec<u8> = (0..3 * WORDS)
            .flat_map(|word| pattern(word as u32).to_le_bytes())
            .collect();
        assert_eq!(buffer.as_slice(), expected.as_slice());
    }

    #[test]
    fn runs_at_25_mhz_and_falls_back_to_the_crystal_on_a_data_error() {
        let mut card = card(false, Fault::None, 1);
        // 24 MHz * 266 / 3 / 4 = 532 MHz.
        let cmu = card.mmc.registers().1;
        cmu.write(dwmmc::MPLL_CON0, dwmmc::PLL_RUNNING | 266 << 16 | 3 << 8 | 2);
        cmu.write(dwmmc::SRC_TOP6, 1);
        card.init().unwrap();
        assert_eq!(card.identity().clock_hz, 24_181_818);
        let mut run = [0; 2 * SECTOR_SIZE];
        host(&mut card).fault = Fault::DataCrc;
        assert_eq!(card.read_sectors(1, &mut run), Err(BlockError::ReadFailed));
        assert_eq!(card.identity().clock_hz, dwmmc::INPUT_HZ);
        host(&mut card).fault = Fault::None;
        assert_eq!(card.read_sectors(1, &mut run), Ok(()));
    }

    #[test]
    fn splits_runs_at_128_sectors() {
        let mut card = ready(Fault::None);
        let mut buffer = std::vec![0; 129 * SECTOR_SIZE];
        assert_eq!(card.read_sectors(3, &mut buffer), Ok(()));
        assert_eq!(sent(&mut card), [(18, 3), (12, 0), (18, 131), (12, 0)]);
    }

    #[test]
    fn a_single_sector_run_still_uses_cmd17() {
        let mut card = ready(Fault::None);
        let mut sector = [0; SECTOR_SIZE];
        assert_eq!(card.read_sectors(4, &mut sector), Ok(()));
        assert_eq!(sent(&mut card), [(17, 4)]);
    }

    #[test]
    fn invalid_runs_send_no_commands() {
        let mut card = ready(Fault::None);
        assert_eq!(
            card.read_sectors(0, &mut []),
            Err(BlockError::InvalidBufferLength)
        );
        let mut short = [0; SECTOR_SIZE + 1];
        assert_eq!(
            card.read_sectors(0, &mut short),
            Err(BlockError::InvalidBufferLength)
        );
        let end = card.sector_count();
        let mut past_end = std::vec![0; 2 * SECTOR_SIZE];
        assert_eq!(
            card.read_sectors(end - 1, &mut past_end),
            Err(BlockError::OutOfBounds)
        );
        assert!(sent(&mut card).is_empty());
    }

    #[test]
    fn ignores_out_of_range_in_the_cmd12_response() {
        let mut card = ready(Fault::StopOutOfRange);
        let mut buffer = [0; 2 * SECTOR_SIZE];
        assert_eq!(card.read_sectors(4, &mut buffer), Ok(()));
        assert_eq!(sent(&mut card), [(18, 4), (12, 0)]);
    }

    #[test]
    fn a_failed_run_recovers_and_the_next_read_works() {
        let mut card = ready(Fault::DataCrc);
        let mut buffer = std::vec![0; 2 * SECTOR_SIZE];
        assert_eq!(
            card.read_sectors(1, &mut buffer),
            Err(BlockError::ReadFailed)
        );
        assert_eq!(sent(&mut card), [(18, 1), (12, 0), (13, 0x1234_0000)]);
        assert_eq!(card.failure().map(|failure| failure.command), Some(18));
        host(&mut card).fault = Fault::None;
        host(&mut card).commands.clear();
        let mut sector = [0; SECTOR_SIZE];
        assert_eq!(card.read_sector(2, &mut sector), Ok(()));
        assert_eq!(sent(&mut card), [(17, 2)]);
    }

    #[test]
    fn a_failed_read_leaves_the_buffer_and_stops_the_transfer() {
        let controller = SdError::Controller;
        for (fault, error) in [
            (Fault::DataCrc, controller(MmcError::Data(INT_DATA_CRC))),
            (Fault::NoData, controller(MmcError::Timeout(Wait::Data))),
            (
                Fault::ShortData,
                controller(MmcError::Data(INT_COMMAND_DONE | INT_DATA_OVER)),
            ),
            (
                Fault::CardError,
                SdError::Card {
                    command: 17,
                    status: 1 << 31,
                },
            ),
        ] {
            let mut card = ready(fault);
            let mut sector = [0x5a; SECTOR_SIZE];
            assert_eq!(card.read_block(1, &mut sector), Err(error));
            assert_eq!(sector, [0x5a; SECTOR_SIZE]);
            assert_eq!(sent(&mut card)[1..], [(12, 0), (13, 0x1234_0000)]);
        }
    }

    #[test]
    fn sectors_beyond_the_card_are_not_requested() {
        let mut card = ready(Fault::None);
        let end = card.sector_count();
        let mut sector = [0; SECTOR_SIZE];
        assert_eq!(card.read_block(end, &mut sector), Err(SdError::OutOfRange));
        assert!(sent(&mut card).is_empty());
    }

    #[test]
    fn writes_only_after_the_opt_in() {
        let mut card = ready(Fault::None);
        let sector: Sector = core::array::from_fn(|i| i as u8);
        assert_eq!(
            card.write_sector(5, &sector),
            Err(BlockError::WriteUnsupported)
        );
        assert!(sent(&mut card).is_empty());

        let mut card = card.allow_writes();
        assert_eq!(card.write_sector(5, &sector), Ok(()));
        // CMD13 until the card has left the programming state.
        let status = (13, 0x1234_0000);
        assert_eq!(sent(&mut card.0), [(24, 5), status, status, status]);
        let host = host(&mut card.0);
        assert_ne!(host.commands[0].2 & CMD_WRITE, 0);
        let bytes: Vec<u8> = host.written.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(bytes, sector);
    }

    #[test]
    fn reports_a_failed_write() {
        let controller = SdError::Controller;
        for (fault, error) in [
            (Fault::DataCrc, controller(MmcError::Data(INT_DATA_CRC))),
            (Fault::StuckBusy, controller(MmcError::Timeout(Wait::Busy))),
            (Fault::StuckProgramming, SdError::ProgrammingTimeout),
            (
                Fault::CardError,
                SdError::Card {
                    command: 24,
                    status: 1 << 31,
                },
            ),
        ] {
            let mut card = ready(fault).allow_writes();
            assert_eq!(card.write_block(0, &[1; SECTOR_SIZE]), Err(error));
        }
    }

    #[test]
    fn reads_the_capacity_from_both_kinds_of_csd() {
        assert_eq!(csd_sectors(CSD_1), Some(3751 << 10));
        assert_eq!(csd_sectors(CSD_2), Some(30_387 * 1024));
        // The largest card of version 2 has 2^32 sectors.
        let largest = [0, 0xffff_0000, 0x3f, 0x4000_0000];
        assert_eq!(csd_sectors(largest), Some(1 << 32));
        // A block length which version 1 does not allow, and version 3.
        assert_eq!(csd_sectors([0, 0, 0x000c_0000, 0]), None);
        assert_eq!(csd_sectors([0, 0, 0, 0x8000_0000]), None);
    }
}
