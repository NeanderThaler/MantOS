//! Console calls. A process started from a terminal uses that terminal as its
//! console; all others use the VGA text screen and the keyboard.

use mantos_core::syscall::WRITE_CAPACITY;

use super::fs_syscall;
use crate::drivers::{serial, vga};
use crate::terminal;

const INVALID: u64 = u64::MAX;

fn user_bytes(pointer: u64, length: u64) -> Option<&'static [u8]> {
    if length > WRITE_CAPACITY || !fs_syscall::valid_user_range(pointer, length as usize) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(pointer as *const u8, length as usize) })
}

fn write_terminal(id: u64, bytes: &[u8]) -> u64 {
    if terminal::write(id, bytes) {
        bytes.len() as u64
    } else {
        INVALID
    }
}

pub fn write_char(byte: u8) -> u64 {
    match crate::process::current_terminal() {
        0 => {
            vga::write_char(byte);
            serial::write(byte);
        }
        id => {
            write_terminal(id, &[byte]);
        }
    }
    u64::from(byte)
}

/// Writes text to the console and, for the VGA console, to the serial port.
pub fn write_bytes(pointer: u64, length: u64) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(bytes) = user_bytes(pointer, length) else {
        return INVALID;
    };
    let id = crate::process::current_terminal();
    if id != 0 {
        return write_terminal(id, bytes);
    }
    let Ok(text) = core::str::from_utf8(bytes) else {
        return INVALID;
    };
    vga::write_str(text);
    serial::write_str(text);
    length
}

pub fn write_unicode(scalar: u64) -> u64 {
    let Some(character) = u32::try_from(scalar).ok().and_then(char::from_u32) else {
        return INVALID;
    };
    match crate::process::current_terminal() {
        0 => {
            vga::write_unicode(character);
            serial::write_unicode(character);
        }
        id => {
            write_terminal(id, character.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    scalar
}

/// Like `write_bytes`, but maps Unicode for VGA and skips the serial port.
pub fn write_screen(pointer: u64, length: u64) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(bytes) = user_bytes(pointer, length) else {
        return INVALID;
    };
    let id = crate::process::current_terminal();
    if id != 0 {
        return write_terminal(id, bytes);
    }
    let Ok(text) = core::str::from_utf8(bytes) else {
        return INVALID;
    };
    text.chars().for_each(vga::write_unicode);
    length
}

pub fn read_char() -> u64 {
    match crate::process::current_terminal() {
        0 => crate::shell::read_keyboard(),
        id => terminal::read_key(id),
    }
    .map_or(0, u64::from)
}

pub fn clear() -> u64 {
    match crate::process::current_terminal() {
        0 => vga::clear(),
        id => {
            write_terminal(id, b"\x1b[2J\x1b[H");
        }
    }
    0
}

pub fn set_cursor(row: u64, column: u64) -> u64 {
    let id = crate::process::current_terminal();
    if id == 0 {
        return if vga::set_cursor_position(row as usize, column as usize) { 0 } else { INVALID };
    }
    let (columns, rows) = terminal::size(id);
    if row >= u64::from(rows) || column >= u64::from(columns) {
        return INVALID;
    }
    let (sequence, length) = cursor_sequence(row as u16, column as u16);
    write_terminal(id, &sequence[..length]);
    0
}

/// Returns the ANSI sequence that moves the cursor; it counts from one.
fn cursor_sequence(row: u16, column: u16) -> ([u8; 16], usize) {
    let mut bytes = [0u8; 16];
    let mut length = 0;
    let mut push = |byte| {
        bytes[length] = byte;
        length += 1;
    };
    push(0x1b);
    push(b'[');
    for (value, end) in [(row, b';'), (column, b'H')] {
        let value = u32::from(value) + 1;
        let mut divisor = 10_000;
        while divisor > 1 && value < divisor {
            divisor /= 10;
        }
        while divisor != 0 {
            push(b'0' + (value / divisor % 10) as u8);
            divisor /= 10;
        }
        push(end);
    }
    (bytes, length)
}

/// Returns the console size as `columns << 16 | rows`.
pub fn size() -> u64 {
    let (columns, rows) = terminal::size(crate::process::current_terminal());
    u64::from(columns) << 16 | u64::from(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_sequences_count_from_one() {
        let text = |row, column| {
            let (bytes, length) = cursor_sequence(row, column);
            std::string::String::from_utf8(bytes[..length].to_vec()).unwrap()
        };
        assert_eq!(text(0, 0), "\x1b[1;1H");
        assert_eq!(text(9, 99), "\x1b[10;100H");
        assert_eq!(text(u16::MAX, 1023), "\x1b[65536;1024H");
    }

    #[test]
    fn processes_without_a_terminal_have_the_vga_size() {
        assert_eq!(size(), 80 << 16 | 25);
    }
}
