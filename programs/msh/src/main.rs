#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

use core::arch::asm;
use mantos_sdk as sdk;
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

mod editor;
mod path;

#[cfg(all(not(test), target_os = "none"))]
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

const SYS_WRITE_CHAR: u64 = 1;
const SYS_WRITE_BYTES: u64 = 22;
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
const SYS_RUN: u64 = 14;
const SYS_WAIT: u64 = 15;
const SYS_RUN_WITH_ARGS: u64 = 32;
const MAX_ARGUMENTS: usize = 4;
const DEFAULT_SEARCH_PATH: &[u8] = b"/bin";
const LIST_CAPACITY: usize = 4096;
const FILE_CAPACITY: usize = 65536;
const SAVE_CAPACITY: usize = FILE_CAPACITY * 2;

static mut LIST_BUFFER: [u8; LIST_CAPACITY] = [0; LIST_CAPACITY];
static mut FILE_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];
static mut SAVE_BUFFER: [u8; SAVE_CAPACITY] = [0; SAVE_CAPACITY];
static mut TERMINAL_ID: u64 = 0;

fn terminal_id() -> u64 {
    unsafe { TERMINAL_ID }
}

fn initialize_terminal() -> bool {
    if sdk::argument_count() < 1 {
        return true;
    }
    let mut buffer = [0u8; 32];
    let Some(length) = sdk::argument(0, &mut buffer) else {
        return false;
    };
    let mut id = 0u64;
    for byte in &buffer[..length] {
        if !byte.is_ascii_digit() {
            return false;
        }
        id = id * 10 + u64::from(byte - b'0');
    }
    if (1..=4).contains(&id) && sdk::terminal_bind(id) == 0 {
        unsafe { *core::ptr::addr_of_mut!(TERMINAL_ID) = id };
        true
    } else {
        false
    }
}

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
    if terminal_id() != 0 {
        let bytes = [byte];
        let _ = sdk::terminal_write(terminal_id(), &bytes);
        return;
    }
    syscall1(SYS_WRITE_CHAR, byte as u64);
}

fn sys_write_bytes(bytes: &[u8]) {
    if terminal_id() != 0 {
        let _ = sdk::terminal_write(terminal_id(), bytes);
        return;
    }
    let result = syscall2(
        SYS_WRITE_BYTES,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    );
    if result == u64::MAX {
        for byte in bytes {
            sys_write_char(*byte);
        }
    }
}

pub(crate) fn sys_write_str(text: &str) {
    sys_write_bytes(text.as_bytes());
}

fn sys_write_unicode(character: char) {
    let mut encoded = [0u8; 4];
    if terminal_id() != 0 {
        let _ = sdk::terminal_write(
            terminal_id(),
            character.encode_utf8(&mut encoded).as_bytes(),
        );
        return;
    }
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
    if terminal_id() == 0 {
        syscall1(SYS_CLEAR_SCREEN, 0);
    }
}

pub(crate) fn sys_set_cursor(row: usize, column: usize) {
    if terminal_id() == 0 {
        syscall2(SYS_SET_CURSOR, row as u64, column as u64);
    }
}

