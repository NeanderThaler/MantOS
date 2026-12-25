//! The system calls with which programs use files.

use crate::files::FileSystem;
use crate::keyboard_layout;
use crate::runtime::Target;
use crate::settings;
use crate::lfn::NAME_CAPACITY;
use crate::syscall::{
    copy_path, ERROR_FILESYSTEM, ERROR_INVALID_OUTPUT, ERROR_INVALID_PATH, READ_CAPACITY,
};

const LIST_CAPACITY: usize = 4096;
/// The longest UTF-8 name on a FAT disk, and the characters after it.
const LINE_CAPACITY: usize = NAME_CAPACITY + 2;
const FILE_PATH_CAPACITY: usize = NAME_CAPACITY + 2;
/// Used before there was a folder for settings.
const OLD_LAYOUT_PATH: &str = "/keyboard.conf";
const LAYOUT_CAPACITY: usize = 512;

const ERROR_OUTPUT: u64 = u64::MAX - 3;
const ERROR_NOT_MOUNTED: u64 = u64::MAX - 4;

#[repr(C)]
struct FolderRequest {
    cursor: u64,
    capacity: u64,
    returned: u64,
}

/// Copies the path from the program and lets an operation use it with the files.
#[inline(never)]
fn with_path<T: Target>(
    address: u64,
    operation: impl FnOnce(&mut dyn FileSystem, &str) -> Option<u64>,
) -> u64 {
    let mut buffer = [0; FILE_PATH_CAPACITY];
    let Some(path) = copy_path::<T>(address, &mut buffer) else {
        return ERROR_INVALID_PATH;
    };
    match T::files_at(path, |files| operation(files, path)) {
        Some(result) => result.unwrap_or(ERROR_FILESYSTEM),
        None => ERROR_NOT_MOUNTED,
    }
}

/// Writes one name per line, with a `/` after the name of a directory.
#[inline(never)]
pub fn list<T: Target>(path: u64, output: u64) -> u64 {
    with_path::<T>(path, |files, path| {
        if !T::writable(output, LIST_CAPACITY) {
            return Some(ERROR_INVALID_OUTPUT);
        }
        let mut written = 0;
        let mut fits = true;
        let listed = files.list(path, &mut |name, is_directory| {
            let mut line = [0; LINE_CAPACITY];
            let end: &[u8] = if is_directory { b"/\n" } else { b"\n" };
            let length = name.len() + end.len();
            if name.is_empty() || length > LINE_CAPACITY || written + length > LIST_CAPACITY {
                fits = false;
            }
            if fits {
                line[..name.len()].copy_from_slice(name);
                line[name.len()..length].copy_from_slice(end);
                fits = T::copy_to_user(output + written as u64, &line[..length]);
                written += length;
            }
        });
        listed.then_some(if fits { written as u64 } else { ERROR_OUTPUT })
    })
}

