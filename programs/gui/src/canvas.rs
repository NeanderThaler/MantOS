use mantos_sdk::DrawCommand;

use crate::geometry::Rect;

pub type Color = [u8; 3];
pub const MAX_COMMANDS: usize = 128;
/// Capacity for a full-screen notepad canvas. Applications allocate this
/// dynamically rather than embedding it in their executable image.
pub const LARGE_COMMANDS: usize = 32_768;
pub const CHARACTER_WIDTH: i32 = 8;
pub const LINE_HEIGHT: i32 = 16;

pub const fn rgb(color: Color) -> u32 {
    ((color[0] as u32) << 16) | ((color[1] as u32) << 8) | color[2] as u32
}

pub const fn text_width(text: &[u8]) -> i32 {
    text.len() as i32 * CHARACTER_WIDTH
}

/// Maps a Unicode scalar to the kernel's Latin-1 glyph repertoire.
pub fn glyph_code(character: char) -> u8 {
    let code = character as u32;
    if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) {
        code as u8
    } else {
        b'?'
    }
}

/// A fixed-capacity drawing surface for a GUI application.
///
/// Colors are RGB888 here. The desktop compositor converts them to the
/// framebuffer's native format when it paints the application's frame.
/// Drawing methods return `false` when the command capacity is exhausted.
pub struct Canvas<const N: usize = MAX_COMMANDS> {
    commands: [DrawCommand; N],
    len: usize,
    overflow: bool,
}

impl Canvas<MAX_COMMANDS> {
    pub const fn new() -> Self {
        Self::with_capacity()
    }
}

impl<const N: usize> Canvas<N> {
    /// Initializes a canvas in caller-owned storage without creating a large
    /// temporary value on the stack.
    ///
    /// # Safety
    /// `pointer` must be valid for writes of `Self` and properly aligned.
    pub unsafe fn init_in_place(pointer: *mut Self) {
        core::ptr::write_bytes(pointer, 0, 1);
        (*pointer).len = 0;
        (*pointer).overflow = false;
    }

    pub const fn with_capacity() -> Self {
        Self {
            commands: [DrawCommand::rect(0, 0, 0, 0, 0); N],
            len: 0,
            overflow: false,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.overflow = false;
    }

    pub fn rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: Color) -> bool {
        self.push(DrawCommand::rect(x, y, width, height, rgb(color)))
    }

    pub fn pixel(&mut self, x: i32, y: i32, color: Color) -> bool {
        self.push(DrawCommand::pixel(x, y, rgb(color)))
    }

    pub fn glyph(&mut self, x: i32, y: i32, character: u8, color: Color) -> bool {
        self.push(DrawCommand::glyph(x, y, character, rgb(color)))
    }

    pub fn clip(&mut self, area: Rect) -> bool {
        self.push(DrawCommand::clip(area.x, area.y, area.width, area.height))
    }

    /// Draws bytes using the kernel's Latin-1 glyph repertoire.
    pub fn text(&mut self, x: i32, y: i32, text: &[u8], color: Color) -> bool {
        let mut ok = true;
        let mut cursor_x = x;
        let mut column = 0usize;
        for &character in text {
            match character {
                b'\n' | b'\r' => break,
                b'\t' => {
                    let spaces = 8 - column % 8;
                    for _ in 0..spaces {
                        ok &= self.glyph(cursor_x, y, b' ', color);
                        cursor_x += CHARACTER_WIDTH;
                        column += 1;
                    }
                }
                _ => {
                    let character = match character {
                        0x20..=0x7e | 0xa0..=0xff => character,
                        _ => b'?',
                    };
                    ok &= self.glyph(cursor_x, y, character, color);
                    cursor_x += CHARACTER_WIDTH;
                    column += 1;
                }
            }
        }
        ok
    }

    /// Draws UTF-8 text, including newlines and tabs. Characters outside the
    /// kernel's Latin-1 glyph repertoire are shown as `?`.
    pub fn text_utf8(&mut self, x: i32, y: i32, text: &str, color: Color) -> bool {
        let mut ok = true;
        let mut cursor_x = x;
        let mut cursor_y = y;
        let mut column = 0usize;
        for character in text.chars() {
            match character {
                '\n' => {
                    cursor_x = x;
                    cursor_y += LINE_HEIGHT;
                    column = 0;
                }
                '\t' => {
                    let spaces = 8 - column % 8;
                    for _ in 0..spaces {
                        ok &= self.glyph(cursor_x, cursor_y, b' ', color);
                        cursor_x += CHARACTER_WIDTH;
                        column += 1;
                    }
                }
                _ => {
                    ok &= self.glyph(cursor_x, cursor_y, glyph_code(character), color);
                    cursor_x += CHARACTER_WIDTH;
                    column += 1;
                }
            }
        }
        ok
    }

