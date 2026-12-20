const PATH_CAPACITY: usize = 512;
const ERROR_INVALID_PATH: u64 = u64::MAX;
const ERROR_PROCESS_FULL: u64 = (-2i32) as i64 as u64;
const ERROR_PROCESS_NOT_FOUND: u64 = (-4i32) as i64 as u64;
const ERROR_PROCESS_BUSY: u64 = (-5i32) as i64 as u64;

fn copy_path(pointer: u64, output: &mut [u8; PATH_CAPACITY]) -> Option<usize> {
    let mut length = 0usize;
    while length < output.len() - 1 {
        let mut byte = [0u8; 1];
        let address = pointer.checked_add(length as u64)?;
        if !crate::process::memory::copy_from_user(address, &mut byte) {
            return None;
        }
        if byte[0] == 0 {
            return Some(length);
        }
        output[length] = byte[0];
        length += 1;
    }
    None
}

pub fn run(path_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match core::str::from_utf8(&path[..length]) {
        Ok(path) => path,
        Err(_) => return ERROR_INVALID_PATH,
    };
    match crate::program::spawn_detailed(path) {
        Ok(pid) => pid as u64,
        Err(error) if error == crate::process::ERROR_FULL => ERROR_PROCESS_FULL,
        Err(error) if error == crate::process::ERROR_NOT_FOUND => ERROR_PROCESS_NOT_FOUND,
        Err(_) => ERROR_INVALID_PATH,
    }
}

pub fn wait(pid: u64) -> u64 {
    if pid > i32::MAX as u64 {
        return ERROR_PROCESS_NOT_FOUND;
    }
    match crate::process::wait(pid as u32) {
        Ok(status) => status as i64 as u64,
        Err(error) if error == crate::process::ERROR_NOT_FOUND => ERROR_PROCESS_NOT_FOUND,
        Err(error) if error == crate::process::ERROR_BUSY => ERROR_PROCESS_BUSY,
        Err(_) => ERROR_PROCESS_NOT_FOUND,
    }
}
