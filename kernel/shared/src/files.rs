//! Allocation-free read-only filesystem access.
//!
//! Filesystems may copy file data into a caller-provided buffer through
//! [`ReadOnlyFileSystem`]. In-memory filesystems can additionally use [`open`](RamFileSystem::open)
//! to borrow the original immutable file data without copying it.

pub const FOLDER_END: u64 = u64::MAX;
pub const fn folder_mount_cursor(id: u8) -> u64 {
    (id as u64) << 56 | 1
}

/// An error reported by a read-only filesystem operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileError {
    InvalidPath,
    NotFound,
    NotDirectory,
    IsDirectory,
    BufferTooSmall,
    OutputTooSmall,
    Io,
    Corrupt,
}

/// Metadata for one directory entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectoryEntry<'a> {
    pub name: &'a str,
    pub is_dir: bool,
    pub file_size: usize,
}

impl<'a> DirectoryEntry<'a> {
    pub const EMPTY: Self = Self {
        name: "",
        is_dir: false,
        file_size: 0,
    };
}

/// Buffered read and directory-list operations shared by filesystem backends.
///
/// The associated entry type lets block-backed filesystems retain their native
/// metadata while in-memory filesystems can borrow entry names directly.
pub trait ReadOnlyFileSystem {
    type Entry;

    /// Reads a complete file into `output`.
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<usize, FileError>;

    /// Lists a directory into `output`, returning the number of entries written.
    fn list(&mut self, path: &str, output: &mut [Self::Entry]) -> Result<usize, FileError>;
}

/// The most bytes of one read of [`read_whole`]. A disk driver may keep
/// interrupts off for one read.
const READ_STEP: usize = 32 * 1024;
/// The longest path of a file of [`read_set`].
const SET_PATH: usize = 96;

/// Reads the whole file `path` into `output` and returns its length. A longer
/// file is [`FileError::BufferTooSmall`]; one which changes its length while it
/// is read is [`FileError::Io`]. `beat` is called after each part, so that a slow
/// disk does not look like a hang.
pub fn read_whole(
    files: &mut dyn FileSystem,
    path: &str,
    output: &mut [u8],
    beat: &mut dyn FnMut(),
) -> Result<usize, FileError> {
    let size = files.file_size_result(path)?;
    if size.is_some_and(|size| size > output.len() as u64) {
        return Err(FileError::BufferTooSmall);
    }
    let mut length = 0;
    while length < output.len() {
        let end = output.len().min(length + READ_STEP);
        let part = &mut output[length..end];
        let count = files.read_range_result(path, length as u64, part)?;
        if count > part.len() {
            return Err(FileError::BufferTooSmall);
        }
        if count == 0 {
            break;
        }
        length += count;
        beat();
    }
    let mut extra = [0];
    if size.is_some_and(|size| size != length as u64)
        || files.read_range_result(path, length as u64, &mut extra)? != 0
    {
        return Err(FileError::Io);
    }
    Ok(length)
}

/// One file of a set for [`read_set`].
pub struct SetFile<'a> {
    pub name: &'a str,
    /// Its size is the most which the file may have.
    pub buffer: &'a mut [u8],
    /// The length of the file, once read.
    pub length: usize,
}

/// Reads the files of `set`, all from the first of `folders` which holds every
/// one of them: the current version first, then its fallbacks. Files of
/// different folders are never mixed. An empty file is not accepted.
///
/// `rejected` gets the folder, the name and the error of the file which made a
/// folder unusable, or `None` for an empty file. Returns the index of the folder
/// which was read.
pub fn read_set(
    files: &mut dyn FileSystem,
    folders: &[&str],
    set: &mut [SetFile],
    beat: &mut dyn FnMut(),
    rejected: &mut dyn FnMut(&str, &str, Option<FileError>),
) -> Option<usize> {
    'folders: for (index, &folder) in folders.iter().enumerate() {
        for file in set.iter_mut() {
            let mut path = [0; SET_PATH];
            let result = match join(folder, file.name, &mut path) {
                Some(path) => read_whole(files, path, file.buffer, beat),
                None => Err(FileError::InvalidPath),
            };
            match result {
                Ok(length) if length > 0 => file.length = length,
                result => {
                    rejected(folder, file.name, result.err());
                    continue 'folders;
                }
            }
        }
        return Some(index);
    }
    None
}

