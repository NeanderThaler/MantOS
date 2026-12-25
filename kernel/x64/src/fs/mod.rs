use core::ops::{Deref, DerefMut};

use mantos_core::block::BlockDevice;
use mantos_core::files::{FileError, FileSystem};
use mantos_core::memory_files::{PageAllocator, WithMemoryFiles};
use mantos_core::mounted::WithMount;

use crate::drivers::ata::AtaDrive;
use crate::drivers::ram::RamDisk;

pub use mantos_core::fat32::DirectoryEntryInfo;

pub enum PcDisk {
    Ata(AtaDrive),
    Ram(RamDisk),
}

impl BlockDevice for PcDisk {
    fn sector_count(&self) -> u64 {
        match self {
            Self::Ata(disk) => disk.sector_count(),
            Self::Ram(disk) => disk.sector_count(),
        }
    }

    fn flush(&mut self) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ata(disk) => disk.flush(),
            Self::Ram(disk) => disk.flush(),
        }
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut mantos_core::block::Sector) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ata(disk) => disk.read_sector_data(lba, buffer),
            Self::Ram(disk) => disk.read_sector_data(lba, buffer),
        }
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &mantos_core::block::Sector) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ata(disk) => disk.write_sector_data(lba, buffer),
            Self::Ram(disk) => disk.write_sector_data(lba, buffer),
        }
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ata(disk) => disk.read_sectors(lba, buffer),
            Self::Ram(disk) => disk.read_sectors(lba, buffer),
        }
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), mantos_core::block::BlockError> {
        match self {
            Self::Ata(disk) => disk.write_sectors(lba, buffer),
            Self::Ram(disk) => disk.write_sectors(lba, buffer),
        }
    }
}

/// PC compatibility API over the shared FAT32 implementation.
pub struct Fat32<B: BlockDevice>(mantos_core::fat32::Fat32<B>);

impl<B: BlockDevice> Fat32<B> {
    pub fn shared(&mut self) -> &mut mantos_core::fat32::Fat32<B> {
        &mut self.0
    }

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

    pub fn flush(&mut self) -> bool {
        self.0.device_mut().flush().is_ok()
    }

    pub fn copy_file(&mut self, source: &str, destination: &str) -> bool {
        self.0.copy_file(source, destination).is_ok()
    }

    pub fn append_file(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.append_file(path, input).is_ok()
    }

    pub fn file_size(&mut self, path: &str) -> Option<u32> {
        self.0.file_size(path).ok().and_then(|size| u32::try_from(size).ok())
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

    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        self.0.rename(from, to).is_ok()
    }

    pub fn set_length(&mut self, path: &str, length: u64) -> bool {
        self.0.set_length(path, length).is_ok()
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

/// The boot disk, and a USB stick at `usb` once the `usb` command has found one.
pub type PcFiles = WithMemoryFiles<WithMount<Option<Fat32<PcDisk>>>, PcPages>;
static mut FILE_SYSTEM: PcFiles =
    WithMemoryFiles::new(WithMount::new(None, "usb"), PcPages);

/// Used through [`file_system`], so that only one thread needs the list of entries.
impl<B: BlockDevice> FileSystem for Fat32<B> {
    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        FileSystem::list_metadata_result(&mut self.0, path, entry)
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), mantos_core::files::FileError> {
        FileSystem::folder_read(&mut self.0, path, cursor, entry)
    }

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
        self.read_range_result(path, offset, output).ok()
    }

    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        FileSystem::read_range_result(&mut self.0, path, offset, output)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        FileSystem::file_size_result(&mut self.0, path)
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        FileSystem::file_time(&mut self.0, path)
    }

    fn set_time(&mut self, time: u64) {
        FileSystem::set_time(&mut self.0, time);
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.write_file(path, input)
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        Fat32::append_file(self, path, input)
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        self.0.write_at(path, offset, input).is_ok()
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        self.0.identity(path)
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.file_exists(path)
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        FileSystem::is_directory_result(&mut self.0, path)
    }

    fn delete(&mut self, path: &str) -> bool {
        self.delete_file(path)
    }

    fn create_directory(&mut self, path: &str) -> bool {
        Fat32::create_directory(self, path)
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        Fat32::rename(self, from, to)
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        Fat32::set_length(self, path, length)
    }
}

/// Keeps other threads out and preserves the caller's interrupt state.
pub struct FileSystemGuard {
    file_system: &'static mut PcFiles,
}

impl FileSystemGuard {
    pub(crate) fn disk(&mut self) -> Option<&mut Fat32<PcDisk>> {
        self.file_system.inner_mut().inner.as_mut()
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

    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        self.file_system.rename(from, to)
    }

    pub fn set_length(&mut self, path: &str, length: u64) -> bool {
        self.file_system.set_length(path, length)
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
        (*core::ptr::addr_of_mut!(FILE_SYSTEM)).inner_mut().inner = Fat32::mount(device);
        (*core::ptr::addr_of!(FILE_SYSTEM)).inner().inner.is_some()
    }
}

