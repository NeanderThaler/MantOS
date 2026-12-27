//! Writable files in memory, backed by order-0 physical pages.

use core::ptr;

use crate::files::{directory_path, file_path, FileError, FileSystem};
use crate::lfn::{case_insensitive_eq, long_entry_count, NAME_CAPACITY};
use crate::pages::PAGE_SIZE;

const PAGE: usize = PAGE_SIZE as usize;
const MAX_NAME: usize = NAME_CAPACITY - 1;

/// The page allocator used by [`MemoryFiles`].
pub trait PageAllocator {
    fn allocate_page(&mut self) -> Option<*mut u8>;
    fn free_page(&mut self, page: *mut u8);
    fn total_memory(&self) -> u64;
}

#[repr(C)]
struct DataPage {
    next: *mut DataPage,
    length: usize,
}

const DATA_CAPACITY: usize = PAGE - size_of::<DataPage>();

#[repr(C)]
struct FileRecord {
    next: *mut FileRecord,
    first_data: *mut DataPage,
    last_data: *mut DataPage,
    length: usize,
    identity: u64,
    modified_time: u64,
    name_length: usize,
    name: [u8; MAX_NAME + 1],
}

const _: () = assert!(size_of::<FileRecord>() <= PAGE);

/// A flat, case-insensitive set of files in `/tmp`.
///
/// Every record and data page is allocated separately. No page is cleared
/// wholesale: only headers are initialized, and input overwrites data bytes.
pub struct MemoryFiles<A: PageAllocator> {
    allocator: A,
    first: *mut FileRecord,
    used: u64,
    next_identity: u64,
    timestamp: u64,
}

impl<A: PageAllocator> MemoryFiles<A> {
    pub const fn new(allocator: A) -> Self {
        Self {
            allocator,
            first: ptr::null_mut(),
            used: 0,
            next_identity: 1,
            timestamp: 0,
        }
    }

    pub fn allocator(&self) -> &A {
        &self.allocator
    }

    pub fn allocator_mut(&mut self) -> &mut A {
        &mut self.allocator
    }

    pub fn used_memory(&self) -> u64 {
        self.used
    }

    fn limit(&self) -> u64 {
        self.allocator.total_memory() / 4
    }

    fn reserve(&self, replacement_pages: u64) -> bool {
        // The old file remains alive during a replacement. Its pages are the
        // allowance; after the swap, the committed files stay within the limit.
        let Some(replacement) = replacement_pages.checked_mul(PAGE as u64) else {
            return false;
        };
        let Some(ceiling) = self.limit().checked_add(replacement) else {
            return false;
        };
        self.used
            .checked_add(PAGE as u64)
            .is_some_and(|used| used <= ceiling)
    }

    fn allocate_page(&mut self, replacement_pages: u64) -> Option<*mut u8> {
        if !self.reserve(replacement_pages) {
            return None;
        }
        let page = self.allocator.allocate_page()?;
        self.used += PAGE as u64;
        Some(page)
    }

    fn record_pages(record: *mut FileRecord) -> u64 {
        let mut pages = 1u64;
        let mut data = unsafe { (*record).first_data };
        while !data.is_null() {
            pages += 1;
            data = unsafe { (*data).next };
        }
        pages
    }

    fn free_record(&mut self, record: *mut FileRecord) {
        let pages = Self::record_pages(record);
        let mut data = unsafe { (*record).first_data };
        while !data.is_null() {
            let next = unsafe { (*data).next };
            self.allocator.free_page(data.cast());
            data = next;
        }
        self.allocator.free_page(record.cast());
        self.used -= pages * PAGE as u64;
    }

    fn find_link(&mut self, name: &str) -> Option<*mut *mut FileRecord> {
        let mut link = &mut self.first as *mut *mut FileRecord;
        while !unsafe { (*link).is_null() } {
            let record = unsafe { *link };
            let stored = unsafe { &(&(*record).name)[..(*record).name_length] };
            let stored = core::str::from_utf8(stored).ok()?;
            if case_insensitive_eq(stored, name) {
                return Some(link);
            }
            link = unsafe { &mut (*record).next };
        }
        None
    }

    fn find(&mut self, path: &str) -> Option<*mut FileRecord> {
        let name = valid_name(path)?;
        let link = self.find_link(name)?;
        Some(unsafe { *link })
    }

    fn find_result(&mut self, path: &str) -> Result<*mut FileRecord, FileError> {
        let path = file_path(path)?;
        let (name, rest) = path.split_once('/').unwrap_or((path, ""));
        let name = valid_name(name).ok_or(FileError::InvalidPath)?;
        let link = self.find_link(name).ok_or(FileError::NotFound)?;
        let record = unsafe { *link };
        if rest.is_empty() {
            Ok(record)
        } else {
            Err(FileError::NotDirectory)
        }
    }

    fn directory_result(&mut self, path: &str) -> Result<(), FileError> {
        let path = directory_path(path)?;
        if path.is_empty() {
            return Ok(());
        }
        self.find_result(path)?;
        Err(FileError::NotDirectory)
    }

