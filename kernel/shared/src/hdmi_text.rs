//! Hardware-independent text and byte ring for the HDMI kernel console.

use crate::font;

pub const COLUMNS: usize = 120;
pub const ROWS: usize = 37;
pub const CELLS: usize = COLUMNS * ROWS;
pub const RING: usize = 8192;
const LOST: &[u8] = b"\n[oldest text lost]\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    None,
    Cell(usize),
    Row(usize),
    Scroll,
    Redraw,
}

pub struct Text {
    ring: [u8; RING],
    head: usize,
    tail: usize,
    len: usize,
    lost: usize,
    cells: [u8; CELLS],
    row: usize,
    column: usize,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
}

impl Text {
    pub const fn new() -> Self {
        Self {
            ring: [0; RING],
            head: 0,
            tail: 0,
            len: 0,
            lost: LOST.len(),
            cells: [b' '; CELLS],
            row: 1,
            column: 0,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
        }
    }

    /// Drops the oldest byte when the ring is full and announces that loss once.
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.len == RING {
                self.tail = (self.tail + 1) % RING;
                self.len -= 1;
                if self.lost == LOST.len() {
                    self.lost = 0;
                }
            }
            self.ring[self.head] = byte;
            self.head = (self.head + 1) % RING;
            self.len += 1;
        }
    }

    pub fn take(&mut self) -> Option<u8> {
        if self.lost < LOST.len() {
            let byte = LOST[self.lost];
            self.lost += 1;
            return Some(byte);
        }
        if self.len == 0 {
            return None;
        }
        let byte = self.ring[self.tail];
        self.tail = (self.tail + 1) % RING;
        self.len -= 1;
        Some(byte)
    }

    pub fn cell(&self, index: usize) -> u8 {
        self.cells[index]
    }

    pub fn set_header(&mut self, bytes: &[u8]) -> bool {
        let mut changed = false;
        for (index, cell) in self.cells[..COLUMNS].iter_mut().enumerate() {
            let byte = bytes.get(index).copied().unwrap_or(b' ');
            changed |= *cell != byte;
            *cell = byte;
        }
        changed
    }

    fn scroll(&mut self) -> Change {
        self.cells.copy_within(COLUMNS * 2.., COLUMNS);
        self.cells[(ROWS - 1) * COLUMNS..].fill(b' ');
        self.row = ROWS - 1;
        self.column = 0;
        Change::Scroll
    }

    fn newline(&mut self) -> Change {
        self.column = 0;
        self.row += 1;
        if self.row == ROWS {
            self.scroll()
        } else {
            Change::None
        }
    }

    fn put(&mut self, byte: u8) -> Change {
        let mut scrolled = false;
        if self.column == COLUMNS {
            scrolled = self.newline() == Change::Scroll;
        }
        let index = self.row * COLUMNS + self.column;
        self.cells[index] = byte;
        self.column += 1;
        if scrolled {
            Change::Scroll
        } else {
            Change::Cell(index)
        }
    }

    fn character(&mut self) -> Change {
        let bytes = self.utf8;
        let length = self.utf8_len;
        self.utf8_len = 0;
        self.utf8_need = 0;
        let Ok(text) = core::str::from_utf8(&bytes[..length]) else {
            return self.put(b'?');
        };
        let character = text.chars().next().unwrap_or('?') as u32;
        let byte = if character <= 0xff && font::glyph(character).is_some() {
            character as u8
        } else {
            b'?'
        };
        self.put(byte)
    }

    /// Adds one byte. UTF-8 state survives calls, including separate writes.
    pub fn feed(&mut self, byte: u8) -> Change {
        if self.utf8_len != 0 {
            if byte & 0xc0 == 0x80 {
                self.utf8[self.utf8_len] = byte;
                self.utf8_len += 1;
                return if self.utf8_len == self.utf8_need {
                    self.character()
                } else {
                    Change::None
                };
            }
            self.utf8_len = 0;
            self.utf8_need = 0;
            let _ = self.put(b'?');
            let _ = self.feed(byte);
            return Change::Redraw;
        }
        match byte {
            b'\n' => self.newline(),
            b'\r' => {
                self.column = 0;
                Change::None
            }
            b'\x08' => {
                if self.column == 0 {
                    Change::None
                } else {
                    self.column -= 1;
                    let index = self.row * COLUMNS + self.column;
                    self.cells[index] = b' ';
                    Change::Cell(index)
                }
            }
            b'\t' => {
                let start_row = self.row;
                let count = 8 - self.column % 8;
                let mut redraw = false;
                for _ in 0..count {
                    redraw |= self.put(b' ') == Change::Scroll;
                }
                if redraw || self.row != start_row {
                    Change::Redraw
                } else {
                    Change::Row(self.row)
                }
            }
            0x20..=0x7e => self.put(byte),
            0xc2..=0xdf => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 2;
                Change::None
            }
            0xe0..=0xef => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 3;
                Change::None
            }
            0xf0..=0xf4 => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 4;
                Change::None
            }
            _ => self.put(b'?'),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn drain(text: &mut Text) -> Vec<u8> {
        let mut bytes = Vec::new();
        while let Some(byte) = text.take() {
            bytes.push(byte);
        }
        bytes
    }

    #[test]
    fn wraps_and_scrolls_without_touching_header() {
        let mut text = Text::new();
        text.set_header(b"header");
        for _ in 0..COLUMNS {
            assert!(matches!(text.feed(b'x'), Change::Cell(_)));
        }
        assert!(matches!(text.feed(b'y'), Change::Cell(_)));
        for _ in 0..35 {
            text.feed(b'\n');
        }
        assert_eq!(text.cell(0), b'h');
        assert_eq!(text.cell(COLUMNS), b'y');
        text.feed(b'\n');
        assert_eq!(text.cell(COLUMNS), b' ');
    }

    #[test]
    fn utf8_can_be_split_between_writes() {
        let encoded = "AäB".as_bytes();
        let split = encoded.iter().position(|byte| *byte == 0xc3).unwrap();
        let mut text = Text::new();
        text.write(&encoded[..=split]);
        while let Some(byte) = text.take() {
            text.feed(byte);
        }
        text.write(&encoded[split + 1..]);
        while let Some(byte) = text.take() {
            text.feed(byte);
        }
        assert_eq!(text.cell(COLUMNS), b'A');
        assert_eq!(text.cell(COLUMNS + 1), 0xe4);
        assert_eq!(text.cell(COLUMNS + 2), b'B');
    }

    #[test]
    fn unsupported_characters_become_question_marks() {
        let mut text = Text::new();
        text.write("€".as_bytes());
        while let Some(byte) = text.take() {
            text.feed(byte);
        }
        assert_eq!(text.cell(COLUMNS), b'?');
    }

    #[test]
    fn control_characters_are_handled() {
        let mut text = Text::new();
        text.write(b"ab\x08c\tD\rE\nF");
        while let Some(byte) = text.take() {
            text.feed(byte);
        }
        assert_eq!(text.cell(COLUMNS), b'E');
        assert_eq!(text.cell(COLUMNS * 2), b'F');
    }

    #[test]
    fn full_ring_drops_oldest_and_says_so() {
        let mut text = Text::new();
        text.write(&[b'x'; RING + 1]);
        let bytes = drain(&mut text);
        assert!(bytes.windows(LOST.len()).any(|window| window == LOST));
        assert_eq!(
            bytes.iter().filter(|byte| **byte == b'x').count(),
            RING + LOST.iter().filter(|byte| **byte == b'x').count()
        );
    }
}