    pub fn centered_text(&mut self, area: Rect, text: &[u8], color: Color) -> bool {
        if area.height < LINE_HEIGHT {
            return true;
        }
        let columns = (area.width / CHARACTER_WIDTH).max(0) as usize;
        let mut end = 0;
        let mut used = 0;
        for (index, &character) in text.iter().enumerate() {
            if matches!(character, b'\n' | b'\r') {
                break;
            }
            let width = if character == b'\t' { 8 - used % 8 } else { 1 };
            if used + width > columns {
                break;
            }
            used += width;
            end = index + 1;
        }
        let text = &text[..end];
        let x = area.x + (area.width - used as i32 * CHARACTER_WIDTH) / 2;
        let y = area.y + (area.height - LINE_HEIGHT) / 2;
        self.text(x, y, text, color)
    }

    pub fn button(&mut self, area: Rect, label: &[u8], fill: Color, text: Color) -> bool {
        let mut ok = self.rect(area.x, area.y, area.width, area.height, fill);
        ok &= self.centered_text(area, label, text);
        ok
    }

    fn push(&mut self, command: DrawCommand) -> bool {
        if self.len == N {
            self.overflow = true;
            return false;
        }
        self.commands[self.len] = command;
        self.len += 1;
        true
    }

    pub fn commands(&self) -> &[DrawCommand] {
        &self.commands[..self.len]
    }

    pub fn overflow(&self) -> bool {
        self.overflow
    }

    pub fn is_full(&self) -> bool {
        self.len == N
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_rgb_draw_commands() {
        let mut canvas = Canvas::new();
        assert!(canvas.rect(1, 2, 3, 4, [0x12, 0x34, 0x56]));
        assert!(canvas.text(0, 0, b"A", [1, 2, 3]));
        assert_eq!(canvas.commands().len(), 2);
        assert_eq!(canvas.commands()[0].color, 0x123456);
        assert_eq!(canvas.commands()[1].width, b'A' as i32);
    }

    #[test]
    fn utf8_text_handles_lines_tabs_and_replacement() {
        let mut canvas = Canvas::new();
        assert!(canvas.text_utf8(0, 0, "A\nB\t€", [1, 2, 3]));
        let commands = canvas.commands();
        assert_eq!(commands[0].width, b'A' as i32);
        assert_eq!(commands[1].width, b'B' as i32);
        assert_eq!(commands[1].y, LINE_HEIGHT);
        assert_eq!(commands.last().unwrap().width, b'?' as i32);
    }

    #[test]
    fn byte_text_expands_tabs_and_stops_at_newlines() {
        let mut canvas = Canvas::new();
        assert!(canvas.text(0, 0, b"A\tB\nC", [1, 2, 3]));
        let commands = canvas.commands();
        assert_eq!(commands.len(), 9);
        assert_eq!(commands[8].width, b'B' as i32);
        assert_eq!(commands[8].x, 8 * CHARACTER_WIDTH);
    }

    #[test]
    fn centered_buttons_respect_height_and_tab_bounds() {
        let mut canvas = Canvas::new();
        assert!(canvas.button(Rect::new(0, 0, 64, 8), b"A\tB", [0, 0, 0], [1, 1, 1]));
        assert_eq!(canvas.commands().len(), 1);

        let mut canvas = Canvas::new();
        assert!(canvas.centered_text(Rect::new(0, 0, 64, 16), b"A\tB", [1, 1, 1]));
        assert!(canvas.commands().iter().all(|command| command.width != b'B' as i32));
        assert!(canvas.commands().iter().all(|command| command.x < 8 * CHARACTER_WIDTH));
    }

    #[test]
    fn reports_capacity_instead_of_silently_dropping_commands() {
        let mut canvas = Canvas::new();
        for _ in 0..MAX_COMMANDS {
            assert!(canvas.rect(0, 0, 1, 1, [0, 0, 0]));
        }
        assert!(canvas.is_full());
        assert!(!canvas.rect(0, 0, 1, 1, [0, 0, 0]));
        assert!(canvas.overflow());
        canvas.clear();
        assert!(!canvas.overflow());
    }
}