    fn make_record(
        &mut self,
        name: &str,
        input: &[u8],
        replacement_pages: u64,
    ) -> Option<*mut FileRecord> {
        let page = self.allocate_page(replacement_pages)?;
        let record = page.cast::<FileRecord>();
        let mut stored_name = [0; MAX_NAME + 1];
        stored_name[..name.len()].copy_from_slice(name.as_bytes());
        unsafe {
            record.write(FileRecord {
                next: ptr::null_mut(),
                first_data: ptr::null_mut(),
                last_data: ptr::null_mut(),
                length: input.len(),
                identity: self.next_identity,
                modified_time: self.timestamp,
                name_length: name.len(),
                name: stored_name,
            });
        }

        let mut offset = 0usize;
        while offset < input.len() {
            let Some(page) = self.allocate_page(replacement_pages) else {
                self.free_record(record);
                return None;
            };
            let data = page.cast::<DataPage>();
            let count = (input.len() - offset).min(DATA_CAPACITY);
            unsafe {
                data.write(DataPage {
                    next: ptr::null_mut(),
                    length: count,
                });
                ptr::copy_nonoverlapping(
                    input.as_ptr().add(offset),
                    page.add(size_of::<DataPage>()),
                    count,
                );
                if (*record).last_data.is_null() {
                    (*record).first_data = data;
                } else {
                    (*(*record).last_data).next = data;
                }
                (*record).last_data = data;
            }
            offset += count;
        }
        self.next_identity = self.next_identity.wrapping_add(1).max(1);
        Some(record)
    }
}

fn valid_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix('/').unwrap_or(path);
    let bytes = name.as_bytes();
    if bytes.len() > MAX_NAME
        || name.contains('/')
        || name.contains('\\')
        || long_entry_count(name).is_none()
    {
        return None;
    }
    Some(name)
}

impl<A: PageAllocator> MemoryFiles<A> {
    fn append_existing(&mut self, record: *mut FileRecord, input: &[u8]) -> bool {
        let old_last = unsafe { (*record).last_data };
        let available = if old_last.is_null() {
            0
        } else {
            DATA_CAPACITY - unsafe { (*old_last).length }
        };
        let extra = input.len().saturating_sub(available);
        let needed = if extra == 0 { 0 } else { 1 + (extra - 1) / DATA_CAPACITY };
        let mut first_new: *mut DataPage = ptr::null_mut();
        let mut last_new: *mut DataPage = ptr::null_mut();
        for _ in 0..needed {
            let Some(page) = self.allocate_page(0) else {
                let mut data = first_new;
                while !data.is_null() {
                    let next = unsafe { (*data).next };
                    self.allocator.free_page(data.cast());
                    self.used -= PAGE as u64;
                    data = next;
                }
                return false;
            };
            let data = page.cast::<DataPage>();
            unsafe { data.write(DataPage { next: ptr::null_mut(), length: 0 }) };
            if last_new.is_null() {
                first_new = data;
            } else {
                unsafe { (*last_new).next = data };
            }
            last_new = data;
        }
        if !first_new.is_null() {
            if unsafe { (*record).last_data.is_null() } {
                unsafe { (*record).first_data = first_new };
            } else {
                unsafe { (*(*record).last_data).next = first_new };
            }
            unsafe { (*record).last_data = last_new };
        }
        let mut rest = input;
        if !old_last.is_null() {
            let data = old_last;
            let old_length = unsafe { (*data).length };
            let count = (DATA_CAPACITY - old_length).min(rest.len());
            if count != 0 {
                unsafe {
                    ptr::copy_nonoverlapping(
                        rest.as_ptr(),
                        data.cast::<u8>().add(size_of::<DataPage>()).add(old_length),
                        count,
                    );
                    (*data).length = old_length + count;
                }
                rest = &rest[count..];
            }
        }
        let mut data = first_new;
        while !rest.is_empty() {
            let count = DATA_CAPACITY.min(rest.len());
            unsafe {
                ptr::copy_nonoverlapping(
                    rest.as_ptr(),
                    data.cast::<u8>().add(size_of::<DataPage>()),
                    count,
                );
                (*data).length = count;
            }
            rest = &rest[count..];
            data = unsafe { (*data).next };
        }
        unsafe { (*record).length += input.len() };
        true
    }
    fn rename(&mut self, from: &str, to: &str) -> bool {
        let Some(source_name) = valid_name(from) else {
            return false;
        };
        let Some(destination_name) = valid_name(to) else {
            return false;
        };
        let Some(source_link) = self.find_link(source_name) else {
            return false;
        };
        let source = unsafe { *source_link };
        if let Some(target_link) = self.find_link(destination_name) {
            if unsafe { *target_link } != source {
                return false;
            }
        }
        let mut stored_name = [0; MAX_NAME + 1];
        stored_name[..destination_name.len()].copy_from_slice(destination_name.as_bytes());
        unsafe {
            (*source).name = stored_name;
            (*source).name_length = destination_name.len();
        }
        true
    }