/// Reads packed directory entries without retaining a folder in the kernel.
#[inline(never)]
pub fn folder_read<T: Target>(path: u64, request: u64, output: u64) -> u64 {
    let request_address = request;
    let mut path_buffer = [0; FILE_PATH_CAPACITY];
    let Some(path) = copy_path::<T>(path, &mut path_buffer) else {
        return ERROR_INVALID_PATH;
    };
    let mut request = FolderRequest { cursor: 0, capacity: 0, returned: 0 };
    if !T::copy_from_user(request_address, unsafe {
        core::slice::from_raw_parts_mut(
            (&mut request as *mut FolderRequest).cast::<u8>(),
            size_of::<FolderRequest>(),
        )
    }) {
        return ERROR_INVALID_OUTPUT;
    }
    let Ok(capacity) = usize::try_from(request.capacity) else {
        return ERROR_INVALID_OUTPUT;
    };
    if !T::writable(output, capacity) {
        return ERROR_INVALID_OUTPUT;
    }
    let result = T::files_at(path, |files| {
        let mut returned = 0usize;
        let mut entries = 0usize;
        let mut failed = false;
        let mut too_small = false;
        let read = files.folder_read(path, &mut request.cursor, &mut |name, is_dir, size, time| {
            if name.is_empty() || name.len() > u32::MAX as usize {
                too_small = true;
                return false;
            }
            let length = 24usize
                .checked_add(name.len())
                .and_then(|length| length.checked_add(7))
                .map(|length| length / 8 * 8);
            let Some(length) = length else {
                too_small = true;
                return false;
            };
            if returned.checked_add(length).is_none_or(|end| end > capacity) {
                too_small = true;
                return false;
            }
            let mut header = [0u8; 24];
            header[..8].copy_from_slice(&size.to_le_bytes());
            header[8..16].copy_from_slice(&time.to_le_bytes());
            let kind: u32 = if is_dir { 2 } else { 1 };
            header[16..20].copy_from_slice(&kind.to_le_bytes());
            header[20..24].copy_from_slice(&(name.len() as u32).to_le_bytes());
            if !T::copy_to_user(output + returned as u64, &header)
                || !T::copy_to_user(output + returned as u64 + 24, name)
                || !T::copy_to_user(
                    output + returned as u64 + 24 + name.len() as u64,
                    &[0u8; 8][..length - 24 - name.len()],
                )
            {
                failed = true;
                return false;
            }
            returned += length;
            entries += 1;
            true
        });
        match read {
            Ok((_, true)) if returned == 0 => Some(ERROR_OUTPUT),
            Ok(_) if too_small && returned == 0 => Some(ERROR_OUTPUT),
            Ok(_) if failed => Some(ERROR_INVALID_OUTPUT),
            Ok(_) => {
                request.returned = entries as u64;
                Some(0)
            }
            Err(crate::files::FileError::OutputTooSmall) => Some(ERROR_OUTPUT),
            Err(_) => Some(ERROR_FILESYSTEM),
        }
    });
    match result {
        Some(Some(result)) => {
            if T::copy_to_user(request_address, unsafe {
                core::slice::from_raw_parts(
                    (&request as *const FolderRequest).cast::<u8>(),
                    size_of::<FolderRequest>(),
                )
            }) {
                result
            } else {
                ERROR_INVALID_OUTPUT
            }
        }
        Some(None) => ERROR_NOT_MOUNTED,
        None => ERROR_NOT_MOUNTED,
    }
}

pub fn read<T: Target>(path: u64, output: u64) -> u64 {
    with_path::<T>(path, |files, path| {
        let Some(mut output) = T::user_buffer(output, READ_CAPACITY, true) else {
            return Some(ERROR_INVALID_OUTPUT);
        };
        files.read(path, unsafe { &mut *output }).map(|length| length as u64)
    })
}

/// `range` points to the offset and the length, two `u64` numbers.
#[inline(never)]
pub fn read_range<T: Target>(path: u64, range: u64, output: u64) -> u64 {
    with_path::<T>(path, |files, path| {
        let mut bytes = [0; 16];
        if !T::copy_from_user(range, &mut bytes) {
            return Some(ERROR_INVALID_OUTPUT);
        }
        let range = u128::from_le_bytes(bytes);
        let (offset, length) = (range as u64, (range >> 64) as u64);
        let output = (length <= READ_CAPACITY as u64)
            .then(|| T::user_buffer(output, length as usize, true))
            .flatten();
        let Some(mut output) = output else {
            return Some(ERROR_INVALID_OUTPUT);
        };
        files.read_range(path, offset, unsafe { &mut *output }).map(|length| length as u64)
    })
}

/// Creates a file or replaces its content.
pub fn write<T: Target>(path: u64, input: u64, length: u64) -> u64 {
    let time = T::date().unwrap_or(0);
    with_path::<T>(path, |files, path| {
        let input = usize::try_from(length)
            .ok()
            .and_then(|length| T::user_buffer(input, length, false));
        let Some(input) = input else {
            return Some(ERROR_INVALID_OUTPUT);
        };
        files.set_time(time);
        files.write(path, unsafe { &*input }).then_some(0)
    })
}

