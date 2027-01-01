//! The 8x16 bitmap font for graphics, and the 16x32 one for pictures with
//! doubled pixels (Spleen, BSD 2-Clause).

pub const WIDTH: i32 = 8;
pub const HEIGHT: i32 = 16;

static TABLE: &[u8; 3072] = include_bytes!("../assets/spleen-8x16.dat");

/// A 16x32 table as `tools/misc/make_font.py` writes it, two bytes per row.
pub type LargeFont = [u8; 12288];

/// The place of a character in a table, or `None` outside printable Latin-1.
pub fn index(character: u32) -> Option<usize> {
    match character {
        0x20..=0x7e => Some(character as usize - 0x20),
        0xa0..=0xff => Some(character as usize - 0xa0 + 96),
        _ => None,
    }
}

/// Returns one byte per row, or `None` outside printable Latin-1.
pub fn glyph(character: u32) -> Option<&'static [u8]> {
    let start = index(character)? * HEIGHT as usize;
    Some(&TABLE[start..start + HEIGHT as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ascii_and_latin_glyphs() {
        assert!(glyph(b' '.into()).unwrap().iter().all(|row| *row == 0));
        assert_ne!(glyph(b'A'.into()), glyph(b'B'.into()));
        assert_ne!(glyph('ä' as u32), glyph(b'a'.into()));
        assert!(glyph('ÿ' as u32).is_some());
        assert_eq!(glyph(0x7f), None);
        assert_eq!(glyph(0x9f), None);
        assert_eq!(glyph(0x100), None);
    }
}