    fn resize(&mut self, path: &str, length: usize) -> bool {
        let Some(name) = valid_name(path) else {
            return false;
        };
        let Some(link) = self.find_link(name) else {
            return false;
        };
        let old = unsafe { *link };
        let old_length = unsafe { (*old).length };
        let old_pages = Self::record_pages(old);
        let data_pages = length.div_ceil(DATA_CAPACITY);
        let Some(record_page) = self.allocate_page(old_pages) else {
            return false;
        };
        let record = record_page.cast::<FileRecord>();
        let mut stored_name = [0; MAX_NAME + 1];
        stored_name[..name.len()].copy_from_slice(name.as_bytes());
        unsafe {
            record.write(FileRecord {
                next: ptr::null_mut(),
                first_data: ptr::null_mut(),
                last_data: ptr::null_mut(),
                length,
                identity: (&*old).identity,
                modified_time: self.timestamp,
                name_length: name.len(),
                name: stored_name,
            });
        }
        let mut first_new: *mut DataPage = ptr::null_mut();
        let mut last_new: *mut DataPage = ptr::null_mut();
        for _ in 0..data_pages {
            let Some(page) = self.allocate_page(old_pages) else {
                self.free_record(record);
                return false;
            };
            let data = page.cast::<DataPage>();
            unsafe { data.write(DataPage { next: ptr::null_mut(), length: 0 }) };
            if first_new.is_null() {
                first_new = data;
                unsafe { (*record).first_data = data };
            } else {
                unsafe { (*last_new).next = data };
            }
            last_new = data;
            unsafe { (*record).last_data = data };
        }

        let mut destination = first_new;
        let mut logical = 0usize;
        let mut source = unsafe { (*old).first_data };
        let mut source_offset = 0usize;
        while !destination.is_null() {
            let count = (length - logical).min(DATA_CAPACITY);
            let mut copied = 0usize;
            while copied < count {
                let at = logical + copied;
                let amount = if at < old_length {
                    while source_offset >= unsafe { (*source).length } {
                        source = unsafe { (*source).next };
                        source_offset = 0;
                    }
                    let available = unsafe { (*source).length } - source_offset;
                    available.min(count - copied)
                } else {
                    count - copied
                };
                unsafe {
                    let output = destination
                        .cast::<u8>()
                        .add(size_of::<DataPage>())
                        .add(copied);
                    if at < old_length {
                        ptr::copy_nonoverlapping(
                            source.cast::<u8>().add(size_of::<DataPage>()).add(source_offset),
                            output,
                            amount,
                        );
                        source_offset += amount;
                    } else {
                        ptr::write_bytes(output, 0, amount);
                    }
                }
                copied += amount;
            }
            unsafe { (*destination).length = count };
            logical += count;
            destination = unsafe { (*destination).next };
        }
        if let Some(link) = self.find_link(name) {
            let previous = unsafe { *link };
            unsafe {
                (*record).next = (*previous).next;
                *link = record;
            }
            self.free_record(previous);
        }
        true
    }
}

fn extend_record<A: PageAllocator>(
    files: &mut MemoryFiles<A>,
    record: *mut FileRecord,
    new_length: usize,
) -> bool {
        let old_length = unsafe { &*record }.length;
        if new_length <= old_length {
            return true;
        }
        let old_last = unsafe { &*record }.last_data;
        let available = if old_last.is_null() {
            0
        } else {
            DATA_CAPACITY - unsafe { &*old_last }.length
        };
        let extra = (new_length - old_length).saturating_sub(available);
        let needed = if extra == 0 { 0 } else { 1 + (extra - 1) / DATA_CAPACITY };
        let mut first_new: *mut DataPage = ptr::null_mut();
        let mut last_new: *mut DataPage = ptr::null_mut();
        for _ in 0..needed {
            let Some(page) = files.allocate_page(0) else {
                let mut data = first_new;
                while !data.is_null() {
                    let next = unsafe { &*data }.next;
                    files.allocator.free_page(data.cast());
                    files.used -= PAGE as u64;
                    data = next;
                }
                return false;
            };
            let data = page.cast::<DataPage>();
            unsafe { data.write(DataPage { next: ptr::null_mut(), length: 0 }) };
            if last_new.is_null() {
                first_new = data;
            } else {
                unsafe { &mut *last_new }.next = data;
            }
            last_new = data;
        }
        if !first_new.is_null() {
            if old_last.is_null() {
                unsafe { &mut *record }.first_data = first_new;
            } else {
                unsafe { &mut *old_last }.next = first_new;
            }
            unsafe { &mut *record }.last_data = last_new;
        }
        let mut logical = old_length;
        if !old_last.is_null() {
            let count = available.min(new_length - old_length);
            unsafe {
                ptr::write_bytes(
                    old_last.cast::<u8>().add(size_of::<DataPage>()).add((*old_last).length),
                    0,
                    count,
                );
                (*old_last).length += count;
            }
            logical += count;
        }
        let mut data = first_new;
        while logical < new_length {
            let count = DATA_CAPACITY.min(new_length - logical);
            unsafe {
                ptr::write_bytes(data.cast::<u8>().add(size_of::<DataPage>()), 0, count);
                (*data).length = count;
            }
            logical += count;
            data = unsafe { &*data }.next;
        }
        unsafe { &mut *record }.length = new_length;
        true
    }