pub fn delete<T: Target>(path: u64) -> u64 {
    with_path::<T>(path, |files, path| {
        let deleted = files.delete(path);
        if deleted {
            crate::io::invalidate_paths::<T>(&[path]);
        }
        Some(deleted.into())
    })
}

pub fn make_directory<T: Target>(path: u64) -> u64 {
    let time = T::date().unwrap_or(0);
    with_path::<T>(path, |files, path| {
        files.set_time(time);
        Some(files.create_directory(path).into())
    })
}

#[inline(never)]
pub fn rename<T: Target>(from: u64, to: u64) -> u64 {
    let mut source_buffer = [0; FILE_PATH_CAPACITY];
    let mut destination_buffer = [0; FILE_PATH_CAPACITY];
    let Some(source) = copy_path::<T>(from, &mut source_buffer) else {
        return ERROR_INVALID_PATH;
    };
    let Some(destination) = copy_path::<T>(to, &mut destination_buffer) else {
        return ERROR_INVALID_PATH;
    };
    match T::files_at(source, |files| {
        let renamed = files.rename(source, destination);
        if renamed {
            crate::io::invalidate_paths::<T>(&[source, destination]);
        }
        Some(renamed.into())
    }) {
        Some(result) => result.unwrap_or(ERROR_FILESYSTEM),
        None => ERROR_NOT_MOUNTED,
    }
}

pub fn set_length<T: Target>(path: u64, length: u64) -> u64 {
    let time = T::date().unwrap_or(0);
    with_path::<T>(path, |files, path| {
        files.set_time(time);
        Some(files.set_length(path, length).into())
    })
}

pub fn exists<T: Target>(path: u64) -> u64 {
    with_path::<T>(path, |files, path| Some(files.is_file(path).into()))
}

pub fn is_directory<T: Target>(path: u64) -> u64 {
    with_path::<T>(path, |files, path| Some(files.is_directory(path).into()))
}

