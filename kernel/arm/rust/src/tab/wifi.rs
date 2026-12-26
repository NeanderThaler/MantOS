//! The BCM4354 Wi-Fi chip on the SDIO slot: power, bringing up the SDIO bus,
//! and starting its firmware. Register facts follow Linux's `brcmfmac` driver
//! (ISC licence, Copyright (c) 2010 Broadcom Corporation) and Samsung's board
//! file.
//!
//! [`probe`] finds the chip; [`start`] also loads the firmware and returns a
//! [`Wifi`], which scans, installs keys and moves Ethernet frames. Firmware and
//! NVRAM files are the caller's.

use core::fmt::Write;

use super::i2c::{self, BitBang, I2c};
use super::sdio::{self, Sdio};
use super::sdmmc::dwmmc::{DwMmc, MmcError, Slot};
use super::{mct, Mmio, Registers};

#[path = "wifi_chip.rs"]
mod chip;
// Only the hardware code loads the firmware.
#[cfg_attr(not(any(target_arch = "arm", test)), allow(dead_code))]
#[path = "wifi_fw.rs"]
mod firmware;
#[path = "wifi_nvram.rs"]
mod nvram;
#[path = "wifi_scan.rs"]
mod scan;
#[path = "wifi_sdpcm.rs"]
mod sdpcm;

pub use firmware::{Buffers, Settings, Wifi};
pub use scan::{Network, Security};

/// The chip as [`start`] returns it.
pub type Device<'a> = Wifi<'a, DwMmc<Mmio, fn() -> u32>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Sdio(sdio::Error),
    /// Something did not happen in time.
    Timeout(&'static str),
    /// The firmware refused a request with this status (`BCME_*`).
    Firmware(i32),
    /// Something from the chip or a file makes no sense.
    Invalid(&'static str),
}

impl From<sdio::Error> for Error {
    fn from(error: sdio::Error) -> Self {
        Error::Sdio(error)
    }
}

impl From<MmcError> for Error {
    fn from(error: MmcError) -> Self {
        Error::Sdio(error.into())
    }
}

/// GPIO banks: GPY7 holds the chip's enable pin 7, GPC1 the SDIO lines.
const GPY7: usize = 0x1340_0000;
const GPC1: usize = 0x1341_0020;
const DATA: usize = 0x04;
const DRIVE: usize = 0x0c;
const ENABLE_PIN: u32 = 7;
const PIN_OUTPUT: u32 = 1;
const PIN_SDIO: u32 = 2;
const PULL_NONE: u32 = 0;
const PULL_UP: u32 = 3;

/// The chip's backplane, reached through function 1.
const CHIP_CLOCK: u32 = 0x1_000e;
/// Ask for the crystal clock, without waiting for the chip's hardware.
const REQUEST_CRYSTAL_CLOCK: u8 = 0x28;
const CRYSTAL_CLOCK_ON: u8 = 0x40;
const FORCE_CRYSTAL_CLOCK: u8 = 0x21;
const PULL_UPS: u32 = 0x1_000f;
const FAST_HZ: u32 = 25_000_000;
/// If the fast clock fails; a divider of the fast or the crystal clock.
const SLOW_HZ: u32 = 6_000_000;

/// Gives the chip its 32 kHz clock and the SDIO lines, then releases its reset.
pub fn power_on(log: &mut impl Write, delay: &mut impl FnMut(u32)) -> Result<(), i2c::Error> {
    // SAFETY of the `Mmio`s: device registers are mapped at their physical
    // addresses, and only this module uses these pins.
    let mut pmic = BitBang::pmic(unsafe { Mmio::new(i2c::PINS_BASE) }, &mut *delay);
    let mut before = [0];
    pmic.transfer(i2c::PMIC_ADDRESS, &[0x0b], &mut before)?;
    let switched = i2c::enable_wifi_clock(&mut pmic)?;
    let _ = writeln!(
        log,
        "Wi-Fi: 32 kHz clock {}",
        if switched { "switched on" } else { "was on" }
    );
    let _ = writeln!(
        log,
        "Wi-Fi: power chip register 0x0b was {:#04x}",
        before[0]
    );

    let mut lines = unsafe { Mmio::new(GPC1) };
    for pin in 0..7 {
        let pull = if pin < 2 { PULL_NONE } else { PULL_UP };
        i2c::configure_pin(&mut lines, 0, pin, PIN_SDIO, pull);
        let drive = lines.read(DRIVE);
        lines.write(DRIVE, drive | 3 << (pin * 2));
    }

    let mut enable = unsafe { Mmio::new(GPY7) };
    let data = enable.read(DATA);
    enable.write(DATA, data & !(1 << ENABLE_PIN));
    i2c::configure_pin(&mut enable, 0, ENABLE_PIN, PIN_OUTPUT, PULL_NONE);
    delay(20_000);
    let data = enable.read(DATA);
    enable.write(DATA, data | 1 << ENABLE_PIN);
    delay(200_000);
    Ok(())
}

/// Microseconds of the system timer.
fn micros() -> u32 {
    // SAFETY: The timer's registers are mapped at their physical address.
    mct::Mct::new(unsafe { Mmio::new(mct::BASE) }).micros() as u32
}

type Controller = DwMmc<Mmio, fn() -> u32>;
type Card = Sdio<Controller>;

/// Finds the chip and reports what it is. Returns its ID and revision.
pub fn probe(log: &mut impl Write) -> Result<(u32, u32), Error> {
    open(log).map(|(_, chip)| chip)
}

/// Finds the chip, loads `firmware` and `nvram` (the text file) into it, starts
/// it and sets it up. Takes a few seconds; `settings.tick` is called while
/// waiting.
pub fn start<'a>(
    log: &mut impl Write,
    firmware: &[u8],
    nvram: &[u8],
    settings: &Settings,
    buffers: &'a mut Buffers,
) -> Result<Device<'a>, Error> {
    let (sdio, _) = open(log)?;
    (settings.tick)();
    Wifi::boot(log, sdio, firmware, nvram, settings, buffers)
}