impl<A: PageAllocator> FileSystem for MemoryFiles<A> {
    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        self.directory_result(path)?;
        let mut record = self.first;
        while !record.is_null() {
            let item = unsafe { &*record };
            entry(
                &item.name[..item.name_length],
                false,
                item.length as u64,
                item.modified_time,
            );
            record = item.next;
        }
        Ok(())
    }

    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        let path = path.strip_prefix('/').unwrap_or(path);
        if !path.is_empty() {
            return false;
        }
        let mut record = self.first;
        while !record.is_null() {
            let item = unsafe { &*record };
            entry(&item.name[..item.name_length], false);
            record = item.next;
        }
        true
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        let record = self.find(path)?;
        let item = unsafe { &*record };
        if item.length > output.len() {
            return None;
        }
        let mut written = 0usize;
        let mut data = item.first_data;
        while written < item.length {
            let page = unsafe { &*data };
            let count = (item.length - written).min(page.length);
            output[written..written + count].copy_from_slice(unsafe {
                core::slice::from_raw_parts(
                    data.cast::<u8>().add(size_of::<DataPage>()),
                    count,
                )
            });
            written += count;
            data = page.next;
        }
        Some(written)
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
        let record = self.find_result(path)?;
        let item = unsafe { &*record };
        if offset >= item.length as u64 || output.is_empty() {
            return Ok(0);
        }
        let mut skip = offset;
        let mut written = 0usize;
        let mut data = item.first_data;
        while written < output.len() && !data.is_null() {
            let page = unsafe { &*data };
            if skip >= page.length as u64 {
                skip -= page.length as u64;
                data = page.next;
                continue;
            }
            let start = skip as usize;
            let count = (page.length - start).min(output.len() - written);
            output[written..written + count].copy_from_slice(unsafe {
                core::slice::from_raw_parts(
                    data.cast::<u8>().add(size_of::<DataPage>()) .add(start),
                    count,
                )
            });
            written += count;
            skip = 0;
            data = page.next;
        }
        Ok(written)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        self.find_result(path)
            .map(|record| Some(unsafe { &*record }.length as u64))
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        Some(unsafe { &*self.find(path)? }.modified_time)
    }

    fn set_time(&mut self, time: u64) {
        self.timestamp = time;
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        let Some(name) = valid_name(path) else {
            return false;
        };
        let old = self.find_link(name).map(|link| unsafe { *link });
        let replacement_pages = old.map_or(0, Self::record_pages);
        let Some(new) = self.make_record(name, input, replacement_pages) else {
            return false;
        };
        if let Some(old) = old {
            unsafe { &mut *new }.identity = unsafe { &*old }.identity;
        }
        if let Some(link) = self.find_link(name) {
            let old = unsafe { *link };
            unsafe {
                (*new).next = (*old).next;
                *link = new;
            }
            self.free_record(old);
        } else {
            unsafe {
                (*new).next = self.first;
                self.first = new;
            }
        }
        true
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        let Some(name) = valid_name(path) else {
            return false;
        };
        let Some(record) = self.find(name) else {
            return false;
        };
        let old_length = unsafe { &*record }.length;
        let Ok(offset) = usize::try_from(offset) else {
            return false;
        };
        let Some(end) = offset.checked_add(input.len()) else {
            return false;
        };
        let new_length = old_length.max(end);
        if new_length > self.limit() as usize {
            return false;
        }
        if !extend_record(self, record, new_length) {
            return false;
        }
        let mut skip = offset;
        let mut rest = input;
        let mut data = unsafe { &*record }.first_data;
        while !rest.is_empty() && !data.is_null() {
            let page = unsafe { &*data };
            if skip >= page.length {
                skip -= page.length;
                data = page.next;
                continue;
            }
            let start = skip;
            let count = (page.length - start).min(rest.len());
            unsafe {
                ptr::copy_nonoverlapping(
                    rest.as_ptr(),
                    data.cast::<u8>().add(size_of::<DataPage>()).add(start),
                    count,
                );
            }
            rest = &rest[count..];
            skip = 0;
            data = page.next;
        }
        if rest.is_empty() {
            unsafe { (*record).modified_time = self.timestamp };
            true
        } else {
            false
        }
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        Some(unsafe { &*self.find(path)? }.identity)
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        let Some(name) = valid_name(path) else {
            return false;
        };
        if let Some(record) = self.find(name) {
            let appended = self.append_existing(record, input);
            if appended {
                unsafe { (*record).modified_time = self.timestamp };
            }
            return appended;
        }
        let Some(record) = self.make_record(name, input, 0) else {
            return false;
        };
        unsafe {
            (*record).next = self.first;
            self.first = record;
        }
        true
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.find(path).is_some()
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match self.directory_result(path) {
            Ok(()) => Ok(true),
            Err(FileError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn delete(&mut self, path: &str) -> bool {
        let Some(name) = valid_name(path) else {
            return false;
        };
        let Some(link) = self.find_link(name) else {
            return false;
        };
        let record = unsafe { *link };
        unsafe { *link = (*record).next };
        self.free_record(record);
        true
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        MemoryFiles::rename(self, from, to)
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        let Ok(length) = usize::try_from(length) else {
            return false;
        };
        self.resize(path, length)
    }
}

/// Routes the flat memory filesystem at `tmp` and delegates all other paths.
pub struct WithMemoryFiles<F, A: PageAllocator> {
    inner: F,
    memory: MemoryFiles<A>,
    keeps_saves: bool,
}

impl<F, A: PageAllocator> WithMemoryFiles<F, A> {
    pub const fn new(inner: F, allocator: A) -> Self {
        Self {
            inner,
            memory: MemoryFiles::new(allocator),
            keeps_saves: false,
        }
    }

    /// With `keep`, a file saved at the root which the files below refuse is kept
    /// in `/tmp` and also read under its name at the root. For boards without a
    /// disk to write to.
    pub const fn keeping_saves(mut self, keep: bool) -> Self {
        self.keeps_saves = keep;
        self
    }

    /// The name in memory of a file at the root, if saves are kept.
    fn saved<'a>(&self, path: &'a str) -> Option<&'a str> {
        let name = path.strip_prefix('/').unwrap_or(path);
        (self.keeps_saves && !name.is_empty() && !name.contains('/')).then_some(name)
    }

    /// The name of a file at the root which was saved in memory.
    fn kept<'a>(&mut self, path: &'a str) -> Option<&'a str> {
        self.saved(path).filter(|name| self.memory.is_file(name))
    }

    pub fn inner(&self) -> &F {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut F {
        &mut self.inner
    }

    pub fn memory(&self) -> &MemoryFiles<A> {
        &self.memory
    }

    pub fn memory_mut(&mut self) -> &mut MemoryFiles<A> {
        &mut self.memory
    }
}

fn memory_path(path: &str) -> Option<Option<&str>> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let (first, rest) = match path.split_once('/') {
        Some(parts) => parts,
        None => (path, ""),
    };
    if !first.eq_ignore_ascii_case("tmp") {
        return None;
    }
    if rest.is_empty() || rest == "/" {
        return Some(Some(""));
    }
    if rest.starts_with('/') {
        return Some(None);
    }
    Some(Some(rest))
}

