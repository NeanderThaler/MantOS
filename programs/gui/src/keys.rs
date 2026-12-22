use mantos_sdk as sdk;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Escape,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyEvent {
    pub key: Key,
    pub pressed: bool,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

/// Decodes PC set-1 scancodes into layout-independent navigation keys and
/// layout-translated characters. Modifier state is retained across packets.
pub struct KeyDecoder {
    extended: bool,
    shift: bool,
    control: bool,
    alt: bool,
}

impl KeyDecoder {
    pub const fn new() -> Self {
        Self {
            extended: false,
            shift: false,
            control: false,
            alt: false,
        }
    }

    pub fn push(&mut self, scancode: u8) -> Option<KeyEvent> {
        self.push_with(scancode, sdk::translate)
    }

    /// The callback form keeps decoding testable and lets applications use a
    /// different keyboard-layout provider.
    pub fn push_with(
        &mut self,
        scancode: u8,
        translate: impl Fn(u8, bool) -> Option<char>,
    ) -> Option<KeyEvent> {
        if scancode == 0xe0 {
            self.extended = true;
            return None;
        }
        let extended = core::mem::replace(&mut self.extended, false);
        let pressed = scancode & 0x80 == 0;
        let code = scancode & 0x7f;
        match code {
            0x2a | 0x36 if !extended => {
                self.shift = pressed;
                return None;
            }
            0x1d => {
                self.control = pressed;
                return None;
            }
            0x38 => {
                self.alt = pressed;
                return None;
            }
            _ => {}
        }
        let key = if extended {
            match code {
                0x1c => Key::Enter,
                0x48 => Key::Up,
                0x50 => Key::Down,
                0x4b => Key::Left,
                0x4d => Key::Right,
                0x47 => Key::Home,
                0x4f => Key::End,
                0x49 => Key::PageUp,
                0x51 => Key::PageDown,
                0x52 => Key::Insert,
                0x53 => Key::Delete,
                _ => Key::Unknown,
            }
        } else {
            match code {
                0x01 => Key::Escape,
                0x0e => Key::Backspace,
                0x0f => Key::Tab,
                0x1c => Key::Enter,
                0x3b..=0x44 => Key::F(code - 0x3a),
                0x57 => Key::F(11),
                0x58 => Key::F(12),
                _ => translate(code, self.shift).map_or(Key::Unknown, Key::Char),
            }
        };
        Some(KeyEvent {
            key,
            pressed,
            shift: self.shift,
            control: self.control,
            alt: self.alt,
        })
    }
}

impl Default for KeyDecoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translate(code: u8, shift: bool) -> Option<char> {
        match (code, shift) {
            (0x1e, false) => Some('a'),
            (0x1e, true) => Some('A'),
            _ => None,
        }
    }

    #[test]
    fn decodes_extended_navigation_and_release() {
        let mut decoder = KeyDecoder::new();
        assert_eq!(decoder.push_with(0xe0, translate), None);
        let event = decoder.push_with(0x48, translate).unwrap();
        assert_eq!(event.key, Key::Up);
        assert!(event.pressed);
        assert_eq!(decoder.push_with(0xe0, translate), None);
        let event = decoder.push_with(0xc8, translate).unwrap();
        assert_eq!(event.key, Key::Up);
        assert!(!event.pressed);
    }

    #[test]
    fn tracks_modifiers_and_translates_characters() {
        let mut decoder = KeyDecoder::new();
        assert_eq!(decoder.push_with(0x2a, translate), None);
        let event = decoder.push_with(0x1e, translate).unwrap();
        assert_eq!(event.key, Key::Char('A'));
        assert!(event.shift);
        assert_eq!(decoder.push_with(0x1d, translate), None);
        let event = decoder.push_with(0x1e, translate).unwrap();
        assert!(event.control);
        assert_eq!(decoder.push_with(0x9d, translate), None);
        assert_eq!(decoder.push_with(0xaa, translate), None);
        let event = decoder.push_with(0x1e, translate).unwrap();
        assert_eq!(event.key, Key::Char('a'));
        assert!(!event.shift);
        assert!(!event.control);
    }

    #[test]
    fn decodes_function_keys_without_layout_translation() {
        let mut decoder = KeyDecoder::new();
        let event = decoder.push_with(0x40, translate).unwrap();
        assert_eq!(event.key, Key::F(6));
    }
}
