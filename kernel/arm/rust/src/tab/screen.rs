//! A text console on the 2560x1600 AMOLED which the bootloader leaves on.
//!
//! The picture has 4 bytes per pixel (x8r8g8b8). The panel keeps its own copy,
//! which is only refreshed once [`keep_refreshing`] has been called.
//!
//! The console remembers its text and never reads the picture: scrolling draws
//! only the characters which differ, and moves several lines at once, so that a
//! stream of lines does not redraw 16 MB for each of them.

use core::fmt;
use core::ptr::write_volatile;

use mantos_core::font;

use super::{cpu, Registers};

pub const FRAMEBUFFER_PHYSICAL: usize = 0x6700_0000;
pub const WIDTH: usize = 2560;
pub const HEIGHT: usize = 1600;
/// Bytes from one row of pixels to the next.
pub const STRIDE: usize = 10240;
pub const FRAMEBUFFER_SIZE: usize = STRIDE * HEIGHT;
/// The trigger control register of the display controller.
pub const TRIGCON: usize = 0x1442_01a4;
/// Lets the panel's signal trigger the transfer of a new picture.
const TRIGCON_UNMASK: u32 = 1 << 4;

const MAX_COLUMNS: usize = WIDTH / (font::WIDTH as usize * 2);
const MAX_ROWS: usize = HEIGHT / (font::HEIGHT as usize * 2);
const FOREGROUND: u32 = 0x00ff_ffff;
const BACKGROUND: u32 = 0;

/// Makes the panel follow the picture in memory. `registers` starts at [`TRIGCON`].
pub fn keep_refreshing<R: Registers>(registers: &mut R) {
    let value = registers.read(0);
    registers.write(0, value | TRIGCON_UNMASK);
    registers.sync();
}

pub struct Console {
    pixels: *mut u32,
    width: usize,
    height: usize,
    /// Pixels from one row to the next.
    stride: usize,
    scale: usize,
    columns: usize,
    rows: usize,
    column: usize,
    row: usize,
    /// Keeps the text without drawing it.
    hidden: bool,
    /// Latin-1 text as it is on the screen, `columns` to a row.
    text: [u8; MAX_COLUMNS * MAX_ROWS],
}

// SAFETY: `new` requires that nothing else writes the picture.
unsafe impl Send for Console {}

impl Console {
    /// Draws nothing until it is attached to a picture. The value holds 8 KB of
    /// text, so keep it in a static rather than on a kernel stack.
    pub const EMPTY: Self = Self {
        pixels: core::ptr::null_mut(),
        width: 0,
        height: 0,
        stride: 0,
        scale: 2,
        columns: 0,
        rows: 0,
        column: 0,
        row: 0,
        hidden: false,
        text: [0; MAX_COLUMNS * MAX_ROWS],
    };

    /// Attaches the tablet's screen and clears it: 160x50 characters at scale 2
    /// or 106x33 at scale 3.
    ///
    /// # Safety
    /// [`FRAMEBUFFER_SIZE`] bytes at `base`, where [`FRAMEBUFFER_PHYSICAL`] is
    /// mapped, must be writable and used only by this console.
    pub unsafe fn attach_tab(&mut self, base: *mut u8, scale: usize) {
        self.attach(base, WIDTH, HEIGHT, STRIDE, scale);
    }

    /// Attaches any picture and clears it. `scale` is limited to 2 or 3.
    ///
    /// # Safety
    /// `stride * height` bytes at `base` must be writable, aligned to 4 bytes
    /// and used only by this console. `width * 4` must not exceed `stride`.
    pub unsafe fn attach(
        &mut self,
        base: *mut u8,
        width: usize,
        height: usize,
        stride: usize,
        scale: usize,
    ) {
        let scale = scale.clamp(2, 3);
        self.pixels = base.cast();
        self.width = width;
        self.height = height;
        self.stride = stride / 4;
        self.scale = scale;
        self.columns = (width / (font::WIDTH as usize * scale)).min(MAX_COLUMNS);
        self.rows = (height / (font::HEIGHT as usize * scale)).min(MAX_ROWS);
        self.clear();
    }

    /// Columns and rows of characters.
    pub fn size(&self) -> (usize, usize) {
        (self.columns, self.rows)
    }

