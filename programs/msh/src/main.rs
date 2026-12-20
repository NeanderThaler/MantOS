#![no_std]
#![cfg_attr(not(test), no_main)]

use core::arch::asm;
#[cfg(not(test))]
use core::panic::PanicInfo;

mod editor;
mod path;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

fn syscall1(number: u64, arg1: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!("int 0x80", inlateout("rax") number => result, in("rdi") arg1);
    }
    result
}

const SYS_FS_LIST: u64 = 3;
const SYS_FS_READ: u64 = 4;
const SYS_FS_IS_DIR: u64 = 5;
const SYS_TRANSLATE: u64 = 6;
const SYS_LAYOUT_RELOAD: u64 = 7;
const SYS_WRITE_UNICODE: u64 = 8;
const SYS_CLEAR_SCREEN: u64 = 9;
const SYS_SET_CURSOR: u64 = 10;
const SYS_WRITE_VGA: u64 = 11;
const SYS_FS_EXISTS: u64 = 12;
const SYS_FS_WRITE: u64 = 13;
const LIST_CAPACITY: usize = 4096;
const FILE_CAPACITY: usize = 65536;
const SAVE_CAPACITY: usize = FILE_CAPACITY * 2;

static mut LIST_BUFFER: [u8; LIST_CAPACITY] = [0; LIST_CAPACITY];
static mut FILE_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];
static mut SAVE_BUFFER: [u8; SAVE_CAPACITY] = [0; SAVE_CAPACITY];

fn syscall2(number: u64, arg1: u64, arg2: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1,
            in("rsi") arg2
        );
    }
    result
}

fn syscall3(number: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1,
            in("rsi") arg2,
            in("rdx") arg3
        );
    }
    result
}

fn sys_write_char(byte: u8) {
    syscall1(1, byte as u64);
}

fn sys_write_bytes(bytes: &[u8]) {
    for byte in bytes {
        sys_write_char(*byte);
    }
}

pub(crate) fn sys_write_str(text: &str) {
    sys_write_bytes(text.as_bytes());
}

fn sys_write_unicode(character: char) {
    syscall1(SYS_WRITE_UNICODE, character as u32 as u64);
}

pub(crate) fn sys_translate(scancode: u8, shift: bool) -> Option<char> {
    let result = syscall2(SYS_TRANSLATE, scancode as u64, shift as u64);
    if result == 0 || result > 0x10ffff {
        None
    } else {
        core::char::from_u32(result as u32)
    }
}

fn sys_reload_layout() -> Option<u64> {
    let result = syscall1(SYS_LAYOUT_RELOAD, 0);
    if result == u64::MAX {
        None
    } else {
        Some(result)
    }
}

fn append_character(buffer: &mut [u8], length: &mut usize, character: char) -> bool {
    let mut encoded = [0u8; 4];
    let bytes = character.encode_utf8(&mut encoded).as_bytes();
    if *length + bytes.len() > buffer.len() {
        return false;
    }
    buffer[*length..*length + bytes.len()].copy_from_slice(bytes);
    *length += bytes.len();
    true
}

fn remove_last_character(buffer: &[u8], length: &mut usize) {
    let mut start = *length - 1;
    while start > 0 && buffer[start] & 0xc0 == 0x80 {
        start -= 1;
    }
    *length = start;
}

fn list_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(LIST_BUFFER) as *mut u8,
            LIST_CAPACITY,
        )
    }
}

pub(crate) fn file_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(FILE_BUFFER) as *mut u8,
            FILE_CAPACITY,
        )
    }
}

pub(crate) fn save_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(SAVE_BUFFER) as *mut u8,
            SAVE_CAPACITY,
        )
    }
}

fn sys_failed(result: u64) -> bool {
    (result as i64) < 0
}

pub(crate) fn sys_clear_screen() {
    syscall1(SYS_CLEAR_SCREEN, 0);
}

pub(crate) fn sys_set_cursor(row: usize, column: usize) {
    syscall2(SYS_SET_CURSOR, row as u64, column as u64);
}

pub(crate) fn sys_write_vga(bytes: &[u8]) {
    if !bytes.is_empty() {
        syscall2(SYS_WRITE_VGA, bytes.as_ptr() as u64, bytes.len() as u64);
    }
}

pub(crate) fn sys_file_exists(path: &[u8]) -> Option<bool> {
    let result = syscall1(SYS_FS_EXISTS, path.as_ptr() as u64);
    if sys_failed(result) {
        None
    } else {
        Some(result == 1)
    }
}

pub(crate) fn sys_path_is_directory(path: &[u8]) -> bool {
    syscall1(SYS_FS_IS_DIR, path.as_ptr() as u64) == 1
}

pub(crate) fn sys_read_file(path: &[u8], output: &mut [u8]) -> Option<usize> {
    let result = syscall2(SYS_FS_READ, path.as_ptr() as u64, output.as_mut_ptr() as u64);
    if sys_failed(result) || result as usize > output.len() {
        None
    } else {
        Some(result as usize)
    }
}