fn join<'a>(folder: &str, name: &str, output: &'a mut [u8]) -> Option<&'a str> {
    let length = folder.len() + 1 + name.len();
    let output = output.get_mut(..length)?;
    output[..folder.len()].copy_from_slice(folder.as_bytes());
    output[folder.len()] = b'/';
    output[folder.len() + 1..].copy_from_slice(name.as_bytes());
    core::str::from_utf8(output).ok()
}

/// The files that programs can use.
pub trait FileSystem {
    /// Whether this mount is currently visible. This is a nonblocking query.
    fn is_mounted(&self) -> bool {
        true
    }
    /// Reports the name of each entry and whether it is a directory. Returns
    /// `false` if there is no such directory.
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool;
    /// Reports entry metadata when the filesystem has it.
    fn list_metadata(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> bool {
        self.list(path, &mut |name, is_dir| entry(name, is_dir, 0, 0))
    }
    /// Lists entry metadata without hiding path and I/O errors from legacy
    /// implementations. Implementations with detailed errors should override
    /// this method and make [`FileSystem::list_metadata`] a compatibility wrapper.
    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        if self.list_metadata(path, entry) {
            Ok(())
        } else {
            Err(FileError::Io)
        }
    }
    /// Reads entries starting at an opaque cursor. The callback returns false
    /// when the output is full; the cursor then denotes the next entry.
    #[inline(never)]
    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        if *cursor == FOLDER_END {
            return if self.is_directory(path) {
                Ok((0, false))
            } else {
                Err(FileError::InvalidPath)
            };
        }
        let start = usize::try_from(*cursor).map_err(|_| FileError::InvalidPath)?;
        let mut index = 0usize;
        let mut count = 0usize;
        let mut full = false;
        let listed = self.list_metadata(path, &mut |name, is_dir, size, time| {
            if full {
                return;
            }
            if index < start {
                index += 1;
                return;
            }
            if entry(name, is_dir, size, time) {
                index += 1;
                count += 1;
            } else {
                full = true;
            }
        });
        if !listed || (!full && index < start) {
            return Err(FileError::InvalidPath);
        }
        if full && count == 0 {
            return Err(FileError::OutputTooSmall);
        }
        *cursor = if full { index as u64 } else { FOLDER_END };
        Ok((count, full))
    }
    /// Reads a whole file, or nothing if it does not fit.
    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize>;
    /// Reads from an offset until the output is full or the file ends.
    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize>;
    /// Reads from an offset while preserving detailed path and I/O errors.
    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        self.read_range(path, offset, output).ok_or(FileError::Io)
    }
    /// Returns the file length without reading its contents, when supported.
    fn file_size(&mut self, _path: &str) -> Option<u64> {
        None
    }
    /// Returns the file length while preserving detailed path and I/O errors.
    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        Ok(self.file_size(path))
    }
    fn file_time(&mut self, _path: &str) -> Option<u64> {
        None
    }
    fn set_time(&mut self, _time: u64) {}
    /// Creates a file or replaces its content.
    fn write(&mut self, path: &str, input: &[u8]) -> bool;
    /// Appends a whole chunk, or returns `false` on a read-only file system.
    fn append(&mut self, _path: &str, _input: &[u8]) -> bool {
        false
    }
    /// Writes at a byte position, extending with zeroes when needed.
    fn write_at(&mut self, _path: &str, _offset: u64, _input: &[u8]) -> bool {
        false
    }
    /// Identifies the directory entry, so an open handle cannot follow a rename.
    fn identity(&mut self, path: &str) -> Option<u64> {
        if !self.is_file(path) {
            return None;
        }
        let mut hash = 0xcbf2_9ce4_8222_6625u64;
        for &byte in path.as_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        Some(hash)
    }
    fn is_file(&mut self, path: &str) -> bool;
    fn is_directory(&mut self, path: &str) -> bool;
    /// Checks a directory while preserving detailed path and I/O errors.
    /// `Ok(false)` means a genuinely missing directory, never an I/O failure.
    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        if self.is_directory(path) {
            Ok(true)
        } else {
            Err(FileError::Io)
        }
    }
    /// Deletes a file. Read-only file systems return `false`.
    fn delete(&mut self, path: &str) -> bool {
        let _ = path;
        false
    }
    /// Creates one directory below an existing parent. Read-only and flat
    /// file systems return `false`.
    fn create_directory(&mut self, path: &str) -> bool {
        let _ = path;
        false
    }
    /// Moves an entry without replacing an existing destination.
    fn rename(&mut self, _from: &str, _to: &str) -> bool {
        false
    }
    /// Changes a file length, zero-filling an extension. Read-only systems refuse.
    fn set_length(&mut self, _path: &str, _length: u64) -> bool {
        false
    }
}

