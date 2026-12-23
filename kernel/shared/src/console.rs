//! The text console of programs. A program started from a terminal uses that
//! terminal; all others use the screen and keyboard of the target.

use crate::runtime::{current_terminal, Target};
use crate::syscall::WRITE_CAPACITY;
use crate::terminal_calls as terminal;

const INVALID: u64 = u64::MAX;
pub const STREAM_ERROR: u64 = u64::MAX - 1;

/// The screen and keyboard of a target.
pub trait Console {
    fn write_byte(byte: u8);
    fn write_text(text: &str);
    fn write_character(character: char);
    /// Like `write_text`, but without a copy for the log.
    fn write_screen(text: &str);
    fn read_key() -> Option<u8>;
    fn clear();
    fn set_cursor(row: usize, column: usize) -> bool;
}

fn write_terminal<T: Target>(id: u64, bytes: &[u8]) -> u64 {
    if terminal::write::<T>(id, bytes) {
        bytes.len() as u64
    } else {
        INVALID
    }
}

pub fn write_char<T: Target>(byte: u8) -> u64 {
    let handle = crate::io::current_streams::<T>().map_or(0, |streams| streams.output);
    if handle != 0 {
        if crate::io::write_handle::<T>(handle, &[byte]).is_err() {
            return STREAM_ERROR;
        }
    } else {
        match current_terminal::<T>() {
            0 => T::Console::write_byte(byte),
            id => {
                write_terminal::<T>(id, &[byte]);
            }
        }
    }
    byte.into()
}

pub fn write_bytes<T: Target>(address: u64, length: u64) -> u64 {
    write_stream::<T>(address, length, T::Console::write_text, false)
}

pub fn write_screen<T: Target>(address: u64, length: u64) -> u64 {
    write_stream::<T>(address, length, T::Console::write_screen, false)
}

pub fn write_error_bytes<T: Target>(address: u64, length: u64) -> u64 {
    write_stream::<T>(address, length, T::Console::write_text, true)
}

fn write_stream<T: Target>(address: u64, length: u64, output: fn(&str), error: bool) -> u64 {
    if length == 0 {
        return 0;
    }
    let handle = crate::io::current_streams::<T>().map_or(0, |streams| {
        if error { streams.error } else { streams.output }
    });
    let capacity = if handle == 0 { WRITE_CAPACITY } else { crate::io::FILE_CHUNK as u64 };
    let bytes = (length <= capacity)
        .then(|| T::user_memory(address, length as usize, false))
        .flatten();
    let Some(bytes) = bytes else {
        return INVALID;
    };
    let bytes = unsafe { &*bytes };
    if handle != 0 {
        return match crate::io::write_handle::<T>(handle, bytes) {
            Ok(count) => count as u64,
            Err(_) => STREAM_ERROR,
        };
    }
    let id = current_terminal::<T>();
    if id != 0 {
        return write_terminal::<T>(id, bytes);
    }
    let Ok(text) = core::str::from_utf8(bytes) else {
        return INVALID;
    };
    output(text);
    length
}

pub fn write_unicode<T: Target>(scalar: u64) -> u64 {
    let Some(character) = u32::try_from(scalar).ok().and_then(char::from_u32) else {
        return INVALID;
    };
    let handle = crate::io::current_streams::<T>().map_or(0, |streams| streams.output);
    if handle != 0 {
        if crate::io::write_handle::<T>(
            handle,
            character.encode_utf8(&mut [0; 4]).as_bytes(),
        )
        .is_err()
        {
            return STREAM_ERROR;
        }
    } else {
        match current_terminal::<T>() {
            0 => T::Console::write_character(character),
            id => {
                write_terminal::<T>(id, character.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }
    scalar
}

pub fn read_char<T: Target>() -> u64 {
    let handle = crate::io::current_streams::<T>().map_or(0, |streams| streams.input);
    if handle != 0 {
        let mut byte = [0];
        return if crate::io::read_handle::<T>(handle, &mut byte, false) > 0 {
            u64::from(byte[0])
        } else {
            0
        };
    }
    match current_terminal::<T>() {
        0 => T::Console::read_key(),
        id => terminal::read_key::<T>(id),
    }
    .map_or(0, u64::from)
}

pub fn clear<T: Target>() -> u64 {
    match current_terminal::<T>() {
        0 => T::Console::clear(),
        id => {
            write_terminal::<T>(id, b"\x1b[2J\x1b[H");
        }
    }
    0
}

pub fn set_cursor<T: Target>(row: u64, column: u64) -> u64 {
    let id = current_terminal::<T>();
    if id == 0 {
        return if T::Console::set_cursor(row as usize, column as usize) { 0 } else { INVALID };
    }
    let (columns, rows) = terminal::size::<T>(id);
    if row >= u64::from(rows) || column >= u64::from(columns) {
        return INVALID;
    }
    let (sequence, length) = cursor_sequence(row as u16, column as u16);
    write_terminal::<T>(id, &sequence[..length]);
    0
}

/// Returns the ANSI sequence that moves the cursor; it counts from one.
fn cursor_sequence(row: u16, column: u16) -> ([u8; 16], usize) {
    let mut bytes = [0; 16];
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
pub fn size<T: Target>() -> u64 {
    let (columns, rows) = terminal::size::<T>(current_terminal::<T>());
    u64::from(columns) << 16 | u64::from(rows)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::runtime::tests::{printed, set_running, Machine};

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
    fn programs_without_a_terminal_use_the_screen() {
        set_running(None, b"text\xff");
        assert_eq!(size::<Machine>(), 80 << 16 | 25);
        assert_eq!(write_bytes::<Machine>(0, 4), 4);
        assert_eq!(write_unicode::<Machine>(0xe4), 0xe4);
        assert_eq!(printed(), "text\u{e4}");
        assert_eq!(write_bytes::<Machine>(0, 5), INVALID, "not UTF-8");
        assert_eq!(write_bytes::<Machine>(2, 4), INVALID, "not its memory");
        assert_eq!(write_bytes::<Machine>(0, WRITE_CAPACITY + 1), INVALID);
        assert_eq!(write_unicode::<Machine>(0xd800), INVALID);
        assert_eq!(read_char::<Machine>(), 0);
    }
}
