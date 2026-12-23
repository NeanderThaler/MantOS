use core::ops::{Deref, DerefMut};

use mantos_core::block::BlockDevice;
use mantos_core::files::FileSystem;
use mantos_core::memory_files::{PageAllocator, WithMemoryFiles};

use crate::arch::x86_64::idt::{irq_restore, irq_save};
use crate::drivers::ata::AtaDrive;

pub use mantos_core::fat32::DirectoryEntryInfo;

/// PC compatibility API over the shared FAT32 implementation.
pub struct Fat32<B: BlockDevice>(mantos_core::fat32::Fat32<B>);

impl<B: BlockDevice> Fat32<B> {
    pub fn mount(device: B) -> Option<Self> {
        mantos_core::fat32::Fat32::mount_first_valid(device)
            .ok()
            .map(Self)
    }

    pub fn read_file(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.0.read_file(path, output).ok()
    }

    pub fn read_file_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Option<usize> {
        self.0.read_file_range(path, offset, output).ok()
    }

    pub fn list_directory(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Option<usize> {
        self.0.list_directory(path, output).ok()
    }

    pub fn write_file(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.write_file(path, input).is_ok()
    }

    pub fn append_file(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.append_file(path, input).is_ok()
    }

    pub fn file_exists(&mut self, path: &str) -> bool {
        self.0.file_exists(path)
    }

    pub fn directory_exists(&mut self, path: &str) -> bool {
        self.0.directory_exists(path)
    }

    pub fn delete_file(&mut self, path: &str) -> bool {
        self.0.delete_file(path).is_ok()
    }

    pub fn create_directory(&mut self, path: &str) -> bool {
        self.0.create_directory(path).is_ok()
    }
}

const MAX_DIRECTORY_ENTRIES: usize = 256;

static mut DIRECTORY_ENTRIES: [DirectoryEntryInfo; MAX_DIRECTORY_ENTRIES] =
    [DirectoryEntryInfo::EMPTY; MAX_DIRECTORY_ENTRIES];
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

pub type PcDevice = AtaDrive;
pub type PcFiles = WithMemoryFiles<Option<Fat32<PcDevice>>, PcPages>;
static mut FILE_SYSTEM: PcFiles = WithMemoryFiles::new(None, PcPages);

/// Used through [`file_system`], so that only one thread needs the list of entries.
impl FileSystem for Fat32<PcDevice> {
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

    fn delete(&mut self, path: &str) -> bool {
        self.delete_file(path)
    }

    fn create_directory(&mut self, path: &str) -> bool {
        Fat32::create_directory(self, path)
    }
}

/// Disables preemption for the lifetime of the single mutable filesystem guard.
pub struct FileSystemGuard {
    file_system: &'static mut PcFiles,
    flags: u64,
}

impl FileSystemGuard {
    fn disk(&mut self) -> Option<&mut Fat32<PcDevice>> {
        self.file_system.inner_mut().as_mut()
    }

    pub fn read_file(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.file_system.read(path, output)
    }

    pub fn read_file_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Option<usize> {
        self.file_system.read_range(path, offset, output)
    }

    pub fn list_directory(
        &mut self,
        path: &str,
        output: &mut [DirectoryEntryInfo],
    ) -> Option<usize> {
        self.disk()?.list_directory(path, output)
    }

    pub fn write_file(&mut self, path: &str, input: &[u8]) -> bool {
        self.file_system.write(path, input)
    }

    pub fn append_file(&mut self, path: &str, input: &[u8]) -> bool {
        self.disk().is_some_and(|disk| disk.append_file(path, input))
    }

    pub fn file_exists(&mut self, path: &str) -> bool {
        self.file_system.is_file(path)
    }

    pub fn directory_exists(&mut self, path: &str) -> bool {
        self.file_system.is_directory(path)
    }

    pub fn create_directory(&mut self, path: &str) -> bool {
        self.file_system.create_directory(path)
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
        irq_restore(self.flags);
    }
}

pub fn mount(device: AtaDrive) -> bool {
    unsafe {
        *(*core::ptr::addr_of_mut!(FILE_SYSTEM)).inner_mut() = Fat32::mount(device);
        (*core::ptr::addr_of!(FILE_SYSTEM)).inner().is_some()
    }
}

pub fn file_system() -> Option<FileSystemGuard> {
    let flags = irq_save();
    Some(FileSystemGuard {
        file_system: unsafe { &mut *core::ptr::addr_of_mut!(FILE_SYSTEM) },
        flags,
    })
}
