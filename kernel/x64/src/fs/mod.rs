use core::ops::{Deref, DerefMut};

use mantos_core::block::BlockDevice;
use mantos_core::fat32::Fat32;
use mantos_core::files::FileSystem;
use mantos_core::memory_files::{PageAllocator, WithMemoryFiles};
use mantos_core::mounted::WithMount;

use crate::drivers::ahci::AhciDrive;
use crate::drivers::ata::AtaDrive;
use crate::drivers::ram::RamDisk;

pub enum PcDisk {
    Ahci(AhciDrive),
    Ata(AtaDrive),
    Ram(RamDisk),
}

impl BlockDevice for PcDisk {
    fn sector_count(&self) -> u64 {
        match self {
            Self::Ahci(disk) => disk.sector_count(),
            Self::Ata(disk) => disk.sector_count(),
            Self::Ram(disk) => disk.sector_count(),
        }
    }

    fn flush(&mut self) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ahci(disk) => disk.flush(),
            Self::Ata(disk) => disk.flush(),
            Self::Ram(disk) => disk.flush(),
        }
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut mantos_core::block::Sector) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ahci(disk) => disk.read_sector_data(lba, buffer),
            Self::Ata(disk) => disk.read_sector_data(lba, buffer),
            Self::Ram(disk) => disk.read_sector_data(lba, buffer),
        }
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &mantos_core::block::Sector) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ahci(disk) => disk.write_sector_data(lba, buffer),
            Self::Ata(disk) => disk.write_sector_data(lba, buffer),
            Self::Ram(disk) => disk.write_sector_data(lba, buffer),
        }
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ahci(disk) => disk.read_sectors(lba, buffer),
            Self::Ata(disk) => disk.read_sectors(lba, buffer),
            Self::Ram(disk) => disk.read_sectors(lba, buffer),
        }
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ahci(disk) => disk.write_sectors(lba, buffer),
            Self::Ata(disk) => disk.write_sectors(lba, buffer),
            Self::Ram(disk) => disk.write_sectors(lba, buffer),
        }
    }
}

pub struct PcPages;

impl PageAllocator for PcPages {
    fn allocate_page(&mut self) -> Option<*mut u8> {
        crate::process::physical::allocate_block(0)
    }

    fn free_page(&mut self, page: *mut u8) {
        crate::process::physical::free_block(page, 0);
    }

    fn total_memory(&self) -> u64 {
        crate::process::physical::usable_memory_bytes()
    }
}

/// The boot disk, and a USB stick at `usb` once the `usb` command has found one.
pub type PcFiles = WithMemoryFiles<WithMount<Option<Fat32<PcDisk>>>, PcPages>;
static mut FILE_SYSTEM: PcFiles =
    WithMemoryFiles::new(WithMount::new(None, "usb"), PcPages);

/// Keeps other threads out and preserves the caller's interrupt state.
pub struct FileSystemGuard {
    file_system: &'static mut PcFiles,
}

impl FileSystemGuard {
    pub(crate) fn disk(&mut self) -> Option<&mut Fat32<PcDisk>> {
        self.file_system.inner_mut().inner.as_mut()
    }
}

impl Deref for FileSystemGuard {
    type Target = PcFiles;

    fn deref(&self) -> &Self::Target {
        self.file_system
    }
}

impl DerefMut for FileSystemGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.file_system
    }
}

impl Drop for FileSystemGuard {
    fn drop(&mut self) {
        crate::sched::release();
    }
}

pub fn mount(device: PcDisk) -> bool {
    unsafe {
        (*core::ptr::addr_of_mut!(FILE_SYSTEM)).inner_mut().inner = Fat32::mount_first_valid(device).ok();
        (*core::ptr::addr_of!(FILE_SYSTEM)).inner().inner.is_some()
    }
}

