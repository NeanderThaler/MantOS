use core::arch::asm;

use crate::drivers::port::{inb, outb};
use mantos_core::block::{validate_sectors, BlockDevice, BlockError, Sector, SECTOR_SIZE};

const DATA: u16 = 0x1f0;
const SECTOR_COUNT: u16 = 0x1f2;
const LBA_LOW: u16 = 0x1f3;
const LBA_MID: u16 = 0x1f4;
const LBA_HIGH: u16 = 0x1f5;
const DRIVE_HEAD: u16 = 0x1f6;
const STATUS: u16 = 0x1f7;
const COMMAND: u16 = 0x1f7;
const CONTROL: u16 = 0x3f6;

const STATUS_ERR: u8 = 0x01;
const STATUS_DRQ: u8 = 0x08;
const STATUS_DF: u8 = 0x20;
const STATUS_BSY: u8 = 0x80;

const READ_SECTORS: u8 = 0x20;
const WRITE_SECTORS: u8 = 0x30;
const READ_SECTORS_EXT: u8 = 0x24;
const WRITE_SECTORS_EXT: u8 = 0x34;
const CACHE_FLUSH: u8 = 0xe7;
const CACHE_FLUSH_EXT: u8 = 0xea;
const IDENTIFY: u8 = 0xec;

const MAX_LBA_28BIT: u64 = 0x0fff_ffff;
const MAX_RUN: usize = 256;
const POLL_LIMIT: usize = 1_000_000;

pub struct AtaDrive {
    sector_count: u64,
    lba48: bool,
}

fn status_failed(status: u8) -> bool {
    status & (STATUS_ERR | STATUS_DF) != 0
}

impl AtaDrive {
    pub fn new() -> Self {
        Self {
            sector_count: u64::MAX,
            lba48: false,
        }
    }

    pub fn init(&mut self) {
        // Polling is used, so disable device interrupts.
        outb(CONTROL, 0x02);
        self.sector_count = self.read_capacity().unwrap_or(u64::MAX);
    }

    pub fn read_sector(&mut self, lba: u64, buffer: &mut [u8; 512]) -> bool {
        self.read_run(lba, buffer)
    }

    pub fn write_sector(&mut self, lba: u64, buffer: &[u8; 512]) -> bool {
        self.write_run(lba, buffer)
    }

    pub fn read_run(&mut self, lba: u64, buffer: &mut [u8]) -> bool {
        if buffer.len() % SECTOR_SIZE != 0 {
            return false;
        }
        let command = if self.lba48 {
            READ_SECTORS_EXT
        } else {
            READ_SECTORS
        };
        let mut offset = 0usize;
        while offset < buffer.len() {
            let maximum = self.run_limit();
            let count = ((buffer.len() - offset) / SECTOR_SIZE).min(maximum);
            if !self.begin_transfer(lba + (offset / SECTOR_SIZE) as u64, count, command) {
                return false;
            }
            for index in 0..count {
                if !self.wait_for_drq() {
                    return false;
                }
                let start = offset + index * SECTOR_SIZE;
                for bytes in buffer[start..start + SECTOR_SIZE].chunks_exact_mut(2) {
                    let word = inw(DATA);
                    bytes[0] = word as u8;
                    bytes[1] = (word >> 8) as u8;
                }
            }
            if !self.wait_for_completion() {
                return false;
            }
            offset += count * SECTOR_SIZE;
        }
        true
    }

    pub fn write_run(&mut self, lba: u64, buffer: &[u8]) -> bool {
        if buffer.len() % SECTOR_SIZE != 0 {
            return false;
        }
        let command = if self.lba48 {
            WRITE_SECTORS_EXT
        } else {
            WRITE_SECTORS
        };
        let mut offset = 0usize;
        while offset < buffer.len() {
            let maximum = self.run_limit();
            let count = ((buffer.len() - offset) / SECTOR_SIZE).min(maximum);
            if !self.begin_transfer(lba + (offset / SECTOR_SIZE) as u64, count, command) {
                return false;
            }
            for index in 0..count {
                if !self.wait_for_drq() {
                    return false;
                }
                let start = offset + index * SECTOR_SIZE;
                for bytes in buffer[start..start + SECTOR_SIZE].chunks_exact(2) {
                    outw(DATA, u16::from_le_bytes([bytes[0], bytes[1]]));
                }
            }
            if !self.wait_for_completion() {
                return false;
            }
            offset += count * SECTOR_SIZE;
        }
        true
    }

    fn flush_cache(&mut self) -> bool {
        if !self.wait_not_busy() {
            return false;
        }
        outb(
            COMMAND,
            if self.lba48 {
                CACHE_FLUSH_EXT
            } else {
                CACHE_FLUSH
            },
        );
        self.delay_400ns();
        self.wait_not_busy() && !status_failed(inb(STATUS))
    }

