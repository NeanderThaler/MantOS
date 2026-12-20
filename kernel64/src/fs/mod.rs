pub mod fat32;
mod lfn;

use core::ops::{Deref, DerefMut};

use crate::arch::x86_64::idt::{irq_restore, irq_save};
use crate::drivers::ata::AtaDrive;

pub use fat32::{DirectoryEntryInfo, Fat32};

static mut FILE_SYSTEM: Option<Fat32<AtaDrive>> = None;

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