/// Powers the chip up, brings up SDIO, and forces the crystal clock, without
/// which the chip stops answering. Returns the chip's ID and revision.
fn open(log: &mut impl Write) -> Result<(Card, (u32, u32)), Error> {
    let mut delay = |duration: u32| {
        let start = micros();
        while micros().wrapping_sub(start) < duration {}
    };
    if let Err(error) = power_on(log, &mut delay) {
        let _ = writeln!(log, "Wi-Fi: power chip did not answer: {error:?}");
    }

    // SAFETY: The controller's registers are mapped, and only this code uses it.
    let mut controller = unsafe { DwMmc::new(Slot::Wifi, micros as fn() -> u32) };
    controller.reset()?;
    controller.set_clock(400_000)?;
    let mut sdio = Sdio::new(controller);
    let functions = sdio.init()?;
    let _ = writeln!(log, "Wi-Fi: SDIO card with {functions} functions");
    sdio.enable(1)?;
    // A data transfer that does not involve the chip's inside, to check the path.
    let mut cccr = [0; 4];
    match sdio.read(0, 0, &mut cccr) {
        Ok(()) => {
            let _ = writeln!(log, "Wi-Fi: data path works, card registers {cccr:02x?}");
        }
        Err(error) => {
            report(log, &mut sdio, error.into());
            return Err(error.into());
        }
    }
    sdio.write_byte(1, CHIP_CLOCK, REQUEST_CRYSTAL_CLOCK)?;
    let start = micros();
    while sdio.read_byte(1, CHIP_CLOCK)? & CRYSTAL_CLOCK_ON == 0 {
        if micros().wrapping_sub(start) > 100_000 {
            return Err(Error::Timeout("no crystal clock"));
        }
    }
    // Keep the clock on while the chip's bus is used, and drop its pull-ups.
    sdio.write_byte(1, CHIP_CLOCK, FORCE_CRYSTAL_CLOCK)?;
    delay(65);
    sdio.write_byte(1, PULL_UPS, 0)?;
    let mut backplane = chip::Backplane::new(sdio);
    let id = match backplane.read32(chip::CHIPCOMMON) {
        Ok(id) => id,
        Err(error) => {
            report(log, &mut backplane.sdio, error);
            return Err(error);
        }
    };
    let (chip, revision) = (id & 0xffff, id >> 16 & 0xf);
    let _ = writeln!(log, "Wi-Fi: chip {chip:#06x} revision {revision}");
    speed_up(log, &mut backplane)?;
    Ok((backplane.sdio, (chip, revision)))
}

/// Four data lines and a faster clock, if the chip then still reads the same.
fn speed_up(log: &mut impl Write, backplane: &mut chip::Backplane<Controller>) -> Result<(), Error> {
    // The chip's identification registers, which do not change.
    let mut reference = [0; 64];
    backplane.read(chip::CHIPCOMMON, &mut reference)?;
    let sdio = &mut backplane.sdio;
    sdio.set_block_size(1, 64)?;
    sdio.set_block_size(2, 256)?;
    sdio.set_four_lines()?;
    sdio.host.use_four_lines();
    let mut hz = sdio.host.set_fast_clock(FAST_HZ)?;
    if !reads_the_same(backplane, &reference) {
        let _ = writeln!(log, "Wi-Fi: errors at {} kHz, trying slower", hz / 1000);
        hz = backplane.sdio.host.set_clock(SLOW_HZ)?;
        if !reads_the_same(backplane, &reference) {
            return Err(Error::Invalid("the four data lines do not work"));
        }
    }
    let _ = writeln!(log, "Wi-Fi: 4 data lines at {} kHz", hz / 1000);
    Ok(())
}

fn reads_the_same(backplane: &mut chip::Backplane<Controller>, reference: &[u8; 64]) -> bool {
    let mut again = [0; 64];
    (0..8).all(|_| backplane.read(chip::CHIPCOMMON, &mut again).is_ok() && again == *reference)
}

/// Shows where a transfer stopped.
fn report<R: Registers, C: FnMut() -> u32>(
    log: &mut impl Write,
    sdio: &mut Sdio<DwMmc<R, C>>,
    error: Error,
) {
    let [raw, status, card, fifo] = sdio.host.state();
    let _ = writeln!(log, "Wi-Fi: {error:?}");
    let _ = writeln!(
        log,
        "Wi-Fi: rintsts {raw:#x} status {status:#x} card {card} fifo {fifo}"
    );
}
