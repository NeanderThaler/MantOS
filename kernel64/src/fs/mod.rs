pub mod fat32;
mod lfn;

use crate::drivers::ata::AtaDrive;

pub use fat32::{DirectoryEntryInfo, Fat32};

static mut FILE_SYSTEM: Option<Fat32<AtaDrive>> = None;

pub fn mount(device: AtaDrive) -> bool {
    unsafe {
        FILE_SYSTEM = Fat32::mount(device);
        FILE_SYSTEM.is_some()
    }
}

pub fn file_system() -> Option<&'static mut Fat32<AtaDrive>> {
    unsafe { FILE_SYSTEM.as_mut() }
}
