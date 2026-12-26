//! Turns the bytes of a telnet client into keys, and keys into the scancodes
//! that a shell expects from its terminal.

const IAC: u8 = 255;
const SB: u8 = 250;
const SE: u8 = 240;
const WILL: u8 = 251;
const DONT: u8 = 254;
const WINDOW_SIZE: u8 = 31;

const SHIFT: u8 = 0x2a;
const CONTROL: u8 = 0x1d;
const EXTENDED: u8 = 0xe0;
const RELEASED: u8 = 0x80;

pub const ENTER: Key = Key::Plain(0x1c);
pub const BACKSPACE: Key = Key::Plain(0x0e);
pub const ESCAPE: Key = Key::Plain(0x01);
pub const TAB: Key = Key::Plain(0x0f);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    /// A key by its scancode.
    Plain(u8),
    /// A key of the block with the arrows.
    Extended(u8),
    Text(char),
    /// A letter with Ctrl.
    Control(char),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Key(Key),
    /// The columns and rows of the window.
    Size(u16, u16),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Text,
    /// After a carriage return, which a line feed or a zero may follow.
    Return,
    Command,
    /// After WILL, WONT, DO or DONT.
    Option,
    Parameters,
    /// After IAC in the parameters of an option.
    ParametersCommand,
    Escape,
    /// The number in an escape sequence so far.
    Sequence(u8),
}

pub struct Decoder {
    state: State,
    /// An option with its parameters, or the start of a UTF-8 character.
    bytes: [u8; 5],
    length: usize,
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            state: State::Text,
            bytes: [0; 5],
            length: 0,
        }
    }

    pub fn push(&mut self, byte: u8) -> Option<Event> {
        match self.state {
            State::Command => {
                self.state = match byte {
                    SB => State::Parameters,
                    WILL..=DONT => State::Option,
                    _ => State::Text,
                };
                self.length = 0;
                None
            }
            State::Option => {
                self.state = State::Text;
                None
            }
            State::Parameters if byte == IAC => {
                self.state = State::ParametersCommand;
                None
            }
            State::Parameters => {
                self.push_parameter(byte);
                None
            }
            State::ParametersCommand if byte == SE => {
                self.state = State::Text;
                let length = core::mem::take(&mut self.length);
                match self.bytes {
                    [WINDOW_SIZE, a, b, c, d] if length == 5 => {
                        Some(Event::Size(u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])))
                    }
                    _ => None,
                }
            }
            State::ParametersCommand => {
                self.push_parameter(byte);
                self.state = State::Parameters;
                None
            }
            _ if byte == IAC => {
                self.state = State::Command;
                None
            }
            State::Return if matches!(byte, b'\n' | 0) => {
                self.state = State::Text;
                None
            }
            State::Escape if matches!(byte, b'[' | b'O') => {
                self.state = State::Sequence(0);
                None
            }
            State::Sequence(number) => self.sequence(number, byte),
            _ => self.text(byte).map(Event::Key),
        }
    }

    /// Reports the Esc key once no more bytes follow it.
    pub fn finish(&mut self) -> Option<Event> {
        (self.state == State::Escape).then(|| {
            self.state = State::Text;
            Event::Key(ESCAPE)
        })
    }

    fn push_parameter(&mut self, byte: u8) {
        if let Some(place) = self.bytes.get_mut(self.length) {
            *place = byte;
        }
        // One more than fits marks parameters that are too long.
        self.length = (self.length + 1).min(self.bytes.len() + 1);
    }

    fn sequence(&mut self, number: u8, byte: u8) -> Option<Event> {
        if byte.is_ascii_digit() {
            let number = number.saturating_mul(10).saturating_add(byte - b'0');
            self.state = State::Sequence(number);
            return None;
        }
        self.state = State::Text;
        let scancode = match (byte, number) {
            (b'A', _) => 0x48,
            (b'B', _) => 0x50,
            (b'C', _) => 0x4d,
            (b'D', _) => 0x4b,
            (b'H', _) | (b'~', 1 | 7) => 0x47,
            (b'F', _) | (b'~', 4 | 8) => 0x4f,
            (b'~', 3) => 0x53,
            (b'~', 5) => 0x49,
            (b'~', 6) => 0x51,
            _ => return None,
        };
        Some(Event::Key(Key::Extended(scancode)))
    }

    fn text(&mut self, byte: u8) -> Option<Key> {
        self.state = State::Text;
        if byte < 0x80 {
            self.length = 0;
        }
        match byte {
            b'\r' => {
                self.state = State::Return;
                Some(ENTER)
            }
            b'\n' => Some(ENTER),
            8 | 127 => Some(BACKSPACE),
            b'\t' => Some(TAB),
            27 => {
                self.state = State::Escape;
                None
            }
            1..=26 => Some(Key::Control((b'a' + byte - 1) as char)),
            0..=31 => None,
            32..=126 => Some(Key::Text(byte as char)),
            _ => self.character(byte).map(Key::Text),
        }
    }

    fn character(&mut self, byte: u8) -> Option<char> {
        if byte >= 0xc0 {
            self.length = 0;
        }
        if self.length >= 4 {
            return None;
        }
        self.bytes[self.length] = byte;
        self.length += 1;
        let character = core::str::from_utf8(&self.bytes[..self.length]).ok()?.chars().next();
        self.length = 0;
        character
    }
}

