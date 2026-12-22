//! Copied text, and pasting it into a terminal as if it were typed.

use mantos_sdk::terminal_screen::{LINES, MAX_COLUMNS};

/// Fits everything one terminal keeps, with a line end after each line.
pub const CAPACITY: usize = (MAX_COLUMNS + 1) * LINES;

/// Latin-1 text with `\n` line ends.
pub type Memory = [u8; CAPACITY];

const KEY_RELEASED: u8 = 0x80;
const KEY_ENTER: u8 = 0x1c;
const KEY_CONTROL: u8 = 0x1d;
const KEY_LEFT_SHIFT: u8 = 0x2a;
/// Marks characters in `Keys` that need shift.
const SHIFTED: u8 = 0x80;

/// The key for each character in the current keyboard layout, or 0.
pub struct Keys([u8; 256]);

impl Keys {
    pub const EMPTY: Self = Self([0; 256]);

    pub fn new(translate: impl Fn(u8, bool) -> Option<char>) -> Self {
        let mut keys = [0; 256];
        for shift in [0, SHIFTED] {
            for code in 1..0x80 {
                let character = translate(code, shift != 0).map_or(usize::MAX, |c| c as usize);
                if let Some(key @ 0) = keys.get_mut(character) {
                    *key = code | shift;
                }
            }
        }
        keys[usize::from(b'\n')] = KEY_ENTER;
        Self(keys)
    }

    /// Characters without a key become question marks, so that they are noticed.
    fn find(&self, character: u8) -> u8 {
        match self.0[usize::from(character)] {
            0 => self.0[usize::from(b'?')],
            key => key,
        }
    }
}

/// How far pasting into one terminal has come. The program there only sees
/// keys, so this also tracks which modifiers it believes are held.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Paste {
    position: usize,
    control: bool,
    /// Programs may forget shift after Enter, so it is unknown at first.
    shift: Option<bool>,
}

impl Paste {
    pub const START: Self = Self { position: 0, control: true, shift: None };

    /// Returns the next scancode and the state after sending it. `held` tells
    /// whether control and shift are really held, to restore them at the end.
    pub fn next(self, text: &[u8], keys: &Keys, held: (bool, bool)) -> Option<(u8, Self)> {
        let key = text.get(self.position).map(|&character| keys.find(character));
        let (control, shift) = key.map_or(held, |key| (false, key & SHIFTED != 0));
        if self.control != control {
            let code = KEY_CONTROL | if control { 0 } else { KEY_RELEASED };
            return Some((code, Self { control, ..self }));
        }
        if self.shift != Some(shift) {
            let code = KEY_LEFT_SHIFT | if shift { 0 } else { KEY_RELEASED };
            return Some((code, Self { shift: Some(shift), ..self }));
        }
        // Programs ignore the release of other keys, so none is sent.
        Some((key? & !SHIFTED, Self { position: self.position + 1, ..self }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn keys() -> Keys {
        Keys::new(|code, shift| match (code, shift) {
            (0x1e, false) => Some('a'),
            (0x1e, true) => Some('A'),
            (0x0c, true) => Some('?'),
            (0x1a, false) => Some('ü'),
            (0x37, _) => Some('*'),
            _ => None,
        })
    }

    fn sent(text: &[u8], held: (bool, bool)) -> Vec<u8> {
        let keys = keys();
        let mut paste = Paste::START;
        core::iter::from_fn(|| {
            let (code, next) = paste.next(text, &keys, held)?;
            paste = next;
            Some(code)
        })
        .collect()
    }

    #[test]
    fn pasting_types_the_text_with_modifiers() {
        assert_eq!(
            sent(b"aAA\n\xfc*\xe9", (false, false)),
            [0x9d, 0xaa, 0x1e, 0x2a, 0x1e, 0x1e, 0xaa, 0x1c, 0x1a, 0x37, 0x2a, 0x0c, 0xaa]
        );
    }

    #[test]
    fn modifiers_still_held_are_restored() {
        assert_eq!(sent(b"a", (true, true)), [0x9d, 0xaa, 0x1e, 0x1d, 0x2a]);
    }
}
