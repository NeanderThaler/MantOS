//! The TCO watchdog of Intel chipsets: it resets the PC unless it is stopped in
//! time. MantOS arms it for a kernel which is not yet known to work, so that one
//! which hangs ends in the installed one without a person at the PC.
//!
//! Known are the ICH9, which QEMU has with `-machine q35`, and the 8 series of
//! the real PC. Other chipsets keep the registers elsewhere and are left alone.

use crate::drivers::{pci, port};
use crate::process::physical;

/// The LPC bridge, which owns the watchdog.
const BUS: u8 = 0;
const SLOT: u8 = 31;
const FUNCTION: u8 = 0;
const INTEL: u16 = 0x8086;

/// Configuration registers of the bridge: the ACPI I/O ports and the chipset's
/// memory registers, of which bit 0 says that they are decoded.
const PM_BASE: u8 = 0x40;
const ROOT_COMPLEX: u8 = 0xf0;
/// General control and status; this bit stops the watchdog from resetting.
const GCS: u64 = 0x3410;
const NO_REBOOT: u32 = 1 << 5;

/// From the ACPI ports: the SMI sources, and the watchdog's ports.
const SMI_ENABLE: u16 = 0x30;
const SMI_TCO: u32 = 1 << 13;
const TCO: u16 = 0x60;
const RELOAD: u16 = 0x00;
const STATUS1: u16 = 0x04;
const STATUS2: u16 = 0x06;
const CONTROL1: u16 = 0x08;
const TIMER: u16 = 0x12;
const HALT: u16 = 1 << 11;
const TIMEOUT: u16 = 1 << 3;
/// The timer ran out a second time, which resets.
const SECOND_TIMEOUT: u16 = 1 << 1;
const BOOT_STATUS: u16 = 1 << 2;

/// The PC is reset when the timer has run out twice: after twice this long. A
/// kernel has to start and confirm itself within that.
const SECONDS: u32 = 20;

fn known(id: u32) -> bool {
    let (vendor, device) = (id as u16, (id >> 16) as u16);
    vendor == INTEL && (device == 0x2918 || (0x8c40..=0x8c5f).contains(&device))
}

/// The timer counts in steps of 0.6 seconds.
const fn ticks(seconds: u32) -> u16 {
    (seconds * 10 / 6) as u16
}

fn config(register: u8) -> u32 {
    pci::read32(BUS, SLOT, FUNCTION, register)
}

/// The ACPI I/O ports, if this chipset's watchdog is known.
fn acpi_ports() -> Option<u16> {
    if !known(config(0)) {
        return None;
    }
    let base = (config(PM_BASE) & 0xff80) as u16;
    (base != 0).then_some(base)
}

/// Lets an expired timer reset the PC. False if the board does not allow it.
fn allow_reset() -> bool {
    let root = config(ROOT_COMPLEX);
    if root & 1 == 0 {
        return false;
    }
    let Some(address) = physical::map_device(u64::from(root & !0x3fff) + GCS, 4) else {
        return false;
    };
    let register = address as *mut u32;
    // SAFETY: The register is mapped uncached and belongs to this driver.
    unsafe {
        register.write_volatile(register.read_volatile() & !NO_REBOOT);
        register.read_volatile() & NO_REBOOT == 0
    }
}

/// Starts the watchdog. It runs on across `kernel reload`. False without one.
pub fn arm() -> bool {
    let Some(base) = acpi_ports() else { return false };
    if !allow_reset() {
        return false;
    }
    // The firmware must not take the first timeout and reload the timer.
    port::outl(base + SMI_ENABLE, port::inl(base + SMI_ENABLE) & !SMI_TCO);
    let tco = base + TCO;
    port::outw(tco + CONTROL1, port::inw(tco + CONTROL1) | HALT);
    port::outw(tco + TIMER, ticks(SECONDS));
    port::outw(tco + STATUS1, TIMEOUT);
    port::outw(tco + STATUS2, SECOND_TIMEOUT);
    port::outw(tco + STATUS2, BOOT_STATUS);
    port::outw(tco + RELOAD, 1);
    port::outw(tco + CONTROL1, port::inw(tco + CONTROL1) & !HALT);
    true
}

pub fn stop() {
    if let Some(base) = acpi_ports() {
        let control = base + TCO + CONTROL1;
        port::outw(control, port::inw(control) | HALT);
    }
}

/// Whether the watchdog has reset the PC, asked once.
pub fn has_reset() -> bool {
    let Some(base) = acpi_ports() else { return false };
    let status = base + TCO + STATUS2;
    let fired = port::inw(status) & SECOND_TIMEOUT != 0;
    if fired {
        port::outw(status, SECOND_TIMEOUT);
    }
    fired
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_chipsets_and_counts_their_ticks() {
        assert!(known(0x2918_8086));
        assert!(known(0x8c50_8086));
        // The PIIX3 of QEMU's other machine, and another maker's bridge.
        assert!(!known(0x7000_8086));
        assert!(!known(0x2918_1022));
        assert_eq!(ticks(20), 33);
    }
}