/// The contents of one entry in a [`RamFileSystem`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RamEntryKind<'a> {
    File(&'a [u8]),
    Directory(&'a [RamEntry<'a>]),
}

/// A borrowed file or directory in a read-only RAM image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RamEntry<'a> {
    pub name: &'a str,
    pub kind: RamEntryKind<'a>,
}

impl<'a> RamEntry<'a> {
    pub const fn file(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name,
            kind: RamEntryKind::File(data),
        }
    }

    pub const fn directory(name: &'a str, entries: &'a [RamEntry<'a>]) -> Self {
        Self {
            name,
            kind: RamEntryKind::Directory(entries),
        }
    }
}

/// A read-only filesystem whose files and directory entries are borrowed.
///
/// Case does not matter in names, as on the FAT disks of the PC, and paths use `/`
/// as their separator. An empty path
/// or `/` denotes the root directory. Directory paths may have one trailing `/`.
/// `.` and `..` components, empty components, and backslashes are rejected.
pub struct RamFileSystem<'a> {
    root: &'a [RamEntry<'a>],
}

impl<'a> RamFileSystem<'a> {
    pub const fn new(root: &'a [RamEntry<'a>]) -> Self {
        Self { root }
    }

    pub const fn root(&self) -> &'a [RamEntry<'a>] {
        self.root
    }

    /// Borrows a file's bytes directly from the image without copying them.
    pub fn open(&self, path: &str) -> Result<&'a [u8], FileError> {
        let path = file_path(path)?;
        let mut entries = self.root;
        let mut components = path.split('/').peekable();

        while let Some(component) = components.next() {
            let entry = find_entry(entries, component)?;
            if components.peek().is_none() {
                return match entry.kind {
                    RamEntryKind::File(data) => Ok(data),
                    RamEntryKind::Directory(_) => Err(FileError::IsDirectory),
                };
            }
            entries = match entry.kind {
                RamEntryKind::Directory(children) => children,
                RamEntryKind::File(_) => return Err(FileError::NotDirectory),
            };
        }

        Err(FileError::InvalidPath)
    }

    /// Returns the borrowed entries of a directory.
    pub fn list_entries(&self, path: &str) -> Result<&'a [RamEntry<'a>], FileError> {
        let path = directory_path(path)?;
        let mut entries = self.root;
        if path.is_empty() {
            return Ok(entries);
        }

        for component in path.split('/') {
            let entry = find_entry(entries, component)?;
            entries = match entry.kind {
                RamEntryKind::Directory(children) => children,
                RamEntryKind::File(_) => return Err(FileError::NotDirectory),
            };
        }
        Ok(entries)
    }
}

impl<'a> ReadOnlyFileSystem for RamFileSystem<'a> {
    type Entry = DirectoryEntry<'a>;

    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<usize, FileError> {
        let data = self.open(path)?;
        if data.len() > output.len() {
            return Err(FileError::BufferTooSmall);
        }
        output[..data.len()].copy_from_slice(data);
        Ok(data.len())
    }

    fn list(&mut self, path: &str, output: &mut [Self::Entry]) -> Result<usize, FileError> {
        let entries = self.list_entries(path)?;
        if entries.len() > output.len() {
            return Err(FileError::OutputTooSmall);
        }
        for (destination, source) in output.iter_mut().zip(entries.iter()) {
            let (is_dir, file_size) = match source.kind {
                RamEntryKind::File(data) => (false, data.len()),
                RamEntryKind::Directory(_) => (true, 0),
            };
            *destination = DirectoryEntry {
                name: source.name,
                is_dir,
                file_size,
            };
        }
        Ok(entries.len())
    }
}

