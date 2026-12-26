use core::sync::atomic::{compiler_fence, Ordering};

use mantos_core::block::{BlockDevice, BlockError, Sector};

use crate::drivers::pci;
use crate::process::physical;

const AHCI_CLASS: u32 = 0x0106_01;
const PCI_COMMAND: u8 = 0x04;
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
const PCI_COMMAND_BUS_MASTER: u16 = 1 << 2;

const HBA_GHC: u32 = 0x04;
const HBA_PI: u32 = 0x0c;
const HBA_AE: u32 = 1 << 31;

const PORT_CLB: u32 = 0x00;
const PORT_CLBU: u32 = 0x04;
const PORT_FB: u32 = 0x08;
const PORT_FBU: u32 = 0x0c;
const PORT_IS: u32 = 0x10;
const PORT_IE: u32 = 0x14;
const PORT_CMD: u32 = 0x18;
const PORT_TFD: u32 = 0x20;
const PORT_SIG: u32 = 0x24;
const PORT_SSTS: u32 = 0x28;
const PORT_SERR: u32 = 0x30;
const PORT_SACT: u32 = 0x34;
const PORT_CI: u32 = 0x38;

const CMD_ST: u32 = 1;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
const TFD_ERR: u32 = 1;
const TFD_DRQ: u32 = 1 << 3;
const TFD_DF: u32 = 1 << 5;
const TFD_BSY: u32 = 1 << 7;
const PORT_IS_TFE: u32 = 1 << 30;

const FIS_TYPE_REGISTER_H2D: u8 = 0x27;
const FIS_COMMAND: u8 = 0x80;
const ATA_IDENTIFY: u8 = 0xec;
const ATA_READ_DMA_EXT: u8 = 0x25;
const ATA_WRITE_DMA_EXT: u8 = 0x35;
const ATA_FLUSH_CACHE_EXT: u8 = 0xea;

#[cfg(test)]
const COMMAND_LIST_BYTES: usize = 1024;
const FIS_OFFSET: usize = 0x400;
const COMMAND_TABLE_OFFSET: usize = 0x500;
const COMMAND_TABLE_BYTES: usize = 144;
const DATA_BYTES: usize = 512;
const POLL_LIMIT: usize = 1_000_000;

#[repr(C)]
struct CommandHeader {
    flags: u16,
    prdtl: u16,
    prdbc: u32,
    ctba: u32,
    ctbau: u32,
    reserved: [u32; 4],
}

#[repr(C)]
struct PrdtEntry {
    address_low: u32,
    address_high: u32,
    reserved: u32,
    byte_count: u32,
}

pub struct AhciDrive {
    mmio: u64,
    port: usize,
    command_page: u64,
    data_page: u64,
    sector_count: u64,
}

fn wait(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..POLL_LIMIT {
        if condition() {
            return true;
        }
    }
    false
}

fn word(data: &[u8; DATA_BYTES], index: usize) -> u64 {
    u16::from_le_bytes([data[index * 2], data[index * 2 + 1]]) as u64
}

fn capacity(data: &[u8; DATA_BYTES]) -> u64 {
    let has_48 = word(data, 83) & 0xc400 == 0x4400;
    let words = if has_48 { 100..104 } else { 60..62 };
    words
        .rev()
        .fold(0u64, |value, index| value << 16 | word(data, index))
}

fn valid_lba48(lba: u64, count: u16) -> bool {
    const LIMIT: u64 = 1 << 48;
    count != 0
        && lba < LIMIT
        && lba.checked_add(u64::from(count)).is_some_and(|end| end <= LIMIT)
}

fn register_fis(lba: u64, count: u16, command: u8) -> [u8; 20] {
    let mut fis = [0u8; 20];
    fis[0] = FIS_TYPE_REGISTER_H2D;
    fis[1] = FIS_COMMAND;
    fis[2] = command;
    fis[4] = lba as u8;
    fis[5] = (lba >> 8) as u8;
    fis[6] = (lba >> 16) as u8;
    fis[7] = if command == ATA_IDENTIFY { 0xa0 } else { 0x40 };
    fis[8] = (lba >> 24) as u8;
    fis[9] = (lba >> 32) as u8;
    fis[10] = (lba >> 40) as u8;
    fis[12] = count as u8;
    fis[13] = (count >> 8) as u8;
    fis
}

