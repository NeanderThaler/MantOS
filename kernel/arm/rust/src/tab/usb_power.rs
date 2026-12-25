//! Power and wiring of the USB port. The switch in the MAX77803 must connect the
//! micro-USB data lines to the Exynos, and the first DRD controller needs its
//! clock and PHY power. Everything is logged as found before it is changed, so
//! that the log shows what the bootloader leaves. The settings are those of
//! Samsung's kernel while adb runs.

use core::fmt::Write;

use super::battery;
use super::charger::Charger;
use super::i2c::{BitBang, Error, I2c, PINS_BASE};
use super::{mct, Mmio, Registers};
use crate::console::Console;
use crate::interrupts::{interrupt_restore, interrupt_save};

/// The switch of the MAX77803 and its charger part, which has the SAFEOUT
/// supply for USB.
const MUIC: u8 = 0x25;
const CHARGER: u8 = 0x66;
const SAFEOUT_CONTROL: u8 = 0xc6;
const SAFEOUT1_ON: u8 = 1 << 6;
/// ID, three status, charger detection, three control and control 4.
const MUIC_DUMP: [u8; 9] = [0x00, 0x04, 0x05, 0x06, 0x0a, 0x0c, 0x0d, 0x0e, 0x16];
/// The charger's interrupt mask, states and settings.
const CHARGER_DUMP: core::ops::RangeInclusive<u8> = 0xb1..=0xc3;
const CTRL1: u8 = 0x0c;
const CTRL2: u8 = 0x0d;
/// Both data lines to the processor, not to the modem, audio or UART.
const CTRL1_AP_USB: u8 = 0x09;
const CTRL1_PATH: u8 = 0x3f;
const CTRL2_CHARGE_PUMP: u8 = 1 << 2;
const CTRL2_LOW_POWER: u8 = 1 << 0;

const PMU_BASE: usize = 0x1004_0000;
/// USB DRD0 PHY isolation: 1 powers it.
const DRD0_PHY_CONTROL: usize = 0x704;
/// The top clock controller.
const CMU_BASE: usize = 0x1002_0000;
/// Clock registers of the FSYS block, the gates which are set, and the values
/// that Samsung's kernel has in them.
const CLOCKS: [(&str, usize, u32); 6] = [
    ("src", 0x244, 0),
    ("mask", 0x340, 0x0010_0000),
    ("div", 0x548, 0),
    ("bus0", 0x740, 0xffff_fff9),
    ("sclk", 0x840, 0xffff_ffff),
    // DRD0 is bits 19 and 25.
    ("ip", 0x944, 1 << 19 | 1 << 25),
];

pub fn micros() -> u32 {
    // SAFETY: The timer's registers are mapped at their physical address.
    mct::Mct::new(unsafe { Mmio::new(mct::BASE) }).micros() as u32
}

pub fn delay(length: u32) {
    let start = micros();
    while micros().wrapping_sub(start) < length {
        core::hint::spin_loop();
    }
}

/// One transfer with the MAX77803. Interrupts are disabled because the pins are in
/// the same GPIO bank as those of the touch screen's bus.
fn i2c(address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
    // SAFETY: The pin controller's registers are mapped at their address.
    let pins = unsafe { Mmio::new(PINS_BASE) };
    let status = interrupt_save();
    let result = BitBang::max77803(pins, delay).transfer(address, out, input);
    interrupt_restore(status);
    result
}

fn read(address: u8, register: u8) -> Result<u8, Error> {
    let mut value = [0];
    i2c(address, &[register], &mut value)?;
    Ok(value[0])
}

/// One step of [`Charger`], logging what it changes.
pub fn charge(charger: &mut Charger) {
    // SAFETY: The pin controller's registers are mapped at their address.
    let pins = || unsafe { Mmio::new(PINS_BASE) };
    let mut gauge = BitBang::fuel_gauge(pins(), delay);
    let mut power = BitBang::max77803(pins(), delay);
    let status = interrupt_save();
    let result = charger.step(&mut gauge, &mut power);
    interrupt_restore(status);
    if let Ok(Some(set)) = result {
        let _ = write!(Console, "Charger: input {} mA, charge {} mA", set.input_ma, set.charge_ma);
        let _ = match set.degrees {
            Some(degrees) => writeln!(Console, ", {degrees} C"),
            None => writeln!(Console, ", temperature unknown"),
        };
    }
}

