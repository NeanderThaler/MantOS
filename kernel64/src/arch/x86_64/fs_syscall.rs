use crate::fs::{self, DirectoryEntryInfo};
use crate::process::memory::{copy_from_user, copy_to_user};
pub(crate) use crate::process::memory::valid_user_range;

const PATH_CAPACITY: usize = 512;
const LIST_CAPACITY: usize = 4096;
const READ_CAPACITY: usize = 65536;
const MAX_DIRECTORY_ENTRIES: usize = 256;

const ERROR_INVALID_PATH: u64 = u64::MAX;
const ERROR_INVALID_OUTPUT: u64 = u64::MAX - 1;
const ERROR_FILESYSTEM: u64 = u64::MAX - 2;
const ERROR_OUTPUT: u64 = u64::MAX - 3;
const ERROR_NOT_MOUNTED: u64 = u64::MAX - 4;

static mut DIRECTORY_ENTRIES: [DirectoryEntryInfo; MAX_DIRECTORY_ENTRIES] =
    [DirectoryEntryInfo::EMPTY; MAX_DIRECTORY_ENTRIES];

fn copy_path(pointer: u64, output: &mut [u8; PATH_CAPACITY]) -> Option<usize> {
    let mut length = 0usize;
    while length < PATH_CAPACITY - 1 {
        let address = pointer.checked_add(length as u64)?;
        if !valid_user_range(address, 1) {
            return None;
        }
        let byte = unsafe { core::ptr::read(address as *const u8) };
        if byte == 0 {
            return Some(length);
        }
        output[length] = byte;
        length += 1;
    }
    None
}

fn path_str(path: &[u8], length: usize) -> Option<&str> {
    core::str::from_utf8(&path[..length]).ok()
}

struct UserOutput {
    next: u64,
    written: usize,
    capacity: usize,
}

impl UserOutput {
    fn new(pointer: u64, capacity: usize) -> Option<Self> {
        if !valid_user_range(pointer, capacity) {
            return None;
        }
        Some(Self {
            next: pointer,
            written: 0,
            capacity,
        })
    }

    fn write(&mut self, bytes: &[u8]) -> bool {
        let end = match self.written.checked_add(bytes.len()) {
            Some(end) => end,
            None => return false,
        };
        if end > self.capacity {
            return false;
        }
        if !copy_to_user(self.next, bytes) {
            return false;
        }
        self.next += bytes.len() as u64;
        self.written = end;
        true
    }
}

fn format_entry(entry: &DirectoryEntryInfo, output: &mut UserOutput) -> bool {
    let mut name = [0u8; 258];
    if entry.name_len == 0 || entry.name_len + 2 > name.len() {
        return false;
    }
    let mut length = 0usize;
    for index in 0..entry.name_len {
        name[length] = entry.name[index];
        length += 1;
    }
    if entry.attributes & 0x10 != 0 {
        name[length] = b'/';
        length += 1;
    }
    name[length] = b'\n';
    length += 1;
    output.write(&name[..length])
}

pub fn list(path_pointer: u64, output_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let path_length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match path_str(&path, path_length) {
        Some(path) => path,
        None => return ERROR_INVALID_PATH,
    };
    let mut output = match UserOutput::new(output_pointer, LIST_CAPACITY) {
        Some(output) => output,
        None => return ERROR_INVALID_OUTPUT,
    };
    let mut file_system = match fs::file_system() {
        Some(file_system) => file_system,
        None => return ERROR_NOT_MOUNTED,
    };
    let entries = unsafe { &mut *core::ptr::addr_of_mut!(DIRECTORY_ENTRIES) };
    let count = match file_system.list_directory(path, entries) {
        Some(count) => count,
        None => return ERROR_FILESYSTEM,
    };
    for entry in entries[..count].iter() {
        if !format_entry(entry, &mut output) {
            return ERROR_OUTPUT;
        }
    }
    output.written as u64
}

pub fn read(path_pointer: u64, output_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let path_length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match path_str(&path, path_length) {
        Some(path) => path,
        None => return ERROR_INVALID_PATH,
    };
    if !valid_user_range(output_pointer, READ_CAPACITY) {
        return ERROR_INVALID_OUTPUT;
    }
    let mut file_system = match fs::file_system() {
        Some(file_system) => file_system,
        None => return ERROR_NOT_MOUNTED,
    };
    let output =
        unsafe { core::slice::from_raw_parts_mut(output_pointer as *mut u8, READ_CAPACITY) };
    match file_system.read_file(path, output) {
        Some(length) => length as u64,
        None => ERROR_FILESYSTEM,
    }
}

/// `range_pointer` points to the offset and the length, two `u64` numbers.
pub fn read_range(path_pointer: u64, range_pointer: u64, output_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let Some(path_length) = copy_path(path_pointer, &mut path) else {
        return ERROR_INVALID_PATH;
    };
    let Some(path) = path_str(&path, path_length) else {
        return ERROR_INVALID_PATH;
    };
    let mut range = [0u8; 16];
    if !copy_from_user(range_pointer, &mut range) {
        return ERROR_INVALID_OUTPUT;
    }
    let (offset, length) = range.split_at(8);
    let offset = u64::from_le_bytes(offset.try_into().unwrap_or([0xff; 8]));
    let length = u64::from_le_bytes(length.try_into().unwrap_or([0xff; 8]));
    if length > READ_CAPACITY as u64 || !valid_user_range(output_pointer, length as usize) {
        return ERROR_INVALID_OUTPUT;
    }
    let Some(mut file_system) = fs::file_system() else {
        return ERROR_NOT_MOUNTED;
    };
    let output =
        unsafe { core::slice::from_raw_parts_mut(output_pointer as *mut u8, length as usize) };
    match file_system.read_file_range(path, offset, output) {
        Some(length) => length as u64,
        None => ERROR_FILESYSTEM,
    }
}

pub fn exists(path_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let path_length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match path_str(&path, path_length) {
        Some(path) => path,
        None => return ERROR_INVALID_PATH,
    };
    let mut file_system = match fs::file_system() {
        Some(file_system) => file_system,
        None => return ERROR_NOT_MOUNTED,
    };
    if file_system.file_exists(path) {
        1
    } else {
        0
    }
}

pub fn write(path_pointer: u64, input_pointer: u64, length: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let path_length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match path_str(&path, path_length) {
        Some(path) => path,
        None => return ERROR_INVALID_PATH,
    };
    let length = match usize::try_from(length) {
        Ok(length) => length,
        Err(_) => return ERROR_INVALID_OUTPUT,
    };
    if length != 0 && !valid_user_range(input_pointer, length) {
        return ERROR_INVALID_OUTPUT;
    }
    let mut file_system = match fs::file_system() {
        Some(file_system) => file_system,
        None => return ERROR_NOT_MOUNTED,
    };
    let input: &[u8] = if length == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input_pointer as *const u8, length) }
    };
    if file_system.write_file(path, input) {
        0
    } else {
        ERROR_FILESYSTEM
    }
}

pub fn is_directory(path_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let path_length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match path_str(&path, path_length) {
        Some(path) => path,
        None => return ERROR_INVALID_PATH,
    };
    let mut file_system = match fs::file_system() {
        Some(file_system) => file_system,
        None => return ERROR_NOT_MOUNTED,
    };
    if file_system.directory_exists(path) {
        1
    } else {
        0
    }
}
