use core::arch::asm;

use crate::drivers::port::{inb, outb};
use mantos_core::block::{BlockDevice, BlockError, Sector};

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
const STATUS_BSY: u8 = 0x80;

const READ_SECTORS: u8 = 0x20;
const WRITE_SECTORS: u8 = 0x30;
const CACHE_FLUSH: u8 = 0xe7;
const IDENTIFY: u8 = 0xec;

const MAX_LBA_28BIT: u64 = 0x0fff_ffff;
const POLL_LIMIT: usize = 1_000_000;

pub struct AtaDrive {
    sector_count: u64,
}

impl AtaDrive {
    pub fn new() -> Self {
        Self {
            sector_count: u64::MAX,
        }
    }

    pub fn init(&mut self) {
        // Polling is used, so disable device interrupts.
        outb(CONTROL, 0x02);
        self.sector_count = self.read_capacity().unwrap_or(u64::MAX);
    }

    pub fn read_sector(&mut self, lba: u64, buffer: &mut [u8; 512]) -> bool {
        if !self.begin_transfer(lba, READ_SECTORS) || !self.wait_for_drq() {
            return false;
        }

        for bytes in buffer.chunks_exact_mut(2) {
            let word = inw(DATA);
            bytes[0] = word as u8;
            bytes[1] = (word >> 8) as u8;
        }

        true
    }

    pub fn write_sector(&mut self, lba: u64, buffer: &[u8; 512]) -> bool {
        if !self.begin_transfer(lba, WRITE_SECTORS) || !self.wait_for_drq() {
            return false;
        }

        for bytes in buffer.chunks_exact(2) {
            outw(DATA, u16::from_le_bytes([bytes[0], bytes[1]]));
        }

        self.wait_not_busy() && inb(STATUS) & STATUS_ERR == 0
    }

    fn flush_cache(&mut self) -> bool {
        if !self.wait_not_busy() {
            return false;
        }
        outb(COMMAND, CACHE_FLUSH);
        self.delay_400ns();
        self.wait_not_busy() && inb(STATUS) & STATUS_ERR == 0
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
        let word = |index: usize| {
            u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]) as u64
        };
        // Bit 10 of word 83 tells whether the drive knows 48-bit addresses.
        let has_48 = word(83) & 0xc400 == 0x4400;
        let words = if has_48 { 100..104 } else { 60..62 };
        let count = words
            .rev()
            .fold(0u64, |count, index| count << 16 | word(index));
        (count != 0).then_some(count)
    }

    fn begin_transfer(&mut self, lba: u64, command: u8) -> bool {
        if lba > MAX_LBA_28BIT || !self.wait_not_busy() {
            return false;
        }

        outb(DRIVE_HEAD, 0xe0 | ((lba >> 24) as u8 & 0x0f));
        self.delay_400ns();
        outb(SECTOR_COUNT, 1);
        outb(LBA_LOW, lba as u8);
        outb(LBA_MID, (lba >> 8) as u8);
        outb(LBA_HIGH, (lba >> 16) as u8);
        outb(COMMAND, command);
        self.delay_400ns();

        true
    }

    fn wait_not_busy(&mut self) -> bool {
        for _ in 0..POLL_LIMIT {
            if inb(STATUS) & STATUS_BSY == 0 {
                return true;
            }
        }

        false
    }

    fn wait_for_drq(&mut self) -> bool {
        for _ in 0..POLL_LIMIT {
            let status = inb(STATUS);

            if status & STATUS_BSY != 0 {
                continue;
            }
            if status & STATUS_ERR != 0 {
                return false;
            }
            if status & STATUS_DRQ != 0 {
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
}