/// Shows the files of a USB stick in `/usb`.
pub fn mount_usb(files: &'static mut dyn FileSystem) {
    crate::sched::hold();
    unsafe { (*core::ptr::addr_of_mut!(FILE_SYSTEM)).inner_mut().mount(files) };
    crate::sched::release();
}

pub fn flush_disk() {
    if let Some(mut files) = file_system() {
        if let Some(disk) = files.disk() {
            let _ = disk.flush();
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

    use super::Fat32;
    use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
    use mantos_core::files::{FileError, FileSystem, RamFileSystem};
    use mantos_core::mounted::WithMount;
    use mantos_core::partition::Partition;
    use std::boxed::Box;
    use std::vec::Vec;

    struct MockDevice {
        sectors: Vec<Sector>,
        fail_read_lba: Option<u64>,
    }

    fn put16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    impl MockDevice {
        fn new() -> Self {
            let mut sectors = std::vec![[0; SECTOR_SIZE]; 65];
            let bpb = &mut sectors[1];
            bpb[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
            put16(bpb, 11, SECTOR_SIZE as u16);
            bpb[13] = 1;
            put16(bpb, 14, 1);
            bpb[16] = 2;
            put32(bpb, 32, 64);
            put32(bpb, 36, 1);
            put32(bpb, 44, 2);
            bpb[510] = 0x55;
            bpb[511] = 0xaa;

            for fat_lba in [2, 3] {
                put32(&mut sectors[fat_lba], 2 * 4, 0x0fff_ffff);
                put32(&mut sectors[fat_lba], 3 * 4, 0x0fff_ffff);
            }
            let root = &mut sectors[4];
            root[..11].copy_from_slice(b"HELLO   TXT");
            root[11] = 0x20;
            put16(root, 26, 3);
            put32(root, 28, 3);
            sectors[5][..3].copy_from_slice(b"abc");
            Self {
                sectors,
                fail_read_lba: None,
            }
        }
    }

    impl BlockDevice for MockDevice {
        fn sector_count(&self) -> u64 {
            self.sectors.len() as u64
        }

        fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            if self.fail_read_lba == Some(lba) {
                return Err(BlockError::ReadFailed);
            }
            let source = self
                .sectors
                .get(lba as usize)
                .ok_or(BlockError::OutOfBounds)?;
            buffer.copy_from_slice(source);
            Ok(())
        }

        fn write_sector_data(&mut self, _: u64, _: &Sector) -> Result<(), BlockError> {
            Err(BlockError::WriteUnsupported)
        }
    }

    fn mounted() -> Fat32<MockDevice> {
        let partition = Partition::new(0, 0x0c, 1, 64).unwrap();
        Fat32(mantos_core::fat32::Fat32::mount_partition(MockDevice::new(), partition).unwrap())
    }

    #[test]
    fn pc_result_adapter_distinguishes_missing_files_and_io_errors() {
        let mut files = mounted();
        let mut output = [0; 4];
        assert_eq!(
            files.read_range_result("missing", 0, &mut output),
            Err(FileError::NotFound)
        );
        assert_eq!(files.file_size_result("missing"), Err(FileError::NotFound));
        assert_eq!(files.is_directory_result("missing"), Ok(false));
        assert_eq!(
            files.list_metadata_result("missing", &mut |_, _, _, _| {}),
            Err(FileError::NotFound)
        );

        let mut files = mounted();
        files.shared().device_mut().fail_read_lba = Some(4);
        assert_eq!(
            files.read_range_result("HELLO.TXT", 0, &mut output),
            Err(FileError::Io)
        );
        assert_eq!(files.file_size_result("HELLO.TXT"), Err(FileError::Io));
        assert_eq!(files.is_directory_result("missing"), Err(FileError::Io));
        assert_eq!(
            files.list_metadata_result("", &mut |_, _, _, _| {}),
            Err(FileError::Io)
        );
    }

    #[test]
    fn pc_result_adapter_routes_mount_results() {
        let mounted_files = Box::leak(Box::new(mounted()));
        let mut files = WithMount::new(RamFileSystem::new(&[]), "sd");
        files.mount(mounted_files);
        let mut output = [0; 4];
        assert_eq!(
            files.read_range_result("/sd/HELLO.TXT", 0, &mut output),
            Ok(3)
        );
        assert_eq!(&output[..3], b"abc");
        assert_eq!(
            files.read_range_result("/sd/missing", 0, &mut output),
            Err(FileError::NotFound)
        );
        assert_eq!(files.is_directory_result("/sd"), Ok(true));

        let mut broken = mounted();
        broken.shared().device_mut().fail_read_lba = Some(4);
        let mut routed = WithMount::new(RamFileSystem::new(&[]), "sd");
        routed.mount(Box::leak(Box::new(broken)));
        assert_eq!(
            routed.read_range_result("/sd/HELLO.TXT", 0, &mut output),
            Err(FileError::Io)
        );
    }
}
