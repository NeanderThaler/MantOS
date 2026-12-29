//! Polled, single-slot AHCI for explicitly selected SATA mounts. Never used
//! as a boot device. Its caller serializes access with the filesystem guard.

use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};
use core::sync::atomic::{compiler_fence, AtomicU32, Ordering};
use mantos_core::block::{BlockDevice, BlockError, Sector};

use crate::{drivers::pci, process::physical};

const CAP: u64 = 0;
const GHC: u64 = 4;
const PI: u64 = 0x0c;
const CAP2: u64 = 0x24;
const BOHC: u64 = 0x28;
const AHCI_ENABLE: u32 = 1 << 31;
const PCI_MEMORY: u16 = 2;
const PCI_MASTER: u16 = 4;

const CLB: u64 = 0;
const FB: u64 = 8;
const IS: u64 = 0x10;
const IE: u64 = 0x14;
const CMD: u64 = 0x18;
const TFD: u64 = 0x20;
const SIG: u64 = 0x24;
const SSTS: u64 = 0x28;
const SERR: u64 = 0x30;
const SACT: u64 = 0x34;
const CI: u64 = 0x38;
const ST: u32 = 1;
const FRE: u32 = 1 << 4;
const FR: u32 = 1 << 14;
const CR: u32 = 1 << 15;
const BSY_DRQ: u32 = 0x88;
const TFD_ERROR: u32 = 0x21;
const LINK_CHANGE: u32 = (1 << 22) | (1 << 6);
const COMMAND_ERROR: u32 = 0x7d00_0000;

const IDENTIFY: u8 = 0xec;
const READ: u8 = 0x25;
const WRITE: u8 = 0x35;
const FLUSH: u8 = 0xea;
const FIS: u64 = 0x400;
const TABLE: u64 = 0x500;
const DATA: u64 = 0x600;

// If a command fails, neither retry it nor let this kernel reopen its port.
// On uncertain teardown the DMA page also stays allocated until reboot.
static QUARANTINED: AtomicU32 = AtomicU32::new(0);

pub struct AhciDrive {
    registers: u64,
    port: u8,
    page: u64,
    sectors: u64,
    writable: bool,
    failed: bool,
}

fn get(base: u64, offset: u64) -> u32 {
    unsafe { read_volatile((base + offset) as *const u32) }
}

fn put(base: u64, offset: u64, value: u32) {
    unsafe { write_volatile((base + offset) as *mut u32, value) }
}

