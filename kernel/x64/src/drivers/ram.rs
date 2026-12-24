use mantos_core::block::{BlockDevice, BlockError, Sector};

use crate::handoff::RamHandoff;
use crate::process::physical::DIRECT_MAP;

pub struct RamDisk {
    memory: *mut u8,
    first_sector: u64,
    copied_sectors: u64,
    partition_sectors: u64,
}

impl RamDisk {
    pub fn new(handoff: RamHandoff) -> Self {
        Self {
            memory: (DIRECT_MAP + handoff.address) as *mut u8,
            first_sector: handoff.first_sector,
            copied_sectors: handoff.copied_sectors,
            partition_sectors: handoff.partition_sectors,
        }
    }

    #[cfg(test)]
    pub fn from_memory(memory: *mut u8, handoff: RamHandoff) -> Self {
        Self {
            memory,
            first_sector: handoff.first_sector,
            copied_sectors: handoff.copied_sectors,
            partition_sectors: handoff.partition_sectors,
        }
    }

    fn copied_end(&self) -> u64 {
        self.first_sector + self.copied_sectors
    }

    fn sector_count(&self) -> u64 {
        self.first_sector + self.partition_sectors
    }

    fn in_copy(&self, lba: u64) -> bool {
        lba >= self.first_sector && lba < self.copied_end()
    }

    fn offset(&self, lba: u64) -> usize {
        ((lba - self.first_sector) * 512) as usize
    }

    fn synthetic_mbr(buffer: &mut Sector, first_sector: u64, partition_sectors: u64) {
        buffer.fill(0);
        buffer[446 + 4] = 0x0c;
        buffer[446 + 8..446 + 12].copy_from_slice(&(first_sector as u32).to_le_bytes());
        buffer[446 + 12..446 + 16].copy_from_slice(&(partition_sectors as u32).to_le_bytes());
        buffer[510] = 0x55;
        buffer[511] = 0xaa;
    }
}

impl BlockDevice for RamDisk {
    fn sector_count(&self) -> u64 {
        self.sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        if lba == 0 {
            Self::synthetic_mbr(buffer, self.first_sector, self.partition_sectors);
            return Ok(());
        }
        if lba < self.first_sector {
            buffer.fill(0);
            return Ok(());
        }
        if !self.in_copy(lba) {
            return Err(BlockError::ReadFailed);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.memory.add(self.offset(lba)),
                buffer.as_mut_ptr(),
                512,
            );
        }
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        if !self.in_copy(lba) {
            return Err(BlockError::WriteFailed);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                buffer.as_ptr(),
                self.memory.add(self.offset(lba)),
                512,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::RamHandoff;

    fn handoff() -> RamHandoff {
        RamHandoff {
            address: 0x400000,
            bytes: 1024,
            first_sector: 2,
            copied_sectors: 2,
            partition_sectors: 8,
        }
    }

    #[test]
    fn maps_partition_and_rejects_uncopied_sectors() {
        let mut memory = [0u8; 1024];
        memory[..512].fill(0x5a);
        memory[512..].fill(0xa5);
        let mut disk = RamDisk::from_memory(memory.as_mut_ptr(), handoff());
        let mut sector = [0u8; 512];
        disk.read_sector(2, &mut sector).unwrap();
        assert!(sector.iter().all(|byte| *byte == 0x5a));
        disk.read_sector(3, &mut sector).unwrap();
        assert!(sector.iter().all(|byte| *byte == 0xa5));
        assert_eq!(disk.read_sector(4, &mut sector), Err(BlockError::ReadFailed));
        disk.read_sector(0, &mut sector).unwrap();
        assert_eq!(&sector[446 + 8..446 + 12], &2u32.to_le_bytes());
        assert_eq!(&sector[446 + 12..446 + 16], &8u32.to_le_bytes());
    }

    #[test]
    fn writes_only_copied_partition() {
        let mut memory = [0u8; 1024];
        let mut disk = RamDisk::from_memory(memory.as_mut_ptr(), handoff());
        let sector = [0x33u8; 512];
        disk.write_sector(2, &sector).unwrap();
        assert!(memory[..512].iter().all(|byte| *byte == 0x33));
        assert_eq!(disk.write_sector(4, &sector), Err(BlockError::WriteFailed));
        assert_eq!(disk.sector_count(), 10);
    }
}
