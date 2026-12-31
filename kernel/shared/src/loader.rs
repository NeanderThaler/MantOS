//! Loading a program into a new address space, once for both kernels. Each
//! kernel only says what is its own, see [`ProgramLoader`].

use crate::elf::{self, StreamBuffers};
use crate::extra_memory::PageTables;
use crate::files::{FileError, FileSystem};
use crate::pages::PAGE_SIZE;
use crate::process::Process;
use crate::program_memory::ProgramMemory;
use crate::runtime::{Target, ERROR_FULL, ERROR_INVALID, ERROR_NOT_FOUND, ERROR_NO_MEMORY};

/// Pages of stack that a program starts with. It gets others once it uses them,
/// except the lowest one: a program that needs even more must not go on.
pub const STACK_PAGES: u32 = 4;

const PF_X: u32 = 1;
const PF_W: u32 = 2;

/// Where a machine puts the parts of a program.
#[derive(Clone, Copy)]
pub struct Layout {
    /// The range of a small image.
    pub image_start: u64,
    pub image_end: u64,
    /// A large image starts here.
    pub large_image_start: u64,
    /// The largest file, and the most memory of an image.
    pub image_limit: u64,
    /// The end of the stack of a small image, and of a large one.
    pub stack_end: u64,
    pub large_stack_end: u64,
    /// Where the arguments, the environment and the working directory go.
    pub context_start: u64,
    /// Where extra memory is looked for first.
    pub extra_start: u64,
}

/// What a kernel does its own way when it loads a program.
pub trait ProgramLoader: ProgramMemory {
    const LAYOUT: Layout;
    /// Whether waiting interrupts get through at every page of every segment,
    /// or only before a page is added.
    const PAUSE_AT_EVERY_PAGE: bool = false;

    /// Gives the record a new address space, which shows the kernel and nothing
    /// of a program, and counts its tables. Changes nothing and returns false
    /// without memory. [`free_memory`](ProgramMemory::free_memory) frees it.
    fn new_space(process: *mut Process) -> bool;

    /// The kernel has written a part of this page of the new program.
    fn page_filled(_page: *mut u8) {}

    /// All pages of the new program are written and mapped.
    fn image_loaded() {}

    /// Whether a program can start at this address.
    fn may_start_at(_entry: u64) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    NotFound,
    NoMemory,
    Invalid,
}

impl LoadError {
    /// The error code of the system calls which start programs.
    pub fn code(self) -> i32 {
        match self {
            Self::NotFound => ERROR_NOT_FOUND,
            Self::NoMemory => ERROR_NO_MEMORY,
            Self::Invalid => ERROR_INVALID,
        }
    }
}

/// A load failure which keeps filesystem I/O errors distinct from bad images.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DetailedLoadError {
    NotFound,
    NoMemory,
    Invalid,
    Io,
    /// Another runtime error, preserved for callers which must not fall back.
    Code(i32),
}

impl From<LoadError> for DetailedLoadError {
    fn from(error: LoadError) -> Self {
        match error {
            LoadError::NotFound => Self::NotFound,
            LoadError::NoMemory => Self::NoMemory,
            LoadError::Invalid => Self::Invalid,
        }
    }
}

impl From<FileError> for DetailedLoadError {
    fn from(error: FileError) -> Self {
        match error {
            FileError::NotFound => Self::NotFound,
            FileError::Io => Self::Io,
            _ => Self::Invalid,
        }
    }
}

impl From<i32> for DetailedLoadError {
    fn from(code: i32) -> Self {
        match code {
            ERROR_INVALID => Self::Invalid,
            ERROR_NOT_FOUND => Self::NotFound,
            ERROR_NO_MEMORY | ERROR_FULL => Self::NoMemory,
            _ => Self::Code(code),
        }
    }
}

/// Loads a program piece by piece. Returns the record of its memory and its
/// first address. Other threads may run in between.
#[inline(never)]
pub fn load_reader<M: ProgramLoader>(
    read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
    file_length: u64,
) -> Result<(Process, u64), LoadError> {
    let (scratch_page, scratch) = M::allocate_work_page().ok_or(LoadError::NoMemory)?;
    let mut process = Process {
        stack_top: 0,
        context_address: M::LAYOUT.context_start,
        extra_next: M::LAYOUT.extra_start,
        ..Process::EMPTY
    };
    let record: *mut Process = &mut process;
    if !M::new_space(record) {
        M::free_work_page(scratch_page);
        return Err(LoadError::NoMemory);
    }
    // Safety: the page is empty, and used by nothing else until it is freed.
    let buffers = unsafe { &mut *scratch.cast::<StreamBuffers>() };
    let result = fill_space::<M>(record, read, file_length, buffers);
    M::free_work_page(scratch_page);
    match result {
        Ok(entry) => Ok((process, entry)),
        Err(error) => {
            M::free_memory(&process);
            Err(error)
        }
    }
}