/// The scancodes of one key press, in order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scancodes {
    bytes: [u8; 3],
    length: usize,
}

impl Scancodes {
    fn new(bytes: &[u8]) -> Self {
        let mut result = Self {
            bytes: [0; 3],
            length: bytes.len(),
        };
        result.bytes[..bytes.len()].copy_from_slice(bytes);
        result
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// The characters of the current keyboard layout, without and with Shift.
pub struct Keymap([[Option<char>; 128]; 2]);

impl Keymap {
    pub fn new(translate: impl Fn(u8, bool) -> Option<char>) -> Self {
        let row = |shift| core::array::from_fn(|scancode| translate(scancode as u8, shift));
        Self([row(false), row(true)])
    }

    fn find(&self, character: char) -> Option<(u8, bool)> {
        [false, true].into_iter().find_map(|shift| {
            let row = &self.0[usize::from(shift)];
            // Scancode 0 means that there is no key.
            let scancode = (1..row.len()).find(|&scancode| row[scancode] == Some(character))?;
            Some((scancode as u8, shift))
        })
    }

    /// Returns `None` for characters that the layout does not have.
    pub fn scancodes(&self, key: Key) -> Option<Scancodes> {
        Some(match key {
            Key::Plain(scancode) => Scancodes::new(&[scancode]),
            Key::Extended(scancode) => Scancodes::new(&[EXTENDED, scancode]),
            Key::Control(letter) => {
                Scancodes::new(&[CONTROL, self.find(letter)?.0, CONTROL | RELEASED])
            }
            Key::Text(character) => match self.find(character)? {
                (scancode, false) => Scancodes::new(&[scancode]),
                (scancode, true) => Scancodes::new(&[SHIFT, scancode, SHIFT | RELEASED]),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn decode(bytes: &[u8]) -> Vec<Event> {
        let mut decoder = Decoder::new();
        let mut events: Vec<_> = bytes.iter().filter_map(|&byte| decoder.push(byte)).collect();
        events.extend(decoder.finish());
        events
    }

    fn keys(bytes: &[u8]) -> Vec<Key> {
        let key = |event| match event {
            Event::Key(key) => key,
            Event::Size(..) => panic!("unexpected size"),
        };
        decode(bytes).into_iter().map(key).collect()
    }

    #[test]
    fn every_kind_of_line_end_is_one_enter() {
        assert_eq!(keys(b"a\r\nb\r\0c\nd\r"), [
            Key::Text('a'), ENTER, Key::Text('b'), ENTER, Key::Text('c'), ENTER, Key::Text('d'),
            ENTER,
        ]);
        assert_eq!(keys(b"\r\r\n"), [ENTER, ENTER]);
    }

    #[test]
    fn telnet_commands_are_not_text() {
        assert_eq!(keys(&[b'a', IAC, WILL, 24, b'b', IAC, 241, b'c']), [
            Key::Text('a'), Key::Text('b'), Key::Text('c'),
        ]);
        // 255 columns: a doubled IAC is one byte of the number.
        let size = [IAC, SB, WINDOW_SIZE, 0, IAC, IAC, 0, 50, IAC, SE, b'x'];
        assert_eq!(decode(&size), [Event::Size(255, 50), Event::Key(Key::Text('x'))]);
        let too_long = [IAC, SB, WINDOW_SIZE, 0, 80, 0, 25, 1, IAC, SE];
        assert_eq!(decode(&too_long), []);
    }

    #[test]
    fn escape_sequences_and_the_escape_key_are_told_apart() {
        assert_eq!(keys(b"\x1b[A\x1bOB\x1b[3~\x1b[99Zx\x1b"), [
            Key::Extended(0x48), Key::Extended(0x50), Key::Extended(0x53), Key::Text('x'), ESCAPE,
        ]);
    }

    #[test]
    fn damaged_characters_do_not_hide_the_next_one() {
        assert_eq!(keys("\u{e4}\u{20ac}".as_bytes()), [Key::Text('\u{e4}'), Key::Text('\u{20ac}')]);
        assert_eq!(keys(b"\xe2\x82a\xc3\xa4"), [Key::Text('a'), Key::Text('\u{e4}')]);
        assert_eq!(keys(b"\xe2\xc3\xa4\x80\x80\x80\x80\x80b"), [Key::Text('\u{e4}'), Key::Text('b')]);
    }

    #[test]
    fn keys_become_the_scancodes_of_the_layout() {
        let keymap = Keymap::new(|scancode, shift| match (scancode, shift) {
            (0x08, true) => Some('/'),
            (0x2e, shift) => Some(if shift { 'C' } else { 'c' }),
            _ => None,
        });
        let bytes = |key| keymap.scancodes(key).map(|codes| codes.as_bytes().to_vec());
        assert_eq!(bytes(Key::Text('c')).unwrap(), [0x2e]);
        assert_eq!(bytes(Key::Text('/')).unwrap(), [0x2a, 0x08, 0xaa]);
        assert_eq!(bytes(Key::Control('c')).unwrap(), [0x1d, 0x2e, 0x9d]);
        assert_eq!(bytes(Key::Extended(0x48)).unwrap(), [0xe0, 0x48]);
        assert_eq!(bytes(Key::Text('x')), None);
    }
}