/// The battery's charge in percent, its voltage in mV and the average current
/// into it in mA, if the fuel gauge answers.
pub fn battery_state() -> Option<(u8, u32, i32)> {
    // SAFETY: The pin controller's registers are mapped at their address.
    let pins = || unsafe { Mmio::new(PINS_BASE) };
    let mut gauge = BitBang::fuel_gauge(pins(), delay);
    let mut power = BitBang::max77803(pins(), delay);
    let status = interrupt_save();
    let state = battery::read(&mut gauge, &mut power)
        .and_then(|read| battery::flow(&mut gauge).map(|(ma, mv)| (read.percent, mv, ma)));
    interrupt_restore(status);
    state.ok()
}

/// Sets and clears bits of a register, writing only if that changes it.
fn update(address: u8, register: u8, clear: u8, set: u8) {
    let result = read(address, register).and_then(|old| {
        let new = old & !clear | set;
        if new != old {
            let _ = writeln!(
                Console,
                "USB: MAX77803 {address:#04x} register {register:#04x}: {old:#04x} -> {new:#04x}"
            );
            i2c(address, &[register, new], &mut [])?;
        }
        Ok(())
    });
    if let Err(error) = result {
        let _ = writeln!(Console, "USB: MAX77803 {address:#04x} register {register:#04x}: {error:?}");
    }
}

/// The registers of the switch, in one line.
pub fn log_switch(when: &str) {
    let _ = write!(Console, "USB: MUIC {when}");
    for register in MUIC_DUMP {
        match read(MUIC, register) {
            Ok(value) => {
                let _ = write!(Console, " {register:02x}={value:02x}");
            }
            Err(error) => {
                let _ = write!(Console, " {register:02x}={error:?}");
                break;
            }
        }
    }
    let _ = writeln!(Console);
}

/// The registers of the charger from 0xb1, in one line. Only reads them.
pub fn log_charger() {
    let _ = write!(Console, "Charger: from b1");
    for register in CHARGER_DUMP {
        match read(CHARGER, register) {
            Ok(value) => {
                let _ = write!(Console, " {value:02x}");
            }
            Err(error) => {
                let _ = write!(Console, " {error:?}");
                break;
            }
        }
    }
    let _ = writeln!(Console);
}

/// Connects the data lines and powers the controller. Safe to repeat.
pub fn prepare() {
    log_switch("found");
    log_charger();
    match read(CHARGER, SAFEOUT_CONTROL) {
        Ok(value) => {
            let _ = writeln!(Console, "USB: MAX77803 SAFEOUT={value:#04x}");
        }
        Err(error) => {
            let _ = writeln!(Console, "USB: MAX77803 SAFEOUT: {error:?}");
        }
    }
    // SAFETY: The clock controller and power management unit are mapped at
    // their addresses; both are always clocked.
    let (mut cmu, mut pmu) = unsafe { (Mmio::new(CMU_BASE), Mmio::new(PMU_BASE)) };
    let _ = write!(Console, "USB: PMU drd0={:#x} drd1={:#x}; clocks", pmu.read(0x704), pmu.read(0x708));
    for (name, offset, _) in CLOCKS {
        let _ = write!(Console, " {name}={:#010x}", cmu.read(offset));
    }
    let _ = writeln!(Console);

    update(MUIC, CTRL1, CTRL1_PATH, CTRL1_AP_USB);
    update(MUIC, CTRL2, CTRL2_LOW_POWER, CTRL2_CHARGE_PUMP);
    update(CHARGER, SAFEOUT_CONTROL, 0, SAFEOUT1_ON);

    for (name, offset, gates) in CLOCKS {
        let old = cmu.read(offset);
        if old | gates != old {
            let _ = writeln!(Console, "USB: clock {name}: {old:#010x} -> {:#010x}", old | gates);
            cmu.write(offset, old | gates);
        }
    }
    cmu.sync();
    let old = pmu.read(DRD0_PHY_CONTROL);
    pmu.write(DRD0_PHY_CONTROL, old | 1);
    pmu.sync();
    delay(1000);
}