fn wait(mut ready: impl FnMut() -> bool) -> bool {
    for _ in 0..1_000_000 {
        if ready() {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

const fn port_offset(port: u8) -> u64 {
    0x100 + port as u64 * 0x80
}

fn stop(registers: u64) -> bool {
    put(registers, CMD, get(registers, CMD) & !ST);
    if !wait(|| get(registers, CMD) & CR == 0) {
        return false;
    }
    put(registers, CMD, get(registers, CMD) & !FRE);
    wait(|| get(registers, CMD) & (ST | FRE | CR | FR) == 0)
}

fn idle(ci: u32, sact: u32, tfd: u32) -> bool {
    ci == 0 && sact == 0 && tfd & BSY_DRQ == 0
}

fn identify(data: &Sector, writable: bool) -> Option<u64> {
    let word = |i: usize| u16::from_le_bytes([data[2 * i], data[2 * i + 1]]);
    let features = word(83);
    if features & 0xc400 != 0x4400 || word(49) & 0x300 != 0x300
        || writable && features & (1 << 13) == 0
    {
        return None;
    }
    // If the drive advertises a longer logical sector, refuse it. Physical
    // sectors larger than the 512-byte logical sector (512e) are acceptable.
    if word(106) & 0xd000 == 0x5000 && (word(117) != 256 || word(118) != 0) {
        return None;
    }
    let count = (100..104).rev().fold(0, |value, i| value << 16 | u64::from(word(i)));
    (count > 0 && count <= 1 << 48).then_some(count)
}

fn fis(command: u8, lba: u64) -> [u8; 20] {
    let mut bytes = [0; 20];
    bytes[..3].copy_from_slice(&[0x27, 0x80, command]);
    if matches!(command, READ | WRITE) {
        let lba = lba.to_le_bytes();
        bytes[4..7].copy_from_slice(&lba[..3]);
        bytes[7] = 0x40;
        bytes[8..11].copy_from_slice(&lba[3..6]);
        bytes[12] = 1;
    }
    bytes
}

impl AhciDrive {
    pub fn open(port: u8, writable: bool) -> Option<Self> {
        if port >= 32 || QUARANTINED.load(Ordering::Relaxed) & (1 << port) != 0 {
            return None;
        }
        let dev = pci::find_class(0x01_06_01)?;
        let bar = pci::read32(dev.bus, dev.slot, dev.function, 0x24);
        if bar & 0xf != 0 || dev.command & PCI_MEMORY == 0 {
            return None;
        }
        let address = u64::from(bar);
        let hba = physical::map_device(address, 0x100)?;
        // Do not contend with firmware still using the controller or reset
        // the controller (which would affect unselected disks).
        if get(hba, GHC) & AHCI_ENABLE == 0
            || get(hba, CAP2) & 1 != 0 && get(hba, BOHC) & 0x11 != 0
        {
            return None;
        }
        let ports = get(hba, PI);
        let cap = get(hba, CAP);
        if ports & (1 << port) == 0 || ports.count_ones() > (cap & 31) + 1 {
            return None;
        }
        // Only access implemented port registers, including ports 30/31
        // beyond the first 4 KiB. The PCI BAR covers implemented ports.
        let length = port_offset((31 - ports.leading_zeros()) as u8) + 0x80;
        let hba = physical::map_device(address, length)?;
        let registers = hba + port_offset(port);
        if get(registers, SSTS) & 0xf0f != 0x103 || get(registers, SIG) != 0x101 {
            return None;
        }
        if !stop(registers) || get(registers, CI) != 0 || get(registers, SACT) != 0 {
            QUARANTINED.fetch_or(1 << port, Ordering::Relaxed);
            return None;
        }
        if dev.command & PCI_MASTER == 0 {
            // Do not enable stale DMA on another port (e.g. after a kernel
            // reload). Do not stop or reconfigure unselected ports either.
            for other in 0..32 {
                if ports & (1 << other) != 0 {
                    let base = hba + port_offset(other);
                    if get(base, CMD) & (ST | CR | FRE | FR) != 0
                        || get(base, CI) != 0 || get(base, SACT) != 0
                    {
                        return None;
                    }
                }
            }
        }

        let page = physical::allocate_page()?;
        if (cap >> 31 == 0 && page >= 1 << 32) || !physical::zero_page(page) {
            physical::free_page(page);
            return None;
        }
        put(registers, IE, 0);
        put(registers, CLB + 4, (page >> 32) as u32);
        put(registers, CLB, page as u32);
        put(registers, FB + 4, ((page + FIS) >> 32) as u32);
        put(registers, FB, (page + FIS) as u32);
        put(registers, SERR, u32::MAX);
        put(registers, IS, u32::MAX);

        if dev.command & PCI_MASTER == 0 {
            pci::write16(dev.bus, dev.slot, dev.function, 4, dev.command | PCI_MASTER);
        }
        let mut drive = Self { registers, port, page, sectors: 0, writable, failed: false };
        put(registers, CMD, get(registers, CMD) | FRE);
        if !wait(|| get(registers, CMD) & FR != 0) {
            drive.fail();
            return None;
        }
        put(registers, CMD, get(registers, CMD) | ST);
        if !wait(|| get(registers, CMD) & CR != 0) {
            drive.fail();
            return None;
        }

        let mut data = [0; 512];
        drive.transfer(IDENTIFY, 0, None, Some(&mut data)).ok()?;
        drive.sectors = identify(&data, writable)?;
        Some(drive)
    }

    fn ready(&self) -> bool {
        idle(get(self.registers, CI), get(self.registers, SACT), get(self.registers, TFD))
    }

    pub const fn writable(&self) -> bool {
        self.writable
    }

    fn link_ok(&self) -> bool {
        get(self.registers, SSTS) & 0xf0f == 0x103 && get(self.registers, IS) & LINK_CHANGE == 0
    }

    fn fail(&mut self) {
        self.failed = true;
        QUARANTINED.fetch_or(1 << self.port, Ordering::Relaxed);
        let _ = stop(self.registers);
    }

    fn transfer(&mut self, command: u8, lba: u64, input: Option<&Sector>, output: Option<&mut Sector>) -> Result<(), BlockError> {
        let error = if matches!(command, WRITE | FLUSH) { BlockError::WriteFailed } else { BlockError::ReadFailed };
        if self.failed {
            return Err(error);
        }
        if matches!(command, READ | WRITE) && lba >= self.sectors {
            return Err(BlockError::OutOfBounds);
        }
        // Check before touching any DMA buffer. A failed port cannot reach
        // these stores again, even if its old command has since completed.
        if !wait(|| self.ready() || !self.link_ok()) || !self.link_ok() || !self.ready() {
            self.fail();
            return Err(error);
        }
        let base = physical::DIRECT_MAP + self.page;
        let table = base + TABLE;
        let data = base + DATA;
        let count = if input.is_some() || output.is_some() { 512 } else { 0 };
        put(base, 0, 5 | if input.is_some() { 1 << 6 } else { 0 } | if count != 0 { 1 << 16 } else { 0 });
        put(base, 4, 0);
        put(base, 8, (self.page + TABLE) as u32);
        put(base, 12, ((self.page + TABLE) >> 32) as u32);
        unsafe {
            let fis = fis(command, lba);
            copy_nonoverlapping(fis.as_ptr(), table as *mut u8, fis.len());
            if let Some(input) = input {
                copy_nonoverlapping(input.as_ptr(), data as *mut u8, 512);
            }
        }
        put(table, 128, (self.page + DATA) as u32);
        put(table, 132, ((self.page + DATA) >> 32) as u32);
        put(table, 140, 511);
        // Never clear link-change bits between commands.
        put(self.registers, IS, COMMAND_ERROR);
        compiler_fence(Ordering::Release);
        put(self.registers, CI, 1);
        if !wait(|| get(self.registers, CI) == 0 || get(self.registers, IS) & COMMAND_ERROR != 0)
            || !self.link_ok() || !self.ready()
            || get(self.registers, IS) & COMMAND_ERROR != 0
            || get(self.registers, TFD) & TFD_ERROR != 0
            || get(base, 4) != count
        {
            self.fail();
            return Err(error);
        }
        compiler_fence(Ordering::Acquire);
        if let Some(output) = output {
            unsafe { copy_nonoverlapping(data as *const u8, output.as_mut_ptr(), 512) };
        }
        Ok(())
    }
}

impl Drop for AhciDrive {
    fn drop(&mut self) {
        if stop(self.registers) && get(self.registers, CI) == 0 && get(self.registers, SACT) == 0 {
            put(self.registers, CLB, 0);
            put(self.registers, CLB + 4, 0);
            put(self.registers, FB, 0);
            put(self.registers, FB + 4, 0);
            physical::free_page(self.page);
        } else {
            QUARANTINED.fetch_or(1 << self.port, Ordering::Relaxed);
        }
    }
}

impl BlockDevice for AhciDrive {
    fn sector_count(&self) -> u64 { self.sectors }

    fn read_sector_data(&mut self, lba: u64, output: &mut Sector) -> Result<(), BlockError> {
        self.transfer(READ, lba, None, Some(output))
    }

    fn write_sector_data(&mut self, lba: u64, input: &Sector) -> Result<(), BlockError> {
        if !self.writable { return Err(BlockError::WriteUnsupported); }
        self.transfer(WRITE, lba, Some(input), None)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        if !self.writable { return Ok(()); }
        self.transfer(FLUSH, 0, None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_must_be_idle_before_buffer_reuse() {
        assert!(idle(0, 0, 0));
        for registers in [(1, 0, 0), (0, 2, 0), (0, 0, 0x80), (0, 0, 8)] {
            assert!(!idle(registers.0, registers.1, registers.2));
        }

        #[test]
        fn a_busy_command_quarantines_the_port_without_touching_the_dma_buffer() {
            let mut registers = [0u32; 32];
            registers[(SSTS / 4) as usize] = 0x103;
            registers[(CI / 4) as usize] = 1;
            let mut drive = core::mem::ManuallyDrop::new(AhciDrive {
                registers: registers.as_mut_ptr() as u64,
                port: 31,
                page: 0, // Intentionally unmapped in the host test.
                sectors: 1,
                writable: true,
                failed: false,
            });
            assert_eq!(drive.write_sector_data(0, &[0x5a; 512]), Err(BlockError::WriteFailed));
            assert!(drive.failed);
            assert_ne!(QUARANTINED.load(Ordering::Relaxed) & (1 << 31), 0);
            registers[(CI / 4) as usize] = 0;
            assert_eq!(drive.write_sector_data(0, &[0xa5; 512]), Err(BlockError::WriteFailed));
            assert_eq!(registers[(CI / 4) as usize], 0);
        }

        #[test]
        fn teardown_leaves_the_dma_allocation_pinned_if_a_command_is_pending() {
            let mut registers = [0u32; 32];
            registers[(CI / 4) as usize] = 1;
            registers[(CLB / 4) as usize] = 0x1234_5000;
            drop(AhciDrive {
                registers: registers.as_mut_ptr() as u64,
                port: 30,
                page: 0x1234_5000,
                sectors: 1,
                writable: true,
                failed: true,
            });
            assert_eq!(registers[(CLB / 4) as usize], 0x1234_5000);
            assert_ne!(QUARANTINED.load(Ordering::Relaxed) & (1 << 30), 0);
        }
    }

    #[test]
    fn ahci_layout_covers_the_highest_port() {
        assert_eq!(port_offset(30), 0x1000);
        assert_eq!(port_offset(31) + 0x80, 0x1100);
        assert_eq!(&fis(WRITE, 0x0605_0403_0201)[4..13], &[1, 2, 3, 0x40, 4, 5, 6, 0, 1]);
        assert_eq!(fis(FLUSH, 0)[12], 0);
    }
}