fn root_path(path: &str) -> bool {
    matches!(path, "" | "/")
}

impl<F: FileSystem> FileSystem for Option<F> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        match self {
            Some(files) => files.list(path, entry),
            None => {
                let _ = (path, entry);
                root_path(path)
            }
        }
    }
    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }
    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        match self {
            Some(files) => files.list_metadata_result(path, entry),
            None if root_path(path) => {
                let _ = entry;
                Ok(())
            }
            None => {
                directory_path(path)?;
                Err(FileError::NotFound)
            }
        }
    }
    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        match self {
            Some(files) => files.folder_read(path, cursor, entry),
            None if root_path(path) => {
                *cursor = crate::files::FOLDER_END;
                Ok((0, false))
            }
            None => Err(FileError::InvalidPath),
        }
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.as_mut()?.read(path, output)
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
        match self {
            Some(files) => files.read_range_result(path, offset, output),
            None if root_path(path) => Err(FileError::IsDirectory),
            None => {
                file_path(path)?;
                Err(FileError::NotFound)
            }
        }
    }
    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }
    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        match self {
            Some(files) => files.file_size_result(path),
            None if root_path(path) => Err(FileError::IsDirectory),
            None => {
                file_path(path)?;
                Err(FileError::NotFound)
            }
        }
    }
    fn file_time(&mut self, path: &str) -> Option<u64> {
        self.as_mut()?.file_time(path)
    }
    fn set_time(&mut self, time: u64) {
        if let Some(files) = self.as_mut() {
            files.set_time(time);
        }
    }
    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.as_mut().is_some_and(|files| files.write(path, input))
    }
    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        self.as_mut().is_some_and(|files| files.append(path, input))
    }
    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        self.as_mut().is_some_and(|files| files.write_at(path, offset, input))
    }
    fn identity(&mut self, path: &str) -> Option<u64> {
        self.as_mut()?.identity(path)
    }
    fn is_file(&mut self, path: &str) -> bool {
        self.as_mut().is_some_and(|files| files.is_file(path))
    }
    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }
    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match self {
            Some(files) => files.is_directory_result(path),
            None => {
                directory_path(path)?;
                Ok(root_path(path))
            }
        }
    }
    fn delete(&mut self, path: &str) -> bool {
        self.as_mut().is_some_and(|files| files.delete(path))
    }
    fn create_directory(&mut self, path: &str) -> bool {
        self.as_mut()
            .is_some_and(|files| files.create_directory(path))
    }
    fn rename(&mut self, from: &str, to: &str) -> bool {
        match self.as_mut() {
            Some(files) => files.rename(from, to),
            None => false,
        }
    }
    fn set_length(&mut self, path: &str, length: u64) -> bool {
        self.as_mut().is_some_and(|files| files.set_length(path, length))
    }
}