impl FileSystem for RamFileSystem<'_> {
    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        let entries = self.list_entries(path)?;
        for item in entries {
            let (is_dir, size) = match item.kind {
                RamEntryKind::File(data) => (false, data.len() as u64),
                RamEntryKind::Directory(_) => (true, 0),
            };
            entry(item.name.as_bytes(), is_dir, size, 0);
        }
        Ok(())
    }

    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        let Ok(entries) = self.list_entries(path) else {
            return false;
        };
        for item in entries {
            entry(item.name.as_bytes(), matches!(item.kind, RamEntryKind::Directory(_)));
        }
        true
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        ReadOnlyFileSystem::read(self, path, output).ok()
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
        let data = self.open(path)?;
        let start = usize::try_from(offset).map_or(data.len(), |offset| offset.min(data.len()));
        let length = output.len().min(data.len() - start);
        output[..length].copy_from_slice(&data[start..start + length]);
        Ok(length)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        self.open(path).map(|data| Some(data.len() as u64))
    }

    fn write(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.open(path).is_ok()
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match self.list_entries(path) {
            Ok(_) => Ok(true),
            Err(FileError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn find_entry<'a>(entries: &'a [RamEntry<'a>], name: &str) -> Result<&'a RamEntry<'a>, FileError> {
    entries
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(name))
        .ok_or(FileError::NotFound)
}

/// Validates a file path and returns its normalized components.
#[doc(hidden)]
pub fn file_path(path: &str) -> Result<&str, FileError> {
    let path = path.strip_prefix('/').unwrap_or(path);
    if path.is_empty() {
        return Err(FileError::IsDirectory);
    }
    validate_components(path)?;
    Ok(path)
}

/// Validates a directory path and returns its normalized components.
#[doc(hidden)]
pub fn directory_path(path: &str) -> Result<&str, FileError> {
    let path = path.strip_prefix('/').unwrap_or(path);
    if path.starts_with('/') {
        return Err(FileError::InvalidPath);
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    if !path.is_empty() {
        validate_components(path)?;
    }
    Ok(path)
}

fn validate_components(path: &str) -> Result<(), FileError> {
    for component in path.split('/') {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.contains('\0')
            || component.contains('\\')
        {
            return Err(FileError::InvalidPath);
        }
    }
    Ok(())
}

pub const EXAMPLE_HELLO: &[u8] = b"Hello from MantOS!\n";
pub const EXAMPLE_README: &[u8] = b"The same read-only files are available on both targets.\n";

pub static EXAMPLE_DOCS: &[RamEntry<'static>] = &[RamEntry::file("readme.txt", EXAMPLE_README)];
pub static EXAMPLE_ROOT: &[RamEntry<'static>] = &[
    RamEntry::file("hello.txt", EXAMPLE_HELLO),
    RamEntry::directory("docs", EXAMPLE_DOCS),
];

/// A small image with identical fixtures suitable for either target.
pub const fn example_image() -> RamFileSystem<'static> {
    RamFileSystem::new(EXAMPLE_ROOT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_reads_the_example_image() {
        let mut image = example_image();
        let mut entries = [DirectoryEntry::EMPTY; 4];
        let count = ReadOnlyFileSystem::list(&mut image, "/", &mut entries).unwrap();
        assert_eq!(count, 2);
        assert_eq!(entries[0].name, "hello.txt");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].file_size, EXAMPLE_HELLO.len());
        assert_eq!(entries[1].name, "docs");
        assert!(entries[1].is_dir);

        let mut output = [0u8; 64];
        let length = ReadOnlyFileSystem::read(&mut image, "/hello.txt", &mut output).unwrap();
        assert_eq!(&output[..length], EXAMPLE_HELLO);

        let mut docs = [DirectoryEntry::EMPTY; 1];
        assert_eq!(ReadOnlyFileSystem::list(&mut image, "docs", &mut docs), Ok(1));
        assert_eq!(docs[0].name, "readme.txt");
        assert_eq!(image.open("/docs/readme.txt"), Ok(EXAMPLE_README));
    }

    #[test]
    fn ram_file_system_does_not_create_directories() {
        let mut image = example_image();
        assert!(!image.create_directory("/new"));
        assert!(!image.create_directory("/docs/new"));
    }

    #[test]
    fn open_borrows_the_original_file_bytes() {
        let original = *b"local file bytes";
        let entries = [RamEntry::file("hello.txt", &original)];
        let image = RamFileSystem::new(&entries);

        let data = image.open("hello.txt").unwrap();
        assert_eq!(data.as_ptr(), original.as_ptr());
    }

    #[test]
    fn reports_missing_files_and_wrong_entry_types() {
        let mut image = example_image();
        assert_eq!(image.open("missing.txt"), Err(FileError::NotFound));
        assert_eq!(image.list_entries("missing"), Err(FileError::NotFound));
        assert_eq!(image.open(""), Err(FileError::IsDirectory));
        assert_eq!(image.open("/docs"), Err(FileError::IsDirectory));
        assert_eq!(image.list_entries("/hello.txt"), Err(FileError::NotDirectory));
        assert_eq!(image.open("/hello.txt/child"), Err(FileError::NotDirectory));

        let mut output = [0u8; 8];
        assert_eq!(
            ReadOnlyFileSystem::read(&mut image, "missing.txt", &mut output),
            Err(FileError::NotFound)
        );
    }

    #[test]
    fn checks_read_and_list_output_bounds_before_writing() {
        let mut image = example_image();
        let mut short = [0xa5u8; 2];
        assert_eq!(
            ReadOnlyFileSystem::read(&mut image, "hello.txt", &mut short),
            Err(FileError::BufferTooSmall)
        );
        assert_eq!(short, [0xa5; 2]);

        let mut one_entry = [DirectoryEntry::EMPTY; 1];
        assert_eq!(
            ReadOnlyFileSystem::list(&mut image, "", &mut one_entry),
            Err(FileError::OutputTooSmall)
        );
        assert_eq!(one_entry[0], DirectoryEntry::EMPTY);
    }

    #[test]
    fn rejects_bad_paths() {
        let image = example_image();
        for path in [
            "/../hello.txt",
            "/docs//readme.txt",
            "docs/",
            "/docs\\readme.txt",
            "/./hello.txt",
        ] {
            assert_eq!(image.open(path), Err(FileError::InvalidPath), "{path}");
        }
        assert_eq!(image.list_entries("/docs/"), Ok(EXAMPLE_DOCS));
        assert_eq!(image.list_entries("/docs//"), Err(FileError::InvalidPath));
    }
}

#[cfg(test)]
mod whole_tests {
    use super::*;

    static FOLDER: &[RamEntry] = &[
        RamEntry::file("a", b"new"),
        RamEntry::file("empty", b""),
    ];
    static OLD: &[RamEntry] = &[
        RamEntry::file("a", b"old"),
        RamEntry::file("b", b"second"),
    ];
    static ROOT: &[RamEntry] = &[
        RamEntry::directory("current", FOLDER),
        RamEntry::directory("fallback", OLD),
    ];

    #[test]
    fn whole_file_is_bounded() {
        let mut files = RamFileSystem::new(ROOT);
        let mut output = [0; 3];
        assert_eq!(read_whole(&mut files, "current/a", &mut output, &mut || {}), Ok(3));
        assert_eq!(&output, b"new");
        assert_eq!(
            read_whole(&mut files, "current/a", &mut [0; 2], &mut || {}),
            Err(FileError::BufferTooSmall)
        );
        assert_eq!(
            read_whole(&mut files, "current/none", &mut output, &mut || {}),
            Err(FileError::NotFound)
        );
    }

    #[test]
    fn a_set_comes_from_one_folder() {
        let mut files = RamFileSystem::new(ROOT);
        let (mut a, mut b) = ([0; 8], [0; 8]);
        let mut set = [
            SetFile { name: "a", buffer: &mut a, length: 0 },
            SetFile { name: "b", buffer: &mut b, length: 0 },
        ];
        let mut rejections = 0;
        let folder = read_set(
            &mut files,
            &["current", "fallback"],
            &mut set,
            &mut || {},
            &mut |folder, name, error| {
                assert_eq!((folder, name, error), ("current", "b", Some(FileError::NotFound)));
                rejections += 1;
            },
        );
        assert_eq!((folder, rejections), (Some(1), 1));
        assert_eq!((set[0].length, set[1].length), (3, 6));
        assert_eq!(&a[..3], b"old");
    }

    #[test]
    fn an_empty_file_is_not_a_set() {
        let mut files = RamFileSystem::new(ROOT);
        let mut buffer = [0; 8];
        let mut set = [SetFile { name: "empty", buffer: &mut buffer, length: 0 }];
        let mut empty = false;
        let folder = read_set(&mut files, &["current"], &mut set, &mut || {}, &mut |_, _, error| {
            empty = error.is_none();
        });
        assert_eq!((folder, empty), (None, true));
    }
}
