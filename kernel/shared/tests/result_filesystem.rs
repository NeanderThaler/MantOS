use core::ptr::addr_of_mut;

use mantos_core::files::{
    directory_path, file_path, FileError, FileSystem, RamEntry, RamFileSystem,
};
use mantos_core::kernel_sets::{FileSystemKernelSetFiles, KernelSetFiles, SetError};
use mantos_core::memory_files::{PageAllocator, WithMemoryFiles};
use mantos_core::mounted::WithMount;
use mantos_core::pages::PAGE_SIZE;

const PAGE: usize = PAGE_SIZE as usize;
const ROOT: &[RamEntry] = &[
    RamEntry::file("hello.txt", b"abc"),
    RamEntry::file("empty", b""),
    RamEntry::directory("docs", &[RamEntry::file("readme.txt", b"read")]),
    RamEntry::directory("MantOS", &[]),
];

#[test]
fn ram_result_api_preserves_errors_eof_and_compatibility_results() {
    let mut files = RamFileSystem::new(ROOT);
    let mut output = [0; 8];

    assert_eq!(
        files.read_range_result("missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(
        files.read_range_result("docs", 0, &mut output),
        Err(FileError::IsDirectory)
    );
    assert_eq!(
        files.read_range_result("hello.txt/child", 0, &mut output),
        Err(FileError::NotDirectory)
    );
    assert_eq!(
        files.read_range_result("/../hello.txt", 0, &mut output),
        Err(FileError::InvalidPath)
    );
    assert_eq!(files.read_range_result("hello.txt", 3, &mut output), Ok(0));
    assert_eq!(files.read_range_result("empty", 0, &mut output), Ok(0));
    assert_eq!(files.file_size_result("empty"), Ok(Some(0)));
    assert_eq!(files.file_size_result("missing"), Err(FileError::NotFound));
    assert_eq!(files.file_size_result("docs"), Err(FileError::IsDirectory));
    assert_eq!(files.is_directory_result("missing"), Ok(false));
    assert_eq!(files.is_directory_result("docs"), Ok(true));
    assert_eq!(
        files.is_directory_result("hello.txt"),
        Err(FileError::NotDirectory)
    );
    assert_eq!(
        files.is_directory_result("docs//"),
        Err(FileError::InvalidPath)
    );
    assert_eq!(
        files.list_metadata_result("missing", &mut |_, _, _, _| {}),
        Err(FileError::NotFound)
    );
    assert_eq!(
        files.list_metadata_result("hello.txt", &mut |_, _, _, _| {}),
        Err(FileError::NotDirectory)
    );

    assert_eq!(files.read_range("missing", 0, &mut output), None);
    assert_eq!(files.file_size("missing"), None);
    assert!(!files.is_directory("missing"));
    assert!(!files.list_metadata("missing", &mut |_, _, _, _| {}));
}

struct MockFiles {
    read_error: bool,
    size_error: bool,
    directory_error: bool,
    list_error: bool,
    buffer_error: bool,
}

impl MockFiles {
    const fn new() -> Self {
        Self {
            read_error: false,
            size_error: false,
            directory_error: false,
            list_error: false,
            buffer_error: false,
        }
    }
}

impl FileSystem for MockFiles {
    fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool {
        false
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        _: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        if self.list_error {
            return Err(FileError::Io);
        }
        let path = directory_path(path)?;
        if path == "file" {
            Err(FileError::NotDirectory)
        } else {
            Ok(())
        }
    }

    fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> {
        None
    }

    fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> {
        None
    }

    fn read_range_result(&mut self, path: &str, _: u64, _: &mut [u8]) -> Result<usize, FileError> {
        if self.read_error {
            return Err(FileError::Io);
        }
        if self.buffer_error {
            return Err(FileError::BufferTooSmall);
        }
        let path = file_path(path)?;
        if path == "missing" {
            Err(FileError::NotFound)
        } else {
            Ok(0)
        }
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        if self.size_error {
            return Err(FileError::Io);
        }
        let path = file_path(path)?;
        if path == "missing" {
            Err(FileError::NotFound)
        } else {
            Ok(Some(3))
        }
    }

    fn is_file(&mut self, _: &str) -> bool {
        false
    }

    fn is_directory(&mut self, _: &str) -> bool {
        false
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        if self.directory_error {
            return Err(FileError::Io);
        }
        let path = directory_path(path)?;
        if path == "file" {
            Err(FileError::NotDirectory)
        } else {
            Ok(path.is_empty() || path == "dir")
        }
    }

    fn write(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }
}

#[test]
fn mocks_and_shared_adapter_distinguish_all_result_errors() {
    let mut mock = MockFiles::new();
    let mut output = [0; 4];
    assert_eq!(
        mock.read_range_result("missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    mock.read_error = true;
    assert_eq!(
        mock.read_range_result("data", 0, &mut output),
        Err(FileError::Io)
    );
    mock.read_error = false;
    mock.buffer_error = true;
    assert_eq!(
        mock.read_range_result("data", 0, &mut output),
        Err(FileError::BufferTooSmall)
    );
    mock.buffer_error = false;
    mock.size_error = true;
    assert_eq!(mock.file_size_result("data"), Err(FileError::Io));
    mock.size_error = false;
    mock.directory_error = true;
    assert_eq!(mock.is_directory_result("dir"), Err(FileError::Io));
    mock.directory_error = false;
    mock.list_error = true;
    assert_eq!(
        mock.list_metadata_result("dir", &mut |_, _, _, _| {}),
        Err(FileError::Io)
    );

    let mut mock = MockFiles::new();
    {
        let mut files = FileSystemKernelSetFiles(&mut mock);
        assert_eq!(
            files.read_range("missing", 0, &mut output),
            Err(SetError::NotFound)
        );
    }
    mock.buffer_error = true;
    {
        let mut files = FileSystemKernelSetFiles(&mut mock);
        assert_eq!(
            files.read_range("data", 0, &mut output),
            Err(SetError::BufferTooSmall)
        );
    }
    mock.buffer_error = false;
    mock.read_error = true;
    {
        let mut files = FileSystemKernelSetFiles(&mut mock);
        assert_eq!(files.read_range("data", 0, &mut output), Err(SetError::Io));
    }
}

struct LegacyOnly;

impl FileSystem for LegacyOnly {
    fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool {
        false
    }

    fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> {
        None
    }

    fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> {
        None
    }

    fn is_file(&mut self, _: &str) -> bool {
        false
    }

    fn is_directory(&mut self, _: &str) -> bool {
        false
    }

    fn write(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }
}

#[test]
fn legacy_defaults_do_not_invent_not_found() {
    let mut files = LegacyOnly;
    let mut output = [0; 1];
    assert_eq!(
        files.read_range_result("missing", 0, &mut output),
        Err(FileError::Io)
    );
    assert_eq!(
        files.list_metadata_result("missing", &mut |_, _, _, _| {}),
        Err(FileError::Io)
    );
    assert_eq!(files.is_directory_result("missing"), Err(FileError::Io));
    assert_eq!(files.file_size_result("missing"), Ok(None));
}

#[test]
fn empty_optional_backend_distinguishes_missing_and_invalid_paths() {
    let mut files: Option<RamFileSystem> = None;
    let mut output = [0; 1];
    assert_eq!(
        files.read_range_result("missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(
        files.read_range_result("/../missing", 0, &mut output),
        Err(FileError::InvalidPath)
    );
    assert_eq!(files.file_size_result("missing"), Err(FileError::NotFound));
    assert_eq!(files.is_directory_result("missing"), Ok(false));
    assert_eq!(files.is_directory_result("dir"), Ok(false));
    assert_eq!(files.is_directory_result(""), Ok(true));
    assert_eq!(
        files.is_directory_result("/../"),
        Err(FileError::InvalidPath)
    );
    assert_eq!(
        files.list_metadata_result("missing", &mut |_, _, _, _| {}),
        Err(FileError::NotFound)
    );
    assert_eq!(
        files.list_metadata_result("/../", &mut |_, _, _, _| {}),
        Err(FileError::InvalidPath)
    );
}

struct StackAllocator {
    pages: [[u8; PAGE]; 32],
    next: usize,
}

impl StackAllocator {
    fn new() -> Self {
        Self {
            pages: [[0; PAGE]; 32],
            next: 0,
        }
    }
}

impl PageAllocator for StackAllocator {
    fn allocate_page(&mut self) -> Option<*mut u8> {
        if self.next == self.pages.len() {
            return None;
        }
        let page = self.pages[self.next].as_mut_ptr();
        self.next += 1;
        Some(page)
    }

    fn free_page(&mut self, _: *mut u8) {}

    fn total_memory(&self) -> u64 {
        (self.pages.len() * PAGE) as u64
    }
}

#[test]
fn memory_and_mount_routing_preserve_results_without_heap_allocation() {
    let mut files =
        WithMemoryFiles::new(RamFileSystem::new(ROOT), StackAllocator::new()).keeping_saves(true);
    let mut output = [0; 8];
    assert!(files.write("/tmp/log", b"tmp"));
    assert!(files.write("/tmp/empty", b""));
    assert!(files.write("/saved", b"save"));
    assert_eq!(files.read_range_result("/tmp/log", 0, &mut output), Ok(3));
    assert_eq!(&output[..3], b"tmp");
    assert_eq!(files.read_range_result("/tmp/empty", 0, &mut output), Ok(0));
    assert_eq!(
        files.read_range_result("/tmp/empty", u64::MAX, &mut output),
        Ok(0)
    );
    assert_eq!(files.file_size_result("/tmp/empty"), Ok(Some(0)));
    assert_eq!(files.read_range_result("/saved", 0, &mut output), Ok(4));
    assert_eq!(&output[..4], b"save");
    assert_eq!(files.file_size_result("/saved"), Ok(Some(4)));
    assert_eq!(
        files.read_range_result("/tmp/missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(
        files.read_range_result("/tmp//bad", 0, &mut output),
        Err(FileError::InvalidPath)
    );
    assert_eq!(
        files.read_range_result("/tmp/log/child", 0, &mut output),
        Err(FileError::NotDirectory)
    );
    assert_eq!(files.is_directory_result("/tmp"), Ok(true));
    assert_eq!(files.read_range_result("/hello.txt", 0, &mut output), Ok(3));

    static mut MOUNTED: MockFiles = MockFiles::new();
    let mut mounted = WithMount::new(RamFileSystem::new(ROOT), "sd");
    mounted.mount(unsafe { &mut *addr_of_mut!(MOUNTED) });
    assert_eq!(
        mounted.read_range_result("/sd/card.txt", 0, &mut output),
        Ok(0)
    );
    assert_eq!(mounted.file_size_result("/sd/card.txt"), Ok(Some(3)));
    assert_eq!(mounted.is_directory_result("/sd"), Ok(true));
    assert_eq!(mounted.is_directory_result("/sd/missing"), Ok(false));
    assert_eq!(
        mounted.read_range_result("/sd/missing", 0, &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(
        mounted.read_range_result("/hello.txt", 0, &mut output),
        Ok(3)
    );
    assert_eq!(
        mounted.read_range_result("/sd//card.txt", 0, &mut output),
        Err(FileError::InvalidPath)
    );

    unsafe {
        (*addr_of_mut!(MOUNTED)).read_error = true;
        (*addr_of_mut!(MOUNTED)).size_error = true;
        (*addr_of_mut!(MOUNTED)).directory_error = true;
        (*addr_of_mut!(MOUNTED)).list_error = true;
    }
    assert_eq!(
        mounted.read_range_result("/sd/card.txt", 0, &mut output),
        Err(FileError::Io)
    );
    assert_eq!(mounted.file_size_result("/sd/card.txt"), Err(FileError::Io));
    assert_eq!(mounted.is_directory_result("/sd"), Err(FileError::Io));
    assert_eq!(
        mounted.list_metadata_result("/sd", &mut |_, _, _, _| {}),
        Err(FileError::Io)
    );
}
