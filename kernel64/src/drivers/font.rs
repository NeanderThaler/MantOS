//! The 8x16 bitmap font of the graphical desktop (Spleen, BSD 2-Clause).

pub const WIDTH: i32 = 8;
pub const HEIGHT: i32 = 16;

static TABLE: &[u8; 3072] = include_bytes!("../../assets/spleen-8x16.dat");

/// Returns one byte per row, or `None` outside printable Latin-1.
pub fn glyph(character: u32) -> Option<&'static [u8]> {
    let index = match character {
        0x20..=0x7e => character - 0x20,
        0xa0..=0xff => character - 0xa0 + 96,
        _ => return None,
    } as usize
        * HEIGHT as usize;
    Some(&TABLE[index..index + HEIGHT as usize])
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