    /// Leaves the picture to something else, or draws all the text again.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        for row in 0..self.rows {
            for column in 0..self.columns {
                self.draw(column, row, self.text[row * self.columns + column]);
            }
        }
        cpu::dsb();
    }

    /// Fills the whole picture, which takes a while.
    pub fn clear(&mut self) {
        for y in 0..self.height {
            let start = self.pixels.wrapping_add(y * self.stride);
            for x in 0..self.width {
                // SAFETY: Inside the picture given to `new`.
                unsafe { write_volatile(start.add(x), BACKGROUND) };
            }
            cpu::clean_data_cache(start as usize, self.width * 4);
        }
        cpu::dsb();
        self.text.fill(b' ');
        self.column = 0;
        self.row = 0;
    }

    fn put(&mut self, character: char) {
        match character {
            '\n' => self.new_line(),
            '\r' => self.column = 0,
            '\t' => {
                for _ in 0..(8 - self.column % 8).min(self.columns - self.column) {
                    self.put(' ');
                }
            }
            _ => {
                if self.columns == 0 || self.rows == 0 {
                    return;
                }
                // Wrapping waits for a character, so a full line and its
                // newline do not leave an empty line.
                if self.column == self.columns {
                    self.new_line();
                }
                let code = u32::from(character);
                let code = if font::glyph(code).is_some() {
                    code as u8
                } else {
                    b'?'
                };
                self.set(self.column, self.row, code);
                self.column += 1;
            }
        }
    }

    fn new_line(&mut self) {
        self.column = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.scroll();
        }
    }

    /// Moves the text up and leaves the cursor on the first freed row.
    fn scroll(&mut self) {
        let lines = (self.rows / 6).max(1);
        for row in 0..self.rows {
            for column in 0..self.columns {
                let below = row + lines;
                let code = if below < self.rows {
                    self.text[below * self.columns + column]
                } else {
                    b' '
                };
                self.set(column, row, code);
            }
        }
        self.row = self.rows.saturating_sub(lines);
    }

    fn set(&mut self, column: usize, row: usize, code: u8) {
        let cell = row * self.columns + column;
        if self.text[cell] != code {
            self.text[cell] = code;
            self.draw(column, row, code);
        }
    }

    fn draw(&mut self, column: usize, row: usize, code: u8) {
        let Some(glyph) = font::glyph(code.into()).filter(|_| !self.hidden) else {
            return;
        };
        let width = font::WIDTH as usize * self.scale;
        let left = column * width;
        let top = row * glyph.len() * self.scale;
        for y in 0..glyph.len() * self.scale {
            let bits = glyph[y / self.scale];
            let start = self.pixels.wrapping_add((top + y) * self.stride + left);
            for x in 0..width {
                let lit = bits & (0x80 >> (x / self.scale)) != 0;
                let color = if lit { FOREGROUND } else { BACKGROUND };
                // SAFETY: `columns` and `rows` keep the cell inside the picture.
                unsafe { write_volatile(start.add(x), color) };
            }
            cpu::clean_data_cache(start as usize, width * 4);
        }
    }
}

impl fmt::Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            self.put(character);
        }
        cpu::dsb();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::fmt::Write;
    use std::vec::Vec;

    use super::super::mock::Bank;
    use super::*;

    // Four columns and three rows at scale 2, with rows padded by 4 pixels.
    const W: usize = 64;
    const H: usize = 96;
    const S: usize = 68;
    const PADDING: u32 = 0x1111;

    fn console(pixels: &mut [u32]) -> Console {
        let mut console = Console::EMPTY;
        unsafe { console.attach(pixels.as_mut_ptr().cast(), W, H, S * 4, 2) };
        console
    }

    fn picture() -> Vec<u32> {
        std::vec![PADDING; S * H]
    }

    /// The pixels which the text should give, one string for each row.
    fn expected(lines: [&str; 3]) -> Vec<u32> {
        let mut pixels = picture();
        for y in 0..H {
            for x in 0..W {
                let code = lines[y / 32]
                    .as_bytes()
                    .get(x / 16)
                    .copied()
                    .unwrap_or(b' ');
                let bits = font::glyph(code.into()).unwrap()[y % 32 / 2];
                let lit = bits & (0x80 >> (x % 16 / 2)) != 0;
                pixels[y * S + x] = if lit { FOREGROUND } else { BACKGROUND };
            }
        }
        pixels
    }

    #[test]
    fn draws_scaled_text_wraps_and_scrolls() {
        let mut pixels = picture();
        let mut console = console(&mut pixels);
        assert_eq!(console.size(), (4, 3));
        write!(console, "abcd\nefghij").unwrap();
        assert!(pixels == expected(["abcd", "efgh", "ij"]));
        // The unknown character shows as `?`, and a tab ends at the line's end.
        write!(console, "\nk\u{100}\tl").unwrap();
        assert!(pixels == expected(["ij", "k?", "l"]));
    }

    #[test]
    fn scrolls_one_line_and_keeps_the_last_line_visible() {
        let mut pixels = picture();
        let mut console = console(&mut pixels);
        write!(console, "1\n2\n3\n4").unwrap();
        assert!(pixels == expected(["2", "3", "4"]));
    }

    #[test]
    fn scrolling_leaves_unchanged_characters_alone() {
        let mut pixels = picture();
        let mut console = console(&mut pixels);
        write!(console, "x\nx\nx").unwrap();
        // Marks in a cell which stays blank and in one which stays `x`.
        unsafe {
            console.pixels.add(16).write(7);
            console.pixels.add(32 * S).write(7);
        }
        write!(console, "\n").unwrap();
        assert_eq!((pixels[16], pixels[32 * S]), (7, 7));
        let blank = expected(["x", "x", ""]);
        assert!((64..96).all(|y| pixels[y * S..y * S + W] == blank[y * S..y * S + W]));
    }

    #[test]
    fn hidden_text_appears_when_shown_again() {
        let mut pixels = picture();
        let mut console = console(&mut pixels);
        write!(console, "ab").unwrap();
        console.set_hidden(true);
        pixels.fill(PADDING);
        write!(console, "\ncd").unwrap();
        assert!(pixels.iter().all(|&pixel| pixel == PADDING));
        console.set_hidden(false);
        assert!(pixels == expected(["ab", "cd", ""]));
    }

    #[test]
    fn unmasks_the_display_trigger_and_keeps_the_other_bits() {
        let mut registers = Bank::with(&[(0, 0x8000_0009)]);
        keep_refreshing(&mut registers);
        assert_eq!(registers.writes, [(0, 0x8000_0019)]);
    }
}