/// Reads the keyboard layout from its configuration file.
#[inline(never)]
pub fn reload_layout<T: Target>() -> bool {
    let mut bytes = [0; LAYOUT_CAPACITY];
    let is_new = T::files(|files| files.is_file(settings::KEYBOARD)) == Some(true);
    let path = if is_new { settings::KEYBOARD } else { OLD_LAYOUT_PATH };
    let layout = T::files(|files| files.read(path, &mut bytes))
        .flatten()
        .and_then(|length| core::str::from_utf8(&bytes[..length]).ok())
        .and_then(|text| match is_new {
            true => settings::keyboard_layout(text),
            false => keyboard_layout::parse_layout_config(text),
        });
    if let Some(layout) = layout {
        keyboard_layout::set_layout(layout);
    }
    layout.is_some()
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::files::EXAMPLE_HELLO;
    use crate::runtime::tests::{set_running, user_memory, Machine};
    use std::vec::Vec;

    const OUTPUT: u64 = 32;

    /// A path at zero, a range at 16 and space for the output.
    fn set_path(path: &str, range: (u64, u64), space: usize) {
        let mut memory: Vec<u8> = path.bytes().collect();
        memory.resize(16, 0);
        memory.extend(range.0.to_le_bytes());
        memory.extend(range.1.to_le_bytes());
        memory.resize(OUTPUT as usize + space, 0);
        set_running(Some(0), &memory);
    }

    fn output(length: u64) -> Vec<u8> {
        user_memory()[OUTPUT as usize..][..length as usize].to_vec()
    }

    #[test]
    fn directories_are_listed_line_by_line() {
        set_path("/", (0, 0), LIST_CAPACITY);
        let length = list::<Machine>(0, OUTPUT);
        assert_eq!(output(length), b"hello.txt\ndocs/\n");
        assert_eq!(is_directory::<Machine>(0), 1);
        assert_eq!(exists::<Machine>(0), 0);

        set_path("/hello.txt", (0, 0), LIST_CAPACITY - 1);
        assert_eq!(list::<Machine>(0, OUTPUT), ERROR_INVALID_OUTPUT);
        set_path("/hello.txt", (0, 0), LIST_CAPACITY);
        assert_eq!(list::<Machine>(0, OUTPUT), ERROR_FILESYSTEM);
        assert_eq!(is_directory::<Machine>(0), 0);
        assert_eq!(exists::<Machine>(0), 1);
    }

    #[test]
    fn folder_read_pages_packed_entries_and_rejects_small_capacity() {
        let mut memory = b"/\0".to_vec();
        memory.resize(16, 0);
        memory.extend(0u64.to_le_bytes());
        memory.extend(1024u64.to_le_bytes());
        memory.extend(0u64.to_le_bytes());
        memory.resize(64 + 1024, 0);
        set_running(Some(0), &memory);
        assert_eq!(folder_read::<Machine>(0, 16, 64), 0);
        let request = &user_memory()[16..40];
        let returned = u64::from_le_bytes(request[16..24].try_into().unwrap());
        assert_eq!(returned, 2);
        let first = &user_memory()[64..];
        assert_eq!(&first[..8], &(EXAMPLE_HELLO.len() as u64).to_le_bytes());
        assert_eq!(&first[16..20], &1u32.to_le_bytes());
        assert_eq!(&first[20..24], &9u32.to_le_bytes());
        assert_eq!(&first[24..33], b"hello.txt");

        memory[16..24].copy_from_slice(&0u64.to_le_bytes());
        memory[24..32].copy_from_slice(&1u64.to_le_bytes());
        set_running(Some(0), &memory);
        assert_eq!(folder_read::<Machine>(0, 16, 64), ERROR_OUTPUT);
    }

    #[test]
    fn files_are_read_whole_or_in_parts() {
        set_path("/hello.txt", (6, 4), READ_CAPACITY);
        assert_eq!(read::<Machine>(0, OUTPUT), EXAMPLE_HELLO.len() as u64);
        assert_eq!(output(EXAMPLE_HELLO.len() as u64), EXAMPLE_HELLO);
        assert_eq!(read_range::<Machine>(0, 16, OUTPUT), 4);
        assert_eq!(output(4), EXAMPLE_HELLO[6..10]);

        set_path("/hello.txt", (17, 100), 100);
        assert_eq!(read_range::<Machine>(0, 16, OUTPUT), 2, "the file ends");
        assert_eq!(read::<Machine>(0, OUTPUT), ERROR_INVALID_OUTPUT, "too little space");
        set_path("/hello.txt", (u64::MAX, 100), 100);
        assert_eq!(read_range::<Machine>(0, 16, OUTPUT), 0);
        set_path("/hello.txt", (0, u64::MAX), 100);
        assert_eq!(read_range::<Machine>(0, 16, OUTPUT), ERROR_INVALID_OUTPUT);
        set_path("/missing", (0, 4), READ_CAPACITY);
        assert_eq!(read::<Machine>(0, OUTPUT), ERROR_FILESYSTEM);
        assert_eq!(read::<Machine>(1 << 40, OUTPUT), ERROR_INVALID_PATH);
    }

    #[test]
    fn a_read_only_file_system_refuses_to_write() {
        set_path("/new.txt", (0, 0), 4);
        assert_eq!(write::<Machine>(0, OUTPUT, 4), ERROR_FILESYSTEM);
        assert_eq!(write::<Machine>(0, OUTPUT, 5), ERROR_INVALID_OUTPUT);
        assert!(!reload_layout::<Machine>(), "it has no configuration file");
        set_path("/hello.txt", (0, 0), 4);
        assert_eq!(delete::<Machine>(0), 0);
    }
}