/// Shows the files of a USB stick in `/usb`.
pub fn mount_usb(files: &'static mut dyn FileSystem) {
    crate::sched::hold();
    unsafe { (*core::ptr::addr_of_mut!(FILE_SYSTEM)).inner_mut().mount(files) };
    crate::sched::release();
}

#[cfg(all(not(test), target_os = "none"))]
pub fn flush_disk() {
    if let Some(mut files) = file_system() {
        if let Some(disk) = files.disk() {
            let _ = disk.device_mut().flush();
        }
    }
}

pub fn file_system() -> Option<FileSystemGuard> {
    crate::sched::hold();
    Some(FileSystemGuard {
        file_system: unsafe { &mut *core::ptr::addr_of_mut!(FILE_SYSTEM) },
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::{mount, PcDisk, FILE_SYSTEM};
    use crate::drivers::ram::RamDisk;
    use crate::handoff::RamHandoff;
    use mantos_core::block::SECTOR_SIZE;
    use mantos_core::files::FileSystem;
    use std::vec::Vec;

    fn put16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// A FAT32 partition with `files` empty files in the folder `MANY`.
    fn partition_with_folder(files: usize) -> Vec<u8> {
        const SECTORS: usize = 64;
        let mut disk = std::vec![0; SECTORS * SECTOR_SIZE];
        put16(&mut disk, 11, SECTOR_SIZE as u16);
        disk[13] = 1;
        put16(&mut disk, 14, 1);
        disk[16] = 2;
        put32(&mut disk, 32, SECTORS as u32);
        put32(&mut disk, 36, 1);
        put32(&mut disk, 44, 2);
        put16(&mut disk, 510, 0xaa55);

        // One reserved sector and two FATs, then the root folder and `MANY`.
        let clusters = (files + 2).div_ceil(SECTOR_SIZE / 32);
        for fat in [SECTOR_SIZE, 2 * SECTOR_SIZE] {
            put32(&mut disk, fat + 2 * 4, 0x0fff_ffff);
            for cluster in 3..3 + clusters {
                let next = if cluster + 1 < 3 + clusters { cluster as u32 + 1 } else { 0x0fff_ffff };
                put32(&mut disk, fat + cluster * 4, next);
            }
        }
        let root = 3 * SECTOR_SIZE;
        disk[root..root + 11].copy_from_slice(b"MANY       ");
        disk[root + 11] = 0x10;
        put16(&mut disk, root + 26, 3);
        let folder = 4 * SECTOR_SIZE;
        for (index, name) in [b".          ", b"..         "].into_iter().enumerate() {
            let at = folder + index * 32;
            disk[at..at + 11].copy_from_slice(name);
            disk[at + 11] = 0x10;
        }
        for index in 0..files {
            let at = folder + (index + 2) * 32;
            let name = std::format!("F{index:03}       ");
            disk[at..at + 11].copy_from_slice(name.as_bytes());
            disk[at + 11] = 0x20;
        }
        disk
    }

    #[test]
    fn lists_a_folder_with_more_than_256_entries() {
        let mut memory = partition_with_folder(300);
        let sectors = (memory.len() / SECTOR_SIZE) as u64;
        let handoff = RamHandoff {
            address: 0,
            bytes: memory.len() as u64,
            first_sector: 1,
            copied_sectors: sectors,
            partition_sectors: sectors,
        };
        assert!(mount(PcDisk::Ram(RamDisk::from_memory(memory.as_mut_ptr(), handoff))));

        // Not through `file_system`, which would hold the scheduler of the host.
        let files = unsafe { &mut *core::ptr::addr_of_mut!(FILE_SYSTEM) };
        let mut names = Vec::new();
        assert!(files.list("/MANY", &mut |name, is_directory| {
            assert!(!is_directory);
            names.push(name.to_vec());
        }));
        assert_eq!(names.len(), 300);
        assert_eq!(names[0], b"F000");
        assert_eq!(names[299], b"F299");
        files.inner_mut().inner = None;
    }
}
