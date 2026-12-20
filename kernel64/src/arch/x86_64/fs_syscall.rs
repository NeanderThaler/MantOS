use crate::fs::{self, DirectoryEntryInfo};

const PATH_CAPACITY: usize = 512;
const LIST_CAPACITY: usize = 4096;
const READ_CAPACITY: usize = 65536;
const MAX_DIRECTORY_ENTRIES: usize = 256;

const USER_PROGRAM_START: u64 = 0x400000;
const USER_PROGRAM_END: u64 = 0x500000;
const USER_STACK_START: u64 = 0x700000;
const USER_STACK_END: u64 = 0x800000;

const ERROR_INVALID_PATH: u64 = u64::MAX;
const ERROR_INVALID_OUTPUT: u64 = u64::MAX - 1;
const ERROR_FILESYSTEM: u64 = u64::MAX - 2;
const ERROR_OUTPUT: u64 = u64::MAX - 3;
const ERROR_NOT_MOUNTED: u64 = u64::MAX - 4;

static mut DIRECTORY_ENTRIES: [DirectoryEntryInfo; MAX_DIRECTORY_ENTRIES] =
    [DirectoryEntryInfo::EMPTY; MAX_DIRECTORY_ENTRIES];

fn valid_user_range(address: u64, length: usize) -> bool {
    let end = match address.checked_add(length as u64) {
        Some(end) => end,
        None => return false,
    };
    (address >= USER_PROGRAM_START && end <= USER_PROGRAM_END)
        || (address >= USER_STACK_START && end <= USER_STACK_END)
}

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
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.next as *mut u8, bytes.len());
        }
        self.next += bytes.len() as u64;
        self.written = end;
        true
    }
}

fn format_entry(entry: &DirectoryEntryInfo, output: &mut UserOutput) -> bool {
    let mut name = [0u8; 14];
    let mut length = 0usize;
    let base_length = (0..8)
        .rev()
        .find(|index| entry.name[*index] != b' ')
        .map(|index| index + 1)
        .unwrap_or(0);
    let extension_length = (0..3)
        .rev()
        .find(|index| entry.name[8 + *index] != b' ')
        .map(|index| index + 1)
        .unwrap_or(0);

    for index in 0..base_length {
        name[length] = entry.name[index];
        length += 1;
    }
    if extension_length != 0 {
        name[length] = b'.';
        length += 1;
        for index in 0..extension_length {
            name[length] = entry.name[8 + index];
            length += 1;
        }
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
    let file_system = match fs::file_system() {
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
    let file_system = match fs::file_system() {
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
    let file_system = match fs::file_system() {
        Some(file_system) => file_system,
        None => return ERROR_NOT_MOUNTED,
    };
    if file_system.directory_exists(path) {
        1
    } else {
        0
    }
}