    fn read_capacity(&mut self) -> Option<u64> {
        if !self.wait_not_busy() {
            return None;
        }
        outb(DRIVE_HEAD, 0xa0);
        self.delay_400ns();
        outb(COMMAND, IDENTIFY);
        self.delay_400ns();
        if !self.wait_for_drq() {
            return None;
        }

        let mut data = [0u8; 512];
        for bytes in data.chunks_exact_mut(2) {
            let word = inw(DATA);
            bytes[0] = word as u8;
            bytes[1] = (word >> 8) as u8;
        }
        let word = |index: usize| u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]) as u64;
        // Bit 10 of word 83 tells whether the drive knows 48-bit addresses.
        let has_48 = word(83) & 0xc400 == 0x4400;
        self.lba48 = has_48;
        let words = if has_48 { 100..104 } else { 60..62 };
        let count = words
            .rev()
            .fold(0u64, |count, index| count << 16 | word(index));
        (count != 0).then_some(count)
    }

    fn run_limit(&self) -> usize {
        if self.lba48 { MAX_RUN } else { 255 }
    }

    fn begin_transfer(&mut self, lba: u64, count: usize, command: u8) -> bool {
        let Some(end) = lba.checked_add(count as u64) else {
            return false;
        };
        let within_limit = if self.lba48 {
            end <= (1u64 << 48) && count <= self.run_limit()
        } else {
            lba <= MAX_LBA_28BIT && end <= (1u64 << 28) && count <= self.run_limit()
        };
        if !within_limit || !self.wait_not_busy() {
            return false;
        }

        if self.lba48 {
            outb(DRIVE_HEAD, 0x40);
            self.delay_400ns();
            outb(SECTOR_COUNT, (count >> 8) as u8);
            outb(LBA_LOW, (lba >> 24) as u8);
            outb(LBA_MID, (lba >> 32) as u8);
            outb(LBA_HIGH, (lba >> 40) as u8);
            outb(SECTOR_COUNT, count as u8);
            outb(LBA_LOW, lba as u8);
            outb(LBA_MID, (lba >> 8) as u8);
            outb(LBA_HIGH, (lba >> 16) as u8);
        } else {
            outb(DRIVE_HEAD, 0xe0 | ((lba >> 24) as u8 & 0x0f));
            self.delay_400ns();
            outb(SECTOR_COUNT, count as u8);
            outb(LBA_LOW, lba as u8);
            outb(LBA_MID, (lba >> 8) as u8);
            outb(LBA_HIGH, (lba >> 16) as u8);
        }
        outb(COMMAND, command);
        self.delay_400ns();

        true
    }

    fn wait_not_busy(&mut self) -> bool {
        for _ in 0..POLL_LIMIT {
            let status = inb(STATUS);
            if status_failed(status) {
                return false;
            }
            if status & STATUS_BSY == 0 {
                return true;
            }
        }

        false
    }

    fn wait_for_drq(&mut self) -> bool {
        for _ in 0..POLL_LIMIT {
            let status = inb(STATUS);

            if status_failed(status) {
                return false;
            }
            if status & STATUS_BSY != 0 {
                continue;
            }
            if status & STATUS_DRQ != 0 {
                return true;
            }
        }

        false
    }

    fn wait_for_completion(&mut self) -> bool {
        for _ in 0..POLL_LIMIT {
            let status = inb(STATUS);
            if status_failed(status) {
                return false;
            }
            if status & (STATUS_BSY | STATUS_DRQ) == 0 {
                return true;
            }
        }
        false
    }

    fn delay_400ns(&mut self) {
        // Four alternate-status reads provide the ATA-required 400 ns delay.
        for _ in 0..4 {
            inb(CONTROL);
        }
    }
}

fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe {
        asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack));
    }
    value
}

fn outw(port: u16, value: u16) {
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_fault_is_an_error_even_while_busy() {
        for status in [STATUS_ERR, STATUS_DF, STATUS_ERR | STATUS_DF, STATUS_BSY | STATUS_DF] {
            assert!(status_failed(status), "status {status:#x}");
        }
        assert!(!status_failed(0));
        assert!(!status_failed(STATUS_DRQ));
        assert!(!status_failed(STATUS_BSY));
    }
}

impl BlockDevice for AtaDrive {
    fn sector_count(&self) -> u64 {
        self.sector_count
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        if self.flush_cache() {
            Ok(())
        } else {
            Err(BlockError::WriteFailed)
        }
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        if AtaDrive::read_sector(self, lba, buffer) {
            Ok(())
        } else {
            Err(BlockError::ReadFailed)
        }
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        if AtaDrive::write_sector(self, lba, buffer) {
            Ok(())
        } else {
            Err(BlockError::WriteFailed)
        }
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        if AtaDrive::read_run(self, lba, buffer) {
            Ok(())
        } else {
            Err(BlockError::ReadFailed)
        }
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        if AtaDrive::write_run(self, lba, buffer) {
            Ok(())
        } else {
            Err(BlockError::WriteFailed)
        }
    }
}
