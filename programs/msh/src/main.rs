#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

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

fn sys_write_char(byte: u8) {
    syscall1(1, byte as u64);
}

fn sys_write_str(text: &str) {
    for byte in text.bytes() {
        sys_write_char(byte);
    }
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

fn scancode_to_ascii(scancode: u8) -> Option<u8> {
    match scancode {
        0x02 => Some(b'1'),
        0x03 => Some(b'2'),
        0x04 => Some(b'3'),
        0x05 => Some(b'4'),
        0x06 => Some(b'5'),
        0x07 => Some(b'6'),
        0x08 => Some(b'7'),
        0x09 => Some(b'8'),
        0x0a => Some(b'9'),
        0x0b => Some(b'0'),
        0x10 => Some(b'q'),
        0x11 => Some(b'w'),
        0x12 => Some(b'e'),
        0x13 => Some(b'r'),
        0x14 => Some(b't'),
        0x15 => Some(b'y'),
        0x16 => Some(b'u'),
        0x17 => Some(b'i'),
        0x18 => Some(b'o'),
        0x19 => Some(b'p'),
        0x1e => Some(b'a'),
        0x1f => Some(b's'),
        0x20 => Some(b'd'),
        0x21 => Some(b'f'),
        0x22 => Some(b'g'),
        0x23 => Some(b'h'),
        0x24 => Some(b'j'),
        0x25 => Some(b'k'),
        0x26 => Some(b'l'),
        0x2c => Some(b'z'),
        0x2d => Some(b'x'),
        0x2e => Some(b'c'),
        0x2f => Some(b'v'),
        0x30 => Some(b'b'),
        0x31 => Some(b'n'),
        0x32 => Some(b'm'),
        0x33 => Some(b','),
        0x34 => Some(b'.'),
        0x35 => Some(b'/'),
        0x39 => Some(b' '),
        _ => None,
    }
}

fn command_equals(command: &[u8], expected: &[u8]) -> bool {
    command.len() == expected.len()
        && command
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

#[no_mangle]
extern "C" fn msh_main() -> ! {
    let mut line = [0u8; 64];
    let mut length = 0usize;
    sys_write_str("msh> ");

    loop {
        let scancode = sys_read_char();
        if scancode == 0 {
            core::hint::spin_loop();
            continue;
        }

        match scancode {
            0x1c => {
                sys_write_char(b'\n');
                if command_equals(&line[..length], b"exit") {
                    sys_exit();
                }
                if command_equals(&line[..length], b"help") {
                    sys_write_str("Commands: help, exit\n");
                }
                length = 0;
                sys_write_str("msh> ");
            }
            0x0e => {
                if length > 0 {
                    length -= 1;
                }
            }
            _ => {
                if let Some(character) = scancode_to_ascii(scancode) {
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