pub(crate) fn sys_write_vga(bytes: &[u8]) {
    if !bytes.is_empty() {
        if terminal_id() != 0 {
            sys_write_bytes(bytes);
        } else {
            syscall2(SYS_WRITE_VGA, bytes.as_ptr() as u64, bytes.len() as u64);
        }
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

fn sys_run(path: &[u8]) -> i64 {
    syscall1(SYS_RUN, path.as_ptr() as u64) as i64
}

fn sys_run_with_args(
    path: &[u8],
    arguments: &[[u8; path::PATH_CAPACITY]; MAX_ARGUMENTS],
    count: usize,
) -> i64 {
    let mut pointers = [0u64; MAX_ARGUMENTS];
    for index in 0..count {
        pointers[index] = arguments[index].as_ptr() as u64;
    }
    syscall3(
        SYS_RUN_WITH_ARGS,
        path.as_ptr() as u64,
        pointers.as_ptr() as u64,
        count as u64,
    ) as i64
}

fn sys_wait(pid: u32) -> i64 {
    syscall1(SYS_WAIT, pid as u64) as i64
}

pub(crate) fn sys_read_char() -> u8 {
    if terminal_id() != 0 {
        let mut buffer = [0u8; 1];
        loop {
            let result = sdk::terminal_read(terminal_id(), &mut buffer);
            if result > 0 {
                return buffer[0];
            }
            if result < 0 {
                return 0;
            }
            sdk::yield_now();
        }
    }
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

fn format_decimal(mut value: u32, output: &mut [u8]) -> Option<usize> {
    let mut digits = [0u8; 10];
    let mut start = digits.len();
    if value == 0 {
        start -= 1;
        digits[start] = b'0';
    } else {
        while value != 0 {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    let length = digits.len() - start;
    if output.len() < length {
        return None;
    }
    output[..length].copy_from_slice(&digits[start..]);
    Some(length)
}

fn start_executable(
    command: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: &[u8],
    search_path_length: usize,
) -> Option<u32> {
    let mut parts = command.split(|byte| *byte == b' ');
    let executable = parts.next().unwrap_or(command);
    let mut argument_buffers = [[0u8; path::PATH_CAPACITY]; MAX_ARGUMENTS];
    let mut argument_count = 0usize;
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if argument_count == MAX_ARGUMENTS || part.len() >= path::PATH_CAPACITY {
            sys_write_str("Too many arguments\n");
            return None;
        }
        argument_buffers[argument_count][..part.len()].copy_from_slice(part);
        argument_buffers[argument_count][part.len()] = 0;
        argument_count += 1;
    }

    let mut resolved = [0u8; path::PATH_CAPACITY];
    let length = match path::resolve_executable(
        &cwd[..cwd_length],
        &search_path[..search_path_length],
        executable,
        &mut resolved,
        |candidate| sys_file_exists(candidate) == Some(true),
    ) {
        Some(length) => length,
        None => {
            sys_write_str("Executable not found\n");
            return None;
        }
    };
    let pid = if argument_count == 0 {
        sys_run(&resolved[..=length])
    } else {
        sys_run_with_args(&resolved[..=length], &argument_buffers, argument_count)
    };
    if pid <= 0 || pid > u32::MAX as i64 {
        sys_write_str("Could not run executable\n");
        return None;
    }
    Some(pid as u32)
}

fn run_executable(
    command: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: &[u8],
    search_path_length: usize,
) {
    let Some(pid) = start_executable(command, cwd, cwd_length, search_path, search_path_length)
    else {
        return;
    };
    let status = sys_wait(pid);
    if status < 0 {
        sys_write_str("Could not wait for executable\n");
    } else if status != 0 {
        sys_write_str("Executable exited with an error\n");
    }
}

fn spawn_executable(
    command: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: &[u8],
    search_path_length: usize,
) {
    if let Some(pid) = start_executable(command, cwd, cwd_length, search_path, search_path_length) {
        let mut line = [0u8; 16];
        line[..4].copy_from_slice(b"pid=");
        let Some(length) = format_decimal(pid, &mut line[4..15]) else {
            return;
        };
        line[4 + length] = b'\n';
        sys_write_bytes(&line[..5 + length]);
    }
}

fn parse_pid(argument: &[u8]) -> Option<u32> {
    if argument.is_empty() || argument.len() > 10 {
        return None;
    }
    let mut pid = 0u32;
    for byte in argument {
        if !byte.is_ascii_digit() {
            return None;
        }
        pid = pid
            .checked_mul(10)?
            .checked_add((byte - b'0') as u32)?;
    }
    if pid == 0 { None } else { Some(pid) }
}

fn wait_executable(argument: &[u8]) {
    let Some(pid) = parse_pid(argument) else {
        sys_write_str("Usage: wait <pid>\n");
        return;
    };
    let status = sys_wait(pid);
    if status < 0 {
        sys_write_str("Could not wait for process\n");
    } else {
        let mut line = [0u8; 32];
        line[..12].copy_from_slice(b"exit status=");
        let Some(length) = format_decimal(status as u32, &mut line[12..31]) else {
            return;
        };
        line[12 + length] = b'\n';
        sys_write_bytes(&line[..13 + length]);
    }
}

fn set_search_path(
    argument: &[u8],
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) {
    if argument.len() >= search_path.len() {
        sys_write_str("PATH is too long\n");
        return;
    }
    search_path[..argument.len()].copy_from_slice(argument);
    search_path[argument.len()] = 0;
    *search_path_length = argument.len();
}

fn handle_command(
    command: &[u8],
    cwd: &mut [u8; path::PATH_CAPACITY],
    cwd_length: &mut usize,
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) -> bool {
    if command.is_empty() {
        return false;
    }
    if command_equals(command, b"exit") {
        return true;
    }
    if command_equals(command, b"help") {
        sys_write_str("Commands: help, exit, ls [path], cat <path>, edit [file], nano [file], cd [path], pwd, path [dirs], layout, [executable], spawn <executable>, wait <pid>\n");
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
        let mut output = [0u8; path::PATH_CAPACITY + 1];
        output[..*cwd_length].copy_from_slice(&cwd[..*cwd_length]);
        output[*cwd_length] = b'\n';
        sys_write_bytes(&output[..*cwd_length + 1]);
        return false;
    }
    if command_equals(command, b"path") || command_equals(command, b"PATH") {
        let mut output = [0u8; path::PATH_CAPACITY + 1];
        output[..*search_path_length].copy_from_slice(&search_path[..*search_path_length]);
        output[*search_path_length] = b'\n';
        sys_write_bytes(&output[..*search_path_length + 1]);
        return false;
    }
    if command_equals(command, b"path ")
        || command_equals(command, b"PATH ")
        || command_equals(command, b"path=")
        || command_equals(command, b"PATH=")
    {
        set_search_path(b"", search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"path ") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"PATH ") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"PATH=") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"path=") {
        set_search_path(argument, search_path, search_path_length);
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
    if let Some(argument) = command_argument(command, b"spawn ") {
        spawn_executable(
            argument,
            cwd,
            *cwd_length,
            search_path,
            *search_path_length,
        );
        return false;
    }
    if let Some(argument) = command_argument(command, b"wait ") {
        wait_executable(argument);
        return false;
    }
    run_executable(
        command,
        cwd,
        *cwd_length,
        search_path,
        *search_path_length,
    );
    false
}

#[no_mangle]
extern "C" fn msh_main() -> ! {
    if !initialize_terminal() {
        sys_exit();
    }
    let mut line = [0u8; path::MAX_PATH];
    let mut length = 0usize;
    let mut cwd = [0u8; path::PATH_CAPACITY];
    cwd[0] = b'/';
    let mut cwd_length = 1usize;
    let mut search_path = [0u8; path::PATH_CAPACITY];
    search_path[..DEFAULT_SEARCH_PATH.len()].copy_from_slice(DEFAULT_SEARCH_PATH);
    let mut search_path_length = DEFAULT_SEARCH_PATH.len();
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
                if handle_command(
                    &line[..length],
                    &mut cwd,
                    &mut cwd_length,
                    &mut search_path,
                    &mut search_path_length,
                ) {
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