impl AhciDrive {
    pub fn new() -> Option<Self> {
        let device = pci::find_class(AHCI_CLASS)?;
        let physical_address = pci::memory_bar(&device, 0x24)?;
        let mmio = physical::map_device(physical_address, 0x1000)?;
        pci::write16(
            device.bus,
            device.slot,
            device.function,
            PCI_COMMAND,
            device.command | PCI_COMMAND_MEMORY | PCI_COMMAND_BUS_MASTER,
        );
        let mut drive = Self {
            mmio,
            port: 0,
            command_page: 0,
            data_page: 0,
            sector_count: 0,
        };
        drive.write_mmio(HBA_GHC, drive.read_mmio(HBA_GHC) | HBA_AE);
        let ports = drive.read_mmio(HBA_PI);
        for port in 0..32usize {
            if ports & (1 << port) == 0 {
                continue;
            }
            drive.port = port;
            let status = drive.port_read(PORT_SSTS);
            if status & 0x0f != 3 || (status >> 8) & 0x0f != 1 {
                continue;
            }
            if drive.port_read(PORT_SIG) != 0x0000_0101 {
                continue;
            }
            drive.release_pages();
            let Some(command_page) = physical::allocate_page() else {
                return None;
            };
            let Some(data_page) = physical::allocate_page() else {
                physical::free_page(command_page);
                return None;
            };
            drive.command_page = command_page;
            drive.data_page = data_page;
            if !physical::zero_page(command_page) || !physical::zero_page(data_page) {
                return None;
            }
            if !drive.start_port() {
                drive.release_pages();
                continue;
            }
            let mut identify = [0u8; DATA_BYTES];
            if !drive.identify(&mut identify) {
                drive.release_pages();
                continue;
            }
            drive.sector_count = capacity(&identify);
            if drive.sector_count != 0 {
                return Some(drive);
            }
            drive.release_pages();
        }
        None
    }

    fn release_pages(&mut self) {
        if self.command_page != 0 {
            let command = self.port_read(PORT_CMD);
            self.port_write(PORT_CMD, command & !(CMD_ST | CMD_FRE));
            let _ = wait(|| self.port_read(PORT_CMD) & (CMD_CR | CMD_FR) == 0);
            physical::free_page(self.command_page);
            self.command_page = 0;
        }
        if self.data_page != 0 {
            physical::free_page(self.data_page);
            self.data_page = 0;
        }
    }

    fn read_mmio(&self, offset: u32) -> u32 {
        unsafe { core::ptr::read_volatile((self.mmio + u64::from(offset)) as *const u32) }
    }

    fn write_mmio(&self, offset: u32, value: u32) {
        unsafe { core::ptr::write_volatile((self.mmio + u64::from(offset)) as *mut u32, value) }
    }

    fn port_offset(&self, register: u32) -> u32 {
        0x100 + self.port as u32 * 0x80 + register
    }

    fn port_read(&self, register: u32) -> u32 {
        self.read_mmio(self.port_offset(register))
    }

    fn port_write(&self, register: u32, value: u32) {
        self.write_mmio(self.port_offset(register), value);
    }

    fn command_list(&self) -> *mut CommandHeader {
        (physical::DIRECT_MAP + self.command_page) as *mut CommandHeader
    }

    fn command_table(&self) -> *mut u8 {
        (physical::DIRECT_MAP + self.command_page + COMMAND_TABLE_OFFSET as u64) as *mut u8
    }

    fn data(&self) -> *mut u8 {
        (physical::DIRECT_MAP + self.data_page) as *mut u8
    }

    fn start_port(&mut self) -> bool {
        let command = self.port_read(PORT_CMD);
        self.port_write(PORT_CMD, command & !(CMD_ST | CMD_FRE));
        if !wait(|| self.port_read(PORT_CMD) & (CMD_CR | CMD_FR) == 0) {
            return false;
        }
        let command_list = self.command_page;
        let fis = self.command_page + FIS_OFFSET as u64;
        self.port_write(PORT_CLB, command_list as u32);
        self.port_write(PORT_CLBU, (command_list >> 32) as u32);
        self.port_write(PORT_FB, fis as u32);
        self.port_write(PORT_FBU, (fis >> 32) as u32);
        self.port_write(PORT_IS, u32::MAX);
        self.port_write(PORT_SERR, u32::MAX);
        self.port_write(PORT_IE, 0);
        let command = self.port_read(PORT_CMD);
        self.port_write(PORT_CMD, command | CMD_FRE | CMD_ST);
        wait(|| self.port_read(PORT_CMD) & (CMD_FR | CMD_CR) == CMD_FR | CMD_CR)
    }

    fn identify(&mut self, output: &mut [u8; DATA_BYTES]) -> bool {
        if self.issue(0, 0, ATA_IDENTIFY, DATA_BYTES, false).is_err() {
            return false;
        }
        unsafe { core::ptr::copy_nonoverlapping(self.data(), output.as_mut_ptr(), DATA_BYTES) };
        true
    }

