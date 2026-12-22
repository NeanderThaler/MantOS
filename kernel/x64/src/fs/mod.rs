pub mod fat32;
mod lfn;

use core::ops::{Deref, DerefMut};

use mantos_core::files::FileSystem;

use crate::arch::x86_64::idt::{irq_restore, irq_save};
use crate::drivers::ata::AtaDrive;

pub use fat32::{DirectoryEntryInfo, Fat32};

const MAX_DIRECTORY_ENTRIES: usize = 256;

static mut DIRECTORY_ENTRIES: [DirectoryEntryInfo; MAX_DIRECTORY_ENTRIES] =
    [DirectoryEntryInfo::EMPTY; MAX_DIRECTORY_ENTRIES];
static mut FILE_SYSTEM: Option<Fat32<AtaDrive>> = None;

/// Used through [`file_system`], so that only one thread needs the list of entries.
impl FileSystem for Fat32<AtaDrive> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        const DIRECTORY: u8 = 0x10;
        let entries = unsafe { &mut *core::ptr::addr_of_mut!(DIRECTORY_ENTRIES) };
        let Some(count) = self.list_directory(path, entries) else {
            return false;
        };
        for item in &entries[..count] {
            entry(&item.name[..item.name_len], item.attributes & DIRECTORY != 0);
        }
        true
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.read_file(path, output)
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.read_file_range(path, offset, output)
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.write_file(path, input)
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.file_exists(path)
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.directory_exists(path)
    }
}

/// Disables preemption for the lifetime of the single mutable filesystem guard.
pub struct FileSystemGuard {
    file_system: &'static mut Fat32<AtaDrive>,
    flags: u64,
}

impl Deref for FileSystemGuard {
    type Target = Fat32<AtaDrive>;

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
        irq_restore(self.flags);
    }
}

pub fn mount(device: AtaDrive) -> bool {
    unsafe {
        FILE_SYSTEM = Fat32::mount(device);
        FILE_SYSTEM.is_some()
    }
}

pub fn file_system() -> Option<FileSystemGuard> {
    let flags = irq_save();
    unsafe {
        match FILE_SYSTEM.as_mut() {
            Some(file_system) => Some(FileSystemGuard { file_system, flags }),
            None => {
                irq_restore(flags);
                None
            }
        }
    }
}
