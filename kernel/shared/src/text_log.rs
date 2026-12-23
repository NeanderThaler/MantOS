//! The last 16 KiB of human-readable kernel text.
//!
//! Timestamps are ordinary text written at the beginning of each line. The
//! ring has no allocation and its readers use stored byte positions.

use core::fmt::{self, Write};

pub const CAPACITY: usize = 16 * 1024;
pub const READ_CAPACITY: usize = 4096;
pub const TICK_HZ: u64 = 100;

/// A resumable position in the stored text.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogCursor {
    pub position: u64,
    pub lost: u32,
    pub reserved: u32,
}

impl LogCursor {
    pub const fn new() -> Self {
        Self { position: 0, lost: 0, reserved: 0 }
    }
}

struct Timestamp([u8; 32], usize);

impl fmt::Write for Timestamp {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.1.checked_add(text.len()).ok_or(fmt::Error)?;
        if end > self.0.len() {
            return Err(fmt::Error);
        }
        self.0[self.1..end].copy_from_slice(text.as_bytes());
        self.1 = end;
        Ok(())
    }
}

fn timestamp(ticks: u64) -> (Timestamp, usize) {
    let mut output = Timestamp([0; 32], 0);
    let seconds = ticks / TICK_HZ;
    let fraction = ticks % TICK_HZ;
    let _ = write!(&mut output, "[{:>5}.{:02}] ", seconds, fraction);
    let length = output.1;
    (output, length)
}

/// An allocation-free ring. The caller disables interrupts around access. A new
/// one is all zero, so it takes no space in the kernel image.
pub struct Ring {
    bytes: [u8; CAPACITY],
    start: u64,
    end: u64,
    in_line: bool,
}

impl Ring {
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            start: 0,
            end: 0,
            in_line: false,
        }
    }

    fn slot(position: u64) -> usize {
        (position % CAPACITY as u64) as usize
    }

    fn byte(&self, position: u64) -> u8 {
        self.bytes[Self::slot(position)]
    }

    fn discard_oldest(&mut self) {
        self.start = self.start.wrapping_add(1);
        while self.start != self.end && self.byte(self.start) & 0xc0 == 0x80 {
            self.start = self.start.wrapping_add(1);
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        assert!(bytes.len() <= CAPACITY);
        while self.end.wrapping_sub(self.start) + bytes.len() as u64 > CAPACITY as u64 {
            self.discard_oldest();
        }
        for &byte in bytes {
            self.bytes[Self::slot(self.end)] = byte;
            self.end = self.end.wrapping_add(1);
        }
    }

    /// Writes text, including the time at the start of every new line.
    pub fn write(&mut self, text: &str, ticks: u64) {
        for character in text.chars() {
            if !self.in_line {
                let (prefix, length) = timestamp(ticks);
                self.push_bytes(&prefix.0[..length]);
                self.in_line = true;
            }
            let mut encoded = [0; 4];
            self.push_bytes(character.encode_utf8(&mut encoded).as_bytes());
            self.in_line = character != '\n';
        }
    }

    /// Copies a plain byte range, stopping before a partial UTF-8 character.
    pub fn read(&self, cursor: &mut LogCursor, output: &mut [u8]) -> usize {
        let requested = cursor.position;
        let mut position = requested;
        let mut lost = false;
        if requested < self.start {
            position = self.start;
            lost = true;
        } else if requested > self.end {
            cursor.lost = 0;
            return 0;
        }
        while position != self.end && self.byte(position) & 0xc0 == 0x80 {
            position = position.wrapping_add(1);
            lost = true;
        }
        let count = output.len().min(self.end.wrapping_sub(position) as usize);
        for index in 0..count {
            output[index] = self.byte(position.wrapping_add(index as u64));
        }
        let length = match core::str::from_utf8(&output[..count]) {
            Ok(_) => count,
            Err(error) => error.valid_up_to(),
        };
        cursor.position = position.wrapping_add(length as u64);
        cursor.lost = u32::from(lost);
        cursor.reserved = 0;
        length
    }
}

static mut RING: Ring = Ring::new();

/// Appends to the kernel ring. Interrupts must be disabled by the caller.
pub fn write(text: &str, ticks: u64) {
    unsafe { (&mut *core::ptr::addr_of_mut!(RING)).write(text, ticks) };
}

/// Reads the kernel ring. Interrupts must be disabled by the caller.
pub fn read(cursor: &mut LogCursor, output: &mut [u8]) -> usize {
    unsafe { (&*core::ptr::addr_of!(RING)).read(cursor, output) }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn wrap_marks_loss_once() {
        let mut ring = Ring::new();
        ring.write("old\n", 0);
        ring.write(&"x".repeat(CAPACITY + 20), 100);
        let mut cursor = LogCursor::new();
        let mut output = [0; CAPACITY + 64];
        assert!(ring.read(&mut cursor, &mut output) > 0);
        assert_eq!(cursor.lost, 1);
        let next = cursor.position;
        ring.read(&mut cursor, &mut output);
        assert_eq!(cursor.lost, 0);
        assert!(cursor.position >= next);
    }

    #[test]
    fn utf8_is_not_split_at_wrap_or_output_edges() {
        let mut ring = Ring::new();
        for _ in 0..CAPACITY {
            ring.write("a", 0);
            ring.write("\u{2603}", 0);
        }
        let mut cursor = LogCursor::new();
        let mut collected = std::string::String::new();
        loop {
            let mut output = [0; 17];
            let length = ring.read(&mut cursor, &mut output);
            if length == 0 {
                break;
            }
            collected.push_str(core::str::from_utf8(&output[..length]).unwrap());
        }
        assert!(collected.contains('\u{2603}'));
    }

    #[test]
    fn a_slow_reader_is_told_about_loss() {
        let mut ring = Ring::new();
        ring.write("first\n", 100);
        let mut cursor = LogCursor::new();
        let mut output = [0; 128];
        assert!(ring.read(&mut cursor, &mut output) > 0);
        ring.write(&"y".repeat(CAPACITY + 1), 200);
        assert!(ring.read(&mut cursor, &mut output) > 0);
        assert_eq!(cursor.lost, 1);
    }

    #[test]
    fn line_times_are_written_not_computed_at_read() {
        let mut ring = Ring::new();
        ring.write("one\n", 100);
        ring.write("two\n", 250);
        let mut cursor = LogCursor::new();
        let mut output = [0; 128];
        let length = ring.read(&mut cursor, &mut output);
        assert_eq!(
            core::str::from_utf8(&output[..length]).unwrap(),
            "[    1.00] one\n[    2.50] two\n"
        );
    }
}