    fn issue(
        &mut self,
        lba: u64,
        count: u16,
        command: u8,
        data_bytes: usize,
        write: bool,
    ) -> Result<(), BlockError> {
        let failure = || if write { BlockError::WriteFailed } else { BlockError::ReadFailed };
        if data_bytes != 0 && data_bytes != DATA_BYTES {
            return Err(failure());
        }
        if command == ATA_FLUSH_CACHE_EXT && (lba != 0 || count != 0) {
            return Err(failure());
        }
        if command != ATA_FLUSH_CACHE_EXT && command != ATA_IDENTIFY
            && !valid_lba48(lba, count)
        {
            return Err(failure());
        }
        if data_bytes != 0 && command != ATA_IDENTIFY
            && (lba >= self.sector_count || u64::from(count) > self.sector_count - lba)
        {
            return Err(BlockError::OutOfBounds);
        }
        if !wait(|| self.port_read(PORT_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
            return Err(failure());
        }
        self.port_write(PORT_IS, u32::MAX);
        self.port_write(PORT_SERR, u32::MAX);
        if !wait(|| self.port_read(PORT_CI) == 0 && self.port_read(PORT_SACT) == 0) {
            return Err(failure());
        }

        let header = self.command_list();
        unsafe { core::ptr::write_bytes(header, 0, 1) };
        let table = self.command_table();
        unsafe { core::ptr::write_bytes(table, 0, COMMAND_TABLE_BYTES) };
        let fis = register_fis(lba, count, command);
        unsafe { core::ptr::copy_nonoverlapping(fis.as_ptr(), table, fis.len()) };
        let table_address = self.command_page + COMMAND_TABLE_OFFSET as u64;
        unsafe {
            (*header).flags = 5 | if write { 1 << 6 } else { 0 };
            (*header).prdtl = u16::from(data_bytes != 0);
            (*header).ctba = table_address as u32;
            (*header).ctbau = (table_address >> 32) as u32;
        }
        if data_bytes != 0 {
            let prdt = unsafe { table.add(128) as *mut PrdtEntry };
            unsafe {
                (*prdt).address_low = self.data_page as u32;
                (*prdt).address_high = (self.data_page >> 32) as u32;
                (*prdt).reserved = 0;
                (*prdt).byte_count = (data_bytes - 1) as u32;
            }
        }
        compiler_fence(Ordering::Release);
        self.port_write(PORT_CI, 1);
        if !wait(|| self.port_read(PORT_CI) & 1 == 0) {
            return Err(if write { BlockError::WriteFailed } else { BlockError::ReadFailed });
        }
        compiler_fence(Ordering::Acquire);
        let failed = self.port_read(PORT_IS) & PORT_IS_TFE != 0
            || self.port_read(PORT_TFD) & (TFD_ERR | TFD_DF) != 0;
        if failed {
            Err(if write { BlockError::WriteFailed } else { BlockError::ReadFailed })
        } else {
            Ok(())
        }
    }

    fn read_data(&mut self, lba: u64, output: &mut [u8]) -> Result<(), BlockError> {
        self.issue(lba, 1, ATA_READ_DMA_EXT, DATA_BYTES, false)?;
        unsafe { core::ptr::copy_nonoverlapping(self.data(), output.as_mut_ptr(), DATA_BYTES) };
        Ok(())
    }

    fn write_data(&mut self, lba: u64, input: &[u8]) -> Result<(), BlockError> {
        unsafe { core::ptr::copy_nonoverlapping(input.as_ptr(), self.data(), DATA_BYTES) };
        self.issue(lba, 1, ATA_WRITE_DMA_EXT, DATA_BYTES, true)
    }
}

impl Drop for AhciDrive {
    fn drop(&mut self) {
        self.release_pages();
    }
}

impl BlockDevice for AhciDrive {
    fn sector_count(&self) -> u64 {
        self.sector_count
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.issue(0, 0, ATA_FLUSH_CACHE_EXT, 0, false)
            .map_err(|_| BlockError::WriteFailed)
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_data(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_data(lba, buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_fis_encodes_lba48_and_count() {
        let fis = register_fis(0x0102_0304_0506_0708, 0x1234, ATA_READ_DMA_EXT);
        assert_eq!(fis[0], FIS_TYPE_REGISTER_H2D);
        assert_eq!(fis[1], FIS_COMMAND);
        assert_eq!(fis[2], ATA_READ_DMA_EXT);
        assert_eq!(&fis[4..7], &[0x08, 0x07, 0x06]);
        assert_eq!(fis[7], 0x40);
        assert_eq!(register_fis(0, 0, ATA_IDENTIFY)[7], 0xa0);
        assert_eq!(&fis[8..11], &[0x05, 0x04, 0x03]);
        assert_eq!(&fis[12..14], &[0x34, 0x12]);
    }

    #[test]
    fn lba48_transfers_stay_inside_the_address_limit() {
        const LIMIT: u64 = 1 << 48;
        assert!(valid_lba48(LIMIT - 1, 1));
        assert!(!valid_lba48(LIMIT, 1));
        assert!(!valid_lba48(LIMIT - 1, 2));
        assert!(!valid_lba48(0, 0));
    }

    #[test]
    fn capacity_uses_lba48_words_when_supported() {
        let mut data = [0u8; DATA_BYTES];
        data[83 * 2..83 * 2 + 2].copy_from_slice(&0x4400u16.to_le_bytes());
        for index in 0..4 {
            let word = 100 + index;
            data[word * 2..word * 2 + 2].copy_from_slice(&((index + 1) as u16).to_le_bytes());
        }
        assert_eq!(capacity(&data), 0x0004_0003_0002_0001);
    }

    #[test]
    fn command_structures_have_ahci_alignment_sizes() {
        assert_eq!(core::mem::size_of::<CommandHeader>(), 32);
        assert_eq!(core::mem::size_of::<PrdtEntry>(), 16);
        assert_eq!(COMMAND_LIST_BYTES, 32 * core::mem::size_of::<CommandHeader>());
        assert_eq!(COMMAND_TABLE_OFFSET % 128, 0);
    }
}