pub(crate) fn sys_write_file(path: &[u8], data: &[u8]) -> bool {
    syscall3(
        SYS_FS_WRITE,
        path.as_ptr() as u64,
        data.as_ptr() as u64,
        data.len() as u64,
    ) == 0
}

pub(crate) fn sys_read_char() -> u8 {
    syscall1(2, 0) as u8
}

fn sys_exit() -> ! {
    syscall1(0, 0);
    loop {
        core::hint::spin_loop();
    }
}

fn command_equals(command: &[u8], expected: &[u8]) -> bool {
    command.len() == expected.len()
        && command
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

fn command_argument<'a>(command: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if command.len() <= prefix.len() || command[..prefix.len()] != prefix[..] {
        return None;
    }
    Some(&command[prefix.len()..])
}

fn list_directory(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let _path_length = match path::resolve(&cwd[..cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_str("Path too long\n");
            return;
        }
    };
    let output = list_output();
    let result = syscall2(
        SYS_FS_LIST,
        resolved.as_ptr() as u64,
        output.as_mut_ptr() as u64,
    );
    if sys_failed(result) {
        sys_write_str("Could not list directory\n");
        return;
    }
    let length = result as usize;
    if length > output.len() {
        sys_write_str("Invalid directory response\n");
        return;
    }
    sys_write_bytes(&output[..length]);
}

fn read_file(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let _path_length = match path::resolve(&cwd[..cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_str("Path too long\n");
            return;
        }
    };
    let output = file_output();
    let result = syscall2(
        SYS_FS_READ,
        resolved.as_ptr() as u64,
        output.as_mut_ptr() as u64,
    );
    if sys_failed(result) {
        sys_write_str("Could not read file\n");
        return;
    }
    let length = result as usize;
    if length > output.len() {
        sys_write_str("Invalid file response\n");
        return;
    }
    sys_write_bytes(&output[..length]);
}

fn change_directory(argument: &[u8], cwd: &mut [u8; path::PATH_CAPACITY], cwd_length: &mut usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let path_length = match path::resolve(&cwd[..*cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_str("Path too long\n");
            return;
        }
    };
    if syscall1(SYS_FS_IS_DIR, resolved.as_ptr() as u64) != 1 {
        sys_write_str("Not a directory\n");
        return;
    }
    cwd[..path_length].copy_from_slice(&resolved[..path_length]);
    cwd[path_length] = 0;
    *cwd_length = path_length;
}

fn handle_command(
    command: &[u8],
    cwd: &mut [u8; path::PATH_CAPACITY],
    cwd_length: &mut usize,
) -> bool {
    if command.is_empty() {
        return false;
    }
    if command_equals(command, b"exit") {
        return true;
    }
    if command_equals(command, b"help") {
        sys_write_str("Commands: help, exit, ls [path], cat <path>, edit [file], nano [file], cd [path], pwd, layout\n");
        return false;
    }
    if command_equals(command, b"edit") || command_equals(command, b"nano") {
        editor::run(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"edit ") {
        editor::run(argument, cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"nano ") {
        editor::run(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"layout") {
        if let Some(layout) = sys_reload_layout() {
            if layout == 1 {
                sys_write_str("Keyboard layout: German\n");
            } else {
                sys_write_str("Keyboard layout: English\n");
            }
        } else {
            sys_write_str("Could not reload keyboard layout\n");
        }
        return false;
    }
    if command_equals(command, b"pwd") {
        sys_write_bytes(&cwd[..*cwd_length]);
        sys_write_char(b'\n');
        return false;
    }
    if command_equals(command, b"ls") {
        list_directory(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"ls ") {
        list_directory(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"cd") {
        change_directory(b"/", cwd, cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"cd ") {
        change_directory(argument, cwd, cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"cat ") {
        read_file(argument, cwd, *cwd_length);
        return false;
    }
    sys_write_str("Unknown command\n");
    false
}

#[no_mangle]
extern "C" fn msh_main() -> ! {
    let mut line = [0u8; path::MAX_PATH];
    let mut length = 0usize;
    let mut cwd = [0u8; path::PATH_CAPACITY];
    cwd[0] = b'/';
    let mut cwd_length = 1usize;
    let mut shift = false;
    sys_write_str("msh> ");

    loop {
        let scancode = sys_read_char();
        if scancode == 0 {
            core::hint::spin_loop();
            continue;
        }

        match scancode {
            0x2a | 0x36 => shift = true,
            0xaa | 0xb6 => shift = false,
            0x1c => {
                sys_write_char(b'\n');
                if handle_command(&line[..length], &mut cwd, &mut cwd_length) {
                    sys_exit();
                }
                length = 0;
                shift = false;
                sys_write_str("msh> ");
            }
            0x0e => {
                if length > 0 {
                    remove_last_character(&line, &mut length);
                    sys_write_char(0x08);
                }
            }
            _ => {
                if let Some(character) = sys_translate(scancode, shift) {
                    if append_character(&mut line, &mut length, character) {
                        sys_write_unicode(character);
                    }
                }
            }
        }
    }
}