impl<F: FileSystem, A: PageAllocator> FileSystem for WithMemoryFiles<F, A> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        if let Some(relative) = memory_path(path) {
            let Some(relative) = relative else {
                return false;
            };
            if relative.is_empty() {
                return self.memory.list("", entry);
            }
            return self.memory.list(relative, entry);
        }
        if root_path(path) {
            let result = self.inner.list(path, &mut |name, is_directory| {
                if !name.eq_ignore_ascii_case(b"tmp") {
                    entry(name, is_directory);
                }
            });
            entry(b"tmp", true);
            return result;
        }
        self.inner.list(path, entry)
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        if let Some(relative) = memory_path(path) {
            let Some(relative) = relative else {
                return Err(FileError::InvalidPath);
            };
            return self.memory.list_metadata_result(relative, entry);
        }
        if root_path(path) {
            let result =
                self.inner
                    .list_metadata_result(path, &mut |name, is_directory, size, time| {
                        if !name.eq_ignore_ascii_case(b"tmp") {
                            entry(name, is_directory, size, time);
                        }
                    });
            entry(b"tmp", true, 0, 0);
            return result;
        }
        self.inner.list_metadata_result(path, entry)
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        if let Some(relative) = memory_path(path) {
            let Some(relative) = relative else {
                return Err(FileError::InvalidPath);
            };
            return self.memory.folder_read(relative, cursor, entry);
        }
        if root_path(path) {
            if *cursor == crate::files::FOLDER_END {
                return Ok((0, false));
            }
            if *cursor == crate::files::folder_mount_cursor(b't') {
                return if entry(b"tmp", true, 0, 0) {
                    *cursor = crate::files::FOLDER_END;
                    Ok((1, false))
                } else {
                    Err(FileError::OutputTooSmall)
                };
            }
            let mut count = 0usize;
            let result = self.inner.folder_read(path, cursor, &mut |name, is_dir, size, time| {
                if name.eq_ignore_ascii_case(b"tmp") {
                    return true;
                }
                if entry(name, is_dir, size, time) {
                    count += 1;
                    true
                } else {
                    false
                }
            });
            let (_, full) = result?;
            if full {
                return Ok((count, true));
            }
            if entry(b"tmp", true, 0, 0) {
                *cursor = crate::files::FOLDER_END;
                Ok((count + 1, false))
            } else {
                *cursor = crate::files::folder_mount_cursor(b't');
                if count == 0 {
                    Err(FileError::OutputTooSmall)
                } else {
                    Ok((count, true))
                }
            }
        } else {
            self.inner.folder_read(path, cursor, entry)
        }
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.read(relative, output),
            Some(None) => None,
            None => match self.kept(path) {
                Some(name) => self.memory.read(name, output),
                None => self.inner.read(path, output),
            },
        }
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
        match memory_path(path) {
            Some(Some(relative)) => self.memory.read_range_result(relative, offset, output),
            Some(None) => Err(FileError::InvalidPath),
            None => match self.kept(path) {
                Some(name) => self.memory.read_range_result(name, offset, output),
                None => self.inner.read_range_result(path, offset, output),
            },
        }
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.file_size_result(relative),
            Some(None) => Err(FileError::InvalidPath),
            None => match self.kept(path) {
                Some(name) => self.memory.file_size_result(name),
                None => self.inner.file_size_result(path),
            },
        }
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.file_time(relative),
            Some(None) => None,
            None => match self.kept(path) {
                Some(name) => self.memory.file_time(name),
                None => self.inner.file_time(path),
            },
        }
    }

    fn set_time(&mut self, time: u64) {
        self.memory.set_time(time);
        self.inner.set_time(time);
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.write(relative, input),
            Some(None) => false,
            None => {
                self.inner.write(path, input)
                    || self
                        .saved(path)
                        .is_some_and(|name| self.memory.write(name, input))
            }
        }
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.append(relative, input),
            Some(None) => false,
            None => self.inner.append(path, input),
        }
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.write_at(relative, offset, input),
            Some(None) => false,
            None => match self.kept(path) {
                Some(name) => self.memory.write_at(name, offset, input),
                None => self.inner.write_at(path, offset, input),
            },
        }
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.identity(relative),
            Some(None) => None,
            None => match self.kept(path) {
                Some(name) => self.memory.identity(name),
                None => self.inner.identity(path),
            },
        }
    }

    fn is_file(&mut self, path: &str) -> bool {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.is_file(relative),
            Some(None) => false,
            None => self.kept(path).is_some() || self.inner.is_file(path),
        }
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        if root_path(path) {
            return Ok(true);
        }
        match memory_path(path) {
            Some(Some(relative)) => self.memory.is_directory_result(relative),
            Some(None) => Err(FileError::InvalidPath),
            None => self.inner.is_directory_result(path),
        }
    }

    fn delete(&mut self, path: &str) -> bool {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.delete(relative),
            Some(None) => false,
            None => self.inner.delete(path),
        }
    }

    fn create_directory(&mut self, path: &str) -> bool {
        match memory_path(path) {
            Some(_) => false,
            None => self.inner.create_directory(path),
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        match (memory_path(from), memory_path(to)) {
            (Some(Some(source)), Some(Some(destination))) => {
                self.memory.rename(source, destination)
            }
            (None, None) => self.inner.rename(from, to),
            _ => false,
        }
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        match memory_path(path) {
            Some(Some(relative)) => self.memory.set_length(relative, length),
            Some(None) => false,
            None => self.inner.set_length(path, length),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::alloc::{alloc, dealloc, Layout};
    use std::vec;
    use std::vec::Vec;

    struct FakeAllocator {
        pages: Vec<*mut u8>,
        total: u64,
        fail_at: Option<usize>,
        allocations: usize,
    }

    impl FakeAllocator {
        fn new(total_pages: usize) -> Self {
            Self {
                pages: Vec::new(),
                total: (total_pages * PAGE) as u64,
                fail_at: None,
                allocations: 0,
            }
        }
    }

    impl PageAllocator for FakeAllocator {
        fn allocate_page(&mut self) -> Option<*mut u8> {
            self.allocations += 1;
            if self.fail_at == Some(self.allocations) {
                return None;
            }
            let layout = Layout::from_size_align(PAGE, PAGE).unwrap();
            let page = unsafe { alloc(layout) };
            if page.is_null() {
                return None;
            }
            self.pages.push(page);
            Some(page)
        }

        fn free_page(&mut self, page: *mut u8) {
            let index = self.pages.iter().position(|candidate| *candidate == page).unwrap();
            self.pages.remove(index);
            unsafe { dealloc(page, Layout::from_size_align(PAGE, PAGE).unwrap()) };
        }

        fn total_memory(&self) -> u64 {
            self.total
        }
    }

    fn files(total_pages: usize) -> MemoryFiles<FakeAllocator> {
        MemoryFiles::new(FakeAllocator::new(total_pages))
    }

    #[test]
    fn files_span_pages_and_replace_atomically() {
        let mut files = files(32);
        let input = vec![0x5a; DATA_CAPACITY * 2 + 17];
        assert!(files.write("/TeSt.bin", &input));
        let mut output = vec![0; input.len()];
        assert_eq!(files.read("test.BIN", &mut output), Some(input.len()));
        assert_eq!(output, input);
        assert_eq!(files.read_range("TEST.BIN", input.len() as u64 - 3, &mut output[..3]), Some(3));
        assert_eq!(files.read_range("TEST.BIN", DATA_CAPACITY as u64 - 2, &mut output[..6]), Some(6));
        assert_eq!(&output[..6], &input[DATA_CAPACITY - 2..DATA_CAPACITY + 4]);
        assert_eq!(files.read_range("TEST.BIN", u64::MAX, &mut output), Some(0));
        assert!(files.write("test.bin", b"new"));
        assert_eq!(files.read("TEST.BIN", &mut output), Some(3));
        assert_eq!(&output[..3], b"new");
        assert!(files.delete("/TEST.BIN"));
        assert_eq!(files.allocator.pages.len(), 0);
        assert_eq!(files.used_memory(), 0);
    }

    #[test]
    fn memory_folder_pages_keep_sizes_and_times() {
        let mut files = files(16);
        files.set_time(123456);
        assert!(files.write("/a", b"abc"));
        assert!(files.write("/b", b"12345"));
        let mut cursor = 0;
        let mut names = Vec::new();
        let mut first_page = true;
        loop {
            let result = files.folder_read("", &mut cursor, &mut |name, _, size, time| {
                assert_eq!(time, 123456);
                assert_eq!(size, if name == b"a" { 3 } else { 5 });
                let accept = !first_page || names.is_empty();
                if accept {
                    names.push(name.to_vec());
                }
                accept
            }).unwrap();
            first_page = false;
            if !result.1 {
                break;
            }
        }
        assert_eq!(names.len(), 2);
        assert_eq!(cursor, crate::files::FOLDER_END);
        let mut wrong = 99;
        assert!(files.folder_read("", &mut wrong, &mut |_, _, _, _| true).is_err());
    }

    #[test]
    fn rename_and_resize_preserve_contents_and_refuse_collisions() {
        let mut files = files(32);
        let input = vec![0x33; DATA_CAPACITY + 19];
        assert!(files.write("/old name", &input));
        assert!(files.write("/other", b"other"));
        assert!(!files.rename("/old name", "/other"));
        assert!(files.rename("/old name", "/new name"));
        assert!(!files.is_file("/old name"));
        assert!(files.set_length("/new name", 3));
        let mut output = vec![0; input.len() + 20];
        assert_eq!(files.read("/new name", &mut output), Some(3));
        assert_eq!(&output[..3], &input[..3]);
        assert!(files.set_length("/new name", (input.len() + 20) as u64));
        let expected = output.len();
        assert_eq!(files.read("/new name", &mut output), Some(expected));
        assert_eq!(&output[..3], &input[..3]);
        assert!(output[3..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn failed_resize_keeps_the_old_file_and_releases_pages() {
        let mut files = files(32);
        assert!(files.write("/file", b"old contents"));
        let before = files.used_memory();
        files.allocator_mut().fail_at = Some(files.allocator.allocations + 2);
        assert!(!files.set_length("/file", (DATA_CAPACITY * 2) as u64));
        assert_eq!(files.used_memory(), before);
        let mut output = [0; 32];
        assert_eq!(files.read("/file", &mut output), Some(12));
        assert_eq!(&output[..12], b"old contents");
    }

    #[test]
    fn append_preserves_old_bytes_and_spans_pages() {
        let mut files = files(32);
        let old = vec![0x11; DATA_CAPACITY + 17];
        let extra = vec![0x22; DATA_CAPACITY + 3];
        assert!(files.write("/log", &old));
        assert!(files.append("/LOG", &extra));
        let mut output = vec![0; old.len() + extra.len()];
        assert_eq!(files.read("/log", &mut output), Some(output.len()));
        assert_eq!(&output[..old.len()], old);
        assert_eq!(&output[old.len()..], extra);
    }

    #[test]
    fn positional_writes_keep_identity_and_zero_fill() {
        let mut files = files(32);
        let old = vec![0x11; DATA_CAPACITY + 17];
        assert!(files.write("log", &old));
        let record = files.find("log").unwrap();
        let input = vec![0x22; 19];
        assert!(files.write_at("LOG", DATA_CAPACITY as u64 - 2, &input));
        assert_eq!(files.find("log"), Some(record));
        let mut expected = old.clone();
        expected.splice(DATA_CAPACITY - 2..DATA_CAPACITY - 2 + input.len(), input.iter().copied());
        assert!(files.write_at("log", expected.len() as u64 + 3, b"x"));
        expected.extend_from_slice(&[0, 0, 0, b'x']);
        let mut output = vec![0; expected.len()];
        assert_eq!(files.read("log", &mut output), Some(expected.len()));
        assert_eq!(output, expected);
        assert!(!files.write_at("log", u64::MAX, b"x"));
    }

    #[test]
    fn whole_replacement_keeps_identity_and_new_length_rules() {
        let mut files = files(32);
        assert!(files.write("log", b"old"));
        let identity = files.identity("LOG").unwrap();
        assert!(files.write("LOG", b"new content"));
        assert_eq!(files.identity("log"), Some(identity));
        let mut output = [0; 32];
        assert_eq!(files.read_range("log", 100, &mut output), Some(0));
        assert!(files.delete("log"));
        assert_eq!(files.identity("log"), None);
        assert!(files.write("log", b"replacement"));
        assert_ne!(files.identity("log"), Some(identity));
    }

    #[test]
    fn failed_positional_extension_keeps_the_record_and_contents() {
        let mut files = files(16);
        let old = vec![0x11; DATA_CAPACITY];
        assert!(files.write("log", &old));
        let record = files.find("log").unwrap();
        let before = files.used_memory();
        files.allocator_mut().fail_at = Some(files.allocator.allocations + 2);
        assert!(!files.write_at("log", 0, &vec![0x22; DATA_CAPACITY * 2 + 1]));
        assert_eq!(files.find("log"), Some(record));
        assert_eq!(files.used_memory(), before);
        let mut output = vec![0; old.len()];
        assert_eq!(files.read("log", &mut output), Some(old.len()));
        assert_eq!(output, old);
    }

    #[test]
    fn append_reuses_the_record_and_rolls_back_new_pages() {
        let mut files = files(16);
        assert!(files.write("log", &vec![0x11; DATA_CAPACITY]));
        let record = files.find("log").unwrap();
        assert!(files.append("LOG", b"small"));
        assert_eq!(files.find("log"), Some(record));
        let before = files.used_memory();
        files.allocator_mut().fail_at = Some(files.allocator.allocations + 2);
        assert!(!files.append("log", &vec![0x22; DATA_CAPACITY * 2]));
        let mut output = vec![0; DATA_CAPACITY + 5];
        assert_eq!(files.read("log", &mut output), Some(DATA_CAPACITY + 5));
        assert!(output[..DATA_CAPACITY].iter().all(|byte| *byte == 0x11));
        assert_eq!(&output[DATA_CAPACITY..], b"small");
        assert_eq!(files.used_memory(), before);
        assert_eq!(files.find("log"), Some(record));
    }

    #[test]
    fn failed_replacement_keeps_the_old_file() {
        let mut files = files(16);
        assert!(files.write("old", b"old contents"));
        let before = files.used_memory();
        files.allocator_mut().fail_at = Some(files.allocator.allocations + 2);
        assert!(!files.write("OLD", &vec![0x33; DATA_CAPACITY * 2]));
        let mut output = [0; 32];
        assert_eq!(files.read("old", &mut output), Some(12));
        assert_eq!(&output[..12], b"old contents");
        assert_eq!(files.used_memory(), before);
        assert_eq!(files.allocator.pages.len(), 2);
    }

    #[test]
    fn the_quarter_memory_limit_includes_metadata() {
        let mut files = files(8);
        assert!(files.write("one", &vec![1; DATA_CAPACITY]));
        assert!(!files.write("two", &vec![2; DATA_CAPACITY]));
        assert!(files.is_file("one"));
        assert!(!files.is_file("two"));
        assert!(files.delete("one"));
        assert!(files.write("two", b"two"));
    }

    #[test]
    fn replacement_at_quota_allows_the_old_pages_in_bytes() {
        let mut files = files(8);
        let input = vec![0x5a; DATA_CAPACITY];
        assert!(files.write("one", &input));
        assert_eq!(files.used_memory(), 2 * PAGE as u64);
        assert!(files.write("ONE", &input));
        assert!(files.set_length("one", DATA_CAPACITY as u64));
        let mut output = vec![0; input.len()];
        assert_eq!(files.read("one", &mut output), Some(input.len()));
        assert_eq!(output, input);
    }

    #[test]
    fn names_are_validated_and_case_is_ignored() {
        let mut files = files(16);
        assert!(!files.create_directory("new"));
        assert!(!files.create_directory("/"));
        for path in ["", ".", "..", "a/b", "a\\b", "a\n", "a\0"] {
            assert!(!files.write(path, b"x"), "{path}");
        }
        assert!(files.write("MiXeD", b"x"));
        assert!(files.is_file("mixed"));
        assert!(!files.is_directory("mixed"));
        assert!(files.is_directory("/"));
    }

    struct Inner;

    impl FileSystem for Inner {
        fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
            if matches!(path, "" | "/") {
                entry(b"tmp", true);
                entry(b"other", false);
            }
            true
        }
        fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> { None }
        fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> { None }
        fn write(&mut self, _: &str, _: &[u8]) -> bool { false }
        fn is_file(&mut self, _: &str) -> bool { false }
        fn is_directory(&mut self, path: &str) -> bool { matches!(path, "" | "/") }
        fn delete(&mut self, _: &str) -> bool { false }
        fn create_directory(&mut self, path: &str) -> bool { path == "/allowed" }
    }

    #[test]
    fn wrapper_routes_tmp_and_lists_it_once() {
        let mut files = WithMemoryFiles::new(Inner, FakeAllocator::new(16));
        assert!(!files.create_directory("/tmp/new"));
        assert!(!files.create_directory("/TMP"));
        assert!(!files.create_directory("/tmp//bad"));
        assert!(files.create_directory("/allowed"));
        assert!(!files.create_directory("/other"));
        assert!(files.write("/TMP/Name", b"memory"));
        assert!(files.is_file("tmp/name"));
        let mut names = Vec::new();
        assert!(files.list("/", &mut |name, is_dir| names.push((name.to_vec(), is_dir))));
        assert_eq!(names.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"tmp")).count(), 1);
        assert!(names.contains(&(b"other".to_vec(), false)));
        assert!(files.delete("/tmp/NAME"));
        assert!(!files.is_file("/tmp/name"));
        assert!(!files.write("/tmp//bad", b"x"));
        assert!(!files.is_file("/tmp//bad"));
        assert!(!files.list("/tmp//bad", &mut |_, _| {}));
        assert!(files.is_directory("/"));

        let mut no_disk = WithMemoryFiles::new(None::<Inner>, FakeAllocator::new(16));
        assert!(!no_disk.create_directory("/tmp/new"));
        assert!(!no_disk.create_directory("/allowed"));
        assert!(no_disk.write("/tmp/file", b"x"));
        assert_eq!(no_disk.read("/tmp/file", &mut [0; 1]), Some(1));
        assert!(no_disk.is_directory("/"));
        assert!(!no_disk.is_directory("/other"));
        assert_eq!(no_disk.read("/other", &mut [0; 1]), None);
        let mut names = Vec::new();
        assert!(no_disk.list("/", &mut |name, _| names.push(name.to_vec())));
        assert_eq!(names, [b"tmp".to_vec()]);
    }

    #[test]
    fn saves_at_the_root_are_kept_in_memory_when_asked_for() {
        let mut files = WithMemoryFiles::new(None::<Inner>, FakeAllocator::new(16))
            .keeping_saves(true);
        assert!(files.write("/note", b"saved"));
        let mut output = [0; 5];
        assert_eq!(files.read("note", &mut output), Some(5));
        assert_eq!(&output, b"saved");
        assert!(files.is_file("/tmp/note"));
        assert!(!files.write("sd/note", b"x"));
        assert!(!WithMemoryFiles::new(None::<Inner>, FakeAllocator::new(16)).write("/note", b"x"));
    }
}
