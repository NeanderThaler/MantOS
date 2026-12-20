#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

mod path;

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
const LIST_CAPACITY: usize = 4096;
const FILE_CAPACITY: usize = 65536;

static mut LIST_BUFFER: [u8; LIST_CAPACITY] = [0; LIST_CAPACITY];
static mut FILE_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];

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

fn sys_write_char(byte: u8) {
    syscall1(1, byte as u64);
}

fn sys_write_bytes(bytes: &[u8]) {
    for byte in bytes {
        sys_write_char(*byte);
    }
}

fn sys_write_str(text: &str) {
    sys_write_bytes(text.as_bytes());
}

fn list_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(LIST_BUFFER) as *mut u8,
            LIST_CAPACITY,
        )
    }
}

fn file_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(FILE_BUFFER) as *mut u8,
            FILE_CAPACITY,
        )
    }
}

fn sys_failed(result: u64) -> bool {
    (result as i64) < 0
}

fn sys_read_char() -> u8 {
    syscall1(2, 0) as u8
}

fn sys_exit() -> ! {
    syscall1(0, 0);
    loop {
        core::hint::spin_loop();
    }
}

fn scancode_to_ascii(scancode: u8, shift: bool) -> Option<u8> {
    let character = match scancode {
        0x02 => b'1',
        0x03 => b'2',
        0x04 => b'3',
        0x05 => b'4',
        0x06 => b'5',
        0x07 => b'6',
        0x08 => b'7',
        0x09 => b'8',
        0x0a => b'9',
        0x0b => b'0',
        0x10 => b'q',
        0x11 => b'w',
        0x12 => b'e',
        0x13 => b'r',
        0x14 => b't',
        0x15 => b'y',
        0x16 => b'u',
        0x17 => b'i',
        0x18 => b'o',
        0x19 => b'p',
        0x1e => b'a',
        0x1f => b's',
        0x20 => b'd',
        0x21 => b'f',
        0x22 => b'g',
        0x23 => b'h',
        0x24 => b'j',
        0x25 => b'k',
        0x26 => b'l',
        0x2c => b'z',
        0x2d => b'x',
        0x2e => b'c',
        0x2f => b'v',
        0x30 => b'b',
        0x31 => b'n',
        0x32 => b'm',
        0x33 => b',',
        0x34 => b'.',
        0x35 => b'/',
        0x39 => b' ',
        _ => return None,
    };
    if shift && character.is_ascii_lowercase() {
        Some(character.to_ascii_uppercase())
    } else {
        Some(character)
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
        sys_write_str("Commands: help, exit, ls [path], cat <path>, cd [path], pwd\n");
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
                sys_write_str("msh> ");
            }
            0x0e => {
                if length > 0 {
                    length -= 1;
                    sys_write_char(0x08);
                }
            }
            _ => {
                if let Some(character) = scancode_to_ascii(scancode, shift) {
                    if length < line.len() {
                        line[length] = character;
                        length += 1;
                        sys_write_char(character);
                    }
                }
            }
        }
    }
}
