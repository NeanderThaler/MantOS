//! Hardware-independent text cells for the HDMI kernel console.

use core::fmt;

use crate::font;

pub const COLUMNS: usize = 120;
pub const MAX_ROWS: usize = 37;
pub const CELLS: usize = COLUMNS * MAX_ROWS;

pub fn rows_for_height(height: usize) -> usize {
    (height / 16).min(MAX_ROWS)
}

pub struct Message(pub [u8; 128], pub usize);

impl Message {
    pub const fn new() -> Self {
        Self([0; 128], 0)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..self.1]
    }
}

impl fmt::Write for Message {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let count = text.len().min(self.0.len() - self.1);
        self.0[self.1..self.1 + count].copy_from_slice(&text.as_bytes()[..count]);
        self.1 += count;
        Ok(())
    }
}

pub struct Text {
    cells: [u8; CELLS],
    rows: usize,
    row: usize,
    column: usize,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
}

impl Text {
    pub const fn new(rows: usize) -> Self {
        let rows = if rows > MAX_ROWS { MAX_ROWS } else { rows };
        Self {
            cells: [b' '; CELLS],
            rows,
            row: if rows > 1 { 1 } else { 0 },
            column: 0,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
        }
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cell(&self, index: usize) -> u8 {
        self.cells[index]
    }

    pub fn set_header(&mut self, bytes: &[u8]) {
        for (index, cell) in self.cells[..COLUMNS].iter_mut().enumerate() {
            *cell = bytes.get(index).copied().unwrap_or(b' ');
        }
    }

    fn scroll(&mut self) {
        if self.rows < 2 {
            self.row = 0;
            self.column = 0;
            return;
        }
        let end = COLUMNS * self.rows;
        self.cells.copy_within(COLUMNS * 2..end, COLUMNS);
        let last = COLUMNS * (self.rows - 1);
        self.cells[last..last + COLUMNS].fill(b' ');
        self.row = self.rows - 1;
        self.column = 0;
    }

    fn newline(&mut self) {
        self.column = 0;
        if self.rows < 2 {
            return;
        }
        self.row += 1;
        if self.row == self.rows {
            self.scroll();
        }
    }

    fn put(&mut self, byte: u8) {
        if self.rows < 2 {
            return;
        }
        if self.row == 0 {
            self.row = 1;
        }
        if self.column == COLUMNS {
            self.newline();
        }
        let index = self.row * COLUMNS + self.column;
        self.cells[index] = byte;
        self.column += 1;
    }

    fn character(&mut self) {
        let bytes = self.utf8;
        let length = self.utf8_len;
        self.utf8_len = 0;
        self.utf8_need = 0;
        let Ok(text) = core::str::from_utf8(&bytes[..length]) else {
            self.put(b'?');
            return;
        };
        let character = text.chars().next().unwrap_or('?') as u32;
        let byte = if character <= 0xff && font::glyph(character).is_some() {
            character as u8
        } else {
            b'?'
        };
        self.put(byte);
    }

    /// Adds one byte. UTF-8 state survives separate input reads.
    pub fn feed(&mut self, byte: u8) {
        if self.utf8_len != 0 {
            if byte & 0xc0 == 0x80 {
                self.utf8[self.utf8_len] = byte;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_need {
                    self.character();
                }
                return;
            }
            self.utf8_len = 0;
            self.utf8_need = 0;
            self.put(b'?');
            self.feed(byte);
            return;
        }
        match byte {
            b'\n' => self.newline(),
            b'\r' => self.column = 0,
            b'\x08' => {
                if self.column != 0 {
                    self.column -= 1;
                    let index = self.row * COLUMNS + self.column;
                    self.cells[index] = b' ';
                }
            }
            b'\t' => {
                let count = 8 - self.column % 8;
                for _ in 0..count {
                    self.put(b' ');
                }
            }
            0x20..=0x7e => self.put(byte),
            0xc2..=0xdf => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 2;
            }
            0xe0..=0xef => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 3;
            }
            0xf0..=0xf4 => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 4;
            }
            _ => self.put(b'?'),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_and_scrolls_without_touching_header() {
        let mut text = Text::new(4);
        text.set_header(b"header");
        for _ in 0..COLUMNS {
            text.feed(b'x');
        }
        text.feed(b'y');
        text.feed(b'\n');
        text.feed(b'\n');
        assert_eq!(text.cell(0), b'h');
        assert_eq!(text.cell(COLUMNS), b'y');
        text.feed(b'\n');
        assert_eq!(text.cell(COLUMNS), b' ');
    }

    #[test]
    fn utf8_can_be_split_between_reads() {
        let encoded = "AäB".as_bytes();
        let split = encoded.iter().position(|byte| *byte == 0xc3).unwrap();
        let mut text = Text::new(3);
        for &byte in &encoded[..=split] {
            text.feed(byte);
        }
        for &byte in &encoded[split + 1..] {
            text.feed(byte);
        }
        assert_eq!(text.cell(COLUMNS), b'A');
        assert_eq!(text.cell(COLUMNS + 1), 0xe4);
        assert_eq!(text.cell(COLUMNS + 2), b'B');
    }

    #[test]
    fn short_picture_uses_its_real_rows() {
        assert_eq!(rows_for_height(32), 2);
        assert_eq!(rows_for_height(400), 25);
        assert_eq!(rows_for_height(600), 37);
        let mut text = Text::new(rows_for_height(32));
        text.set_header(b"head");
        text.feed(b'x');
        assert_eq!(text.cell(COLUMNS), b'x');
        text.feed(b'\n');
        assert_eq!(text.cell(COLUMNS), b' ');
        assert_eq!(text.cell(0), b'h');
    }

    #[test]
    fn control_characters_and_missing_glyphs_are_handled() {
        let mut text = Text::new(3);
        for &byte in b"ab\x08c\tD\rE\nF".iter() {
            text.feed(byte);
        }
        assert_eq!(text.cell(COLUMNS), b'E');
        assert_eq!(text.cell(COLUMNS * 2), b'F');
        for &byte in "€".as_bytes() {
            text.feed(byte);
        }
        assert_eq!(text.cell(COLUMNS * 2 + 1), b'?');
    }
}
