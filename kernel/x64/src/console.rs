//! The VGA text screen, with a copy on the serial port, and the keyboard.

use crate::drivers::{serial, vga};

pub enum Console {}

impl mantos_core::console::Console for Console {
    fn write_byte(byte: u8) {
        vga::write_char(byte);
        serial::write(byte);
    }

    fn write_text(text: &str) {
        vga::write_str(text);
        serial::write_str(text);
    }

    fn write_character(character: char) {
        vga::write_unicode(character);
        serial::write_unicode(character);
    }

    fn write_screen(text: &str) {
        text.chars().for_each(vga::write_unicode);
    }

    fn read_key() -> Option<u8> {
        crate::shell::read_keyboard()
    }

    fn clear() {
        vga::clear();
    }

    fn set_cursor(row: usize, column: usize) -> bool {
        vga::set_cursor_position(row, column)
    }
}