/// Puts the image and the stack into the new address space of `process`.
fn fill_space<M: ProgramLoader>(
    process: *mut Process,
    read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
    file_length: u64,
    buffers: &mut StreamBuffers,
) -> Result<u64, LoadError> {
    let layout = M::LAYOUT;
    // Safety, here and below: the record stays at its place during the load.
    let image = elf::load_stream_with_length_scratch(
        read,
        file_length,
        layout.image_start,
        layout.image_end,
        layout.large_image_start,
        layout.image_limit,
        |address, flags| {
            M::with_tables(process, |tables| {
                if M::PAUSE_AT_EVERY_PAGE {
                    tables.pause();
                }
                // Two segments can share a page.
                if tables.is_mapped(address) {
                    return true;
                }
                if !M::PAUSE_AT_EVERY_PAGE {
                    tables.pause();
                }
                let mapped = tables.map(address, flags & PF_W != 0, flags & PF_X != 0);
                if mapped {
                    unsafe { (*process).image_pages += 1 };
                }
                mapped
            })
        },
        |address, load| {
            let Some(page) = M::loaded_page(unsafe { &*process }, address) else { return false };
            // Safety: the page belongs to the new program, which does not run yet.
            let loaded = load(unsafe { core::slice::from_raw_parts_mut(page, PAGE_SIZE as usize) });
            M::page_filled(page);
            loaded
        },
        buffers,
    )
    // A page without memory ends the parser too.
    .ok_or(LoadError::Invalid)?;
    if !M::may_start_at(image.entry) {
        return Err(LoadError::Invalid);
    }
    let large = !image.lies_within(layout.image_start, layout.image_end);
    let stack_top = if large { layout.large_stack_end } else { layout.stack_end };
    unsafe { (*process).stack_top = stack_top };
    for index in 0..STACK_PAGES {
        let address = stack_top - u64::from(index + 1) * PAGE_SIZE;
        if !M::with_tables(process, |tables| tables.map(address, true, false)) {
            return Err(LoadError::NoMemory);
        }
        unsafe { (*process).stack_pages += 1 };
    }
    M::image_loaded();
    Ok(image.entry)
}

/// The size of a program file, if it is not too large.
pub fn program_length<M: ProgramLoader>(
    files: &mut impl FileSystem,
    path: &str,
) -> Result<u64, LoadError> {
    if !files.is_file(path) {
        return Err(LoadError::NotFound);
    }
    files
        .file_size(path)
        .filter(|&length| length <= M::LAYOUT.image_limit)
        .ok_or(LoadError::Invalid)
}

fn program_length_detailed<M: ProgramLoader>(
    files: &mut dyn FileSystem,
    path: &str,
) -> Result<u64, DetailedLoadError> {
    match files.file_size_result(path) {
        Ok(Some(length)) if length <= M::LAYOUT.image_limit => Ok(length),
        Ok(Some(_)) | Ok(None) => Err(DetailedLoadError::Invalid),
        Err(error) => Err(error.into()),
    }
}

fn load_detailed_reader<M: ProgramLoader>(
    mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, FileError>,
    file_length: u64,
) -> Result<(Process, u64), DetailedLoadError> {
    let mut file_error = None;
    let result = load_reader::<M>(
        |offset, output| match read(offset, output) {
            Ok(count) => Some(count),
            Err(error) => {
                if file_error.is_none() {
                    file_error = Some(error);
                }
                None
            }
        },
        file_length,
    );
    match (result, file_error) {
        (Ok((process, _)), Some(error)) => {
            M::free_memory(&process);
            Err(error.into())
        }
        (Ok(loaded), None) => Ok(loaded),
        (Err(LoadError::NoMemory), _) => Err(DetailedLoadError::NoMemory),
        (Err(error), file_error) => {
            Err(file_error.map_or_else(|| error.into(), DetailedLoadError::from))
        }
    }
}

/// Loads a program which is in the memory of the kernel as a whole.
pub fn load_bytes<M: ProgramLoader>(file: &[u8]) -> Result<(Process, u64), LoadError> {
    load_reader::<M>(
        |offset, output| {
            let start = usize::try_from(offset).ok()?;
            let Some(rest) = file.get(start..) else { return Some(0) };
            let count = output.len().min(rest.len());
            output[..count].copy_from_slice(&rest[..count]);
            Some(count)
        },
        file.len() as u64,
    )
}

/// Loads a program file. See [`Target::load`].
pub fn load_path<T: Target + ProgramLoader>(path: &str) -> Result<(Process, u64), i32> {
    T::files_with_interrupts(|files| program_length::<T>(files, path))
        .unwrap_or(Err(LoadError::NotFound))
        .and_then(|length| {
            load_reader::<T>(
                |offset, output| {
                    let read = |files: &mut T::Files| files.read_range(path, offset, output);
                    T::files_with_interrupts(read).flatten()
                },
                length,
            )
        })
        .map_err(LoadError::code)
}

/// Loads a program file while preserving detailed filesystem errors.
pub fn load_path_detailed<T: Target + ProgramLoader>(
    path: &str,
) -> Result<(Process, u64), DetailedLoadError> {
    let length = T::files_at(path, |files| program_length_detailed::<T>(files, path))
        .unwrap_or(Err(DetailedLoadError::Io))?;
    load_detailed_reader::<T>(
        |offset, output| {
            T::files_at(path, |files| files.read_range_result(path, offset, output))
                .unwrap_or(Err(FileError::Io))
        },
        length,
    )
}

/// Loads a program from a chain of pages. See [`Target::load_memory`].
pub fn load_chain<T: Target + ProgramLoader>(
    first: u64,
    length: usize,
) -> Result<(Process, u64), i32> {
    if length == 0 || length as u64 > T::LAYOUT.image_limit {
        return Err(ERROR_INVALID);
    }
    // Safety: `first` is the saved chain of whole pages.
    let read = |offset, output: &mut [u8]| unsafe {
        crate::modules::read_chain(first, length, offset, output, T::page_pointer)
    };
    load_reader::<T>(read, length as u64).map_err(LoadError::code)
}

#[cfg(test)]
mod tests;
