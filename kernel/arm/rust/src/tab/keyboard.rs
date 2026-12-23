//! The on-screen keyboard of the tablet: where its keys are, what a touch on them
//! types, and how they look. It types PS/2 scancodes like a real keyboard, so
//! the labels follow the keyboard layout of the system.
//!
//! Shift, Ctrl and AltGr count for the next key; Shift twice locks it.

use core::ptr::write_volatile;

use mantos_core::font;
use mantos_core::hid::KeyEvent;
use mantos_core::keyboard_layout::{alt_gr_code, layout, translate};

use super::screen::{HEIGHT, WIDTH};
use super::touch::{Finger, MAX_FINGERS};

/// The keyboard fills the screen from this row down.
pub const TOP: usize = 960;
const ROW_HEIGHT: usize = (HEIGHT - TOP) / 5;
/// Every row is this many units wide.
const UNITS: usize = 60;
/// How long a finger rests on a key until it repeats, and then how often.
const REPEAT_AFTER_MS: u64 = 500;
const REPEAT_EVERY_MS: u64 = 80;

const SHIFT: u8 = 0x2a;
const CONTROL: u8 = 0x1d;
const C: u8 = 0x2e;

const BLACK: u32 = 0;
const WHITE: u32 = 0x00ff_ffff;
const KEY_COLOR: u32 = 0x0030_3030;
const ACTIVE_COLOR: u32 = 0x0010_5ca8;
const PRESSED_COLOR: u32 = 0x0060_6060;
/// Half the black gap between two keys.
const GAP: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// A key with this scancode.
    Key(u8),
    /// A key whose scancode follows 0xE0.
    Extended(u8),
    Shift,
    Control,
    AltGr,
    /// Control and C.
    Interrupt,
    /// Switches between the shell and the kernel's messages.
    View,
}

pub struct Key {
    pub kind: Kind,
    units: u8,
    /// Empty for a key which shows the character that it types.
    label: &'static str,
}

const fn key(kind: Kind, units: u8, label: &'static str) -> Key {
    Key { kind, units, label }
}

const fn character(code: u8) -> Key {
    key(Kind::Key(code), 4, "")
}

const ROWS: [&[Key]; 5] = [
    &[
        key(Kind::Key(0x01), 4, "Esc"),
        character(0x29),
        character(0x02),
        character(0x03),
        character(0x04),
        character(0x05),
        character(0x06),
        character(0x07),
        character(0x08),
        character(0x09),
        character(0x0a),
        character(0x0b),
        character(0x0c),
        character(0x0d),
        key(Kind::Key(0x0e), 4, "Bksp"),
    ],
    &[
        key(Kind::Key(0x0f), 6, "Tab"),
        character(0x10),
        character(0x11),
        character(0x12),
        character(0x13),
        character(0x14),
        character(0x15),
        character(0x16),
        character(0x17),
        character(0x18),
        character(0x19),
        character(0x1a),
        character(0x1b),
        key(Kind::Extended(0x53), 6, "Del"),
    ],
    &[
        key(Kind::Control, 5, "Ctrl"),
        character(0x1e),
        character(0x1f),
        character(0x20),
        character(0x21),
        character(0x22),
        character(0x23),
        character(0x24),
        character(0x25),
        character(0x26),
        character(0x27),
        character(0x28),
        character(0x2b),
        key(Kind::Key(0x1c), 7, "Enter"),
    ],
    &[
        key(Kind::Shift, 4, "Shift"),
        character(0x56),
        character(0x2c),
        character(0x2d),
        character(0x2e),
        character(0x2f),
        character(0x30),
        character(0x31),
        character(0x32),
        character(0x33),
        character(0x34),
        character(0x35),
        key(Kind::Shift, 4, "Shift"),
        key(Kind::Extended(0x48), 4, "Up"),
        key(Kind::Interrupt, 4, "^C"),
    ],
    &[
        key(Kind::View, 6, "View"),
        key(Kind::AltGr, 5, "AltGr"),
        key(Kind::Key(0x39), 29, "Space"),
        key(Kind::Extended(0x49), 4, "PgUp"),
        key(Kind::Extended(0x51), 4, "PgDn"),
        key(Kind::Extended(0x4b), 4, "Left"),
        key(Kind::Extended(0x50), 4, "Down"),
        key(Kind::Extended(0x4d), 4, "Right"),
    ],
];

/// Every key with its number and its place: left, top, right and bottom.
fn keys() -> impl Iterator<Item = (usize, &'static Key, [usize; 4])> {
    ROWS.iter()
        .enumerate()
        .flat_map(|(row, keys)| {
            let top = TOP + row * ROW_HEIGHT;
            keys.iter().scan(0, move |units, key| {
                let left = *units * WIDTH / UNITS;
                *units += usize::from(key.units);
                let right = *units * WIDTH / UNITS;
                Some((key, [left, top, right, top + ROW_HEIGHT]))
            })
        })
        .enumerate()
        .map(|(number, (key, place))| (number, key, place))
}

fn key_at(x: u16, y: u16) -> Option<usize> {
    let (x, y) = (usize::from(x), usize::from(y));
    keys()
        .find(|&(_, _, [left, top, right, bottom])| {
            (left..right).contains(&x) && (top..bottom).contains(&y)
        })
        .map(|(number, ..)| number)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Latch {
    #[default]
    Off,
    Once,
    Locked,
}

/// A finger on the screen, and the key on which it came down.
#[derive(Clone, Copy)]
struct Held {
    id: u8,
    key: Option<usize>,
    repeat_at: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Output {
    /// A finger came down, and the number of the key there.
    Down(Finger, Option<usize>),
    Key(KeyEvent),
    /// The view key.
    View,
}

pub struct Keyboard {
    shift: Latch,
    control: bool,
    alt_gr: bool,
    held: [Option<Held>; MAX_FINGERS],
    /// The keys to draw again, one bit each.
    changed: u128,
}

impl Keyboard {
    pub const fn new() -> Self {
        Self {
            shift: Latch::Off,
            control: false,
            alt_gr: false,
            held: [None; MAX_FINGERS],
            changed: u128::MAX,
        }
    }

    /// Takes the fingers which are down now, at `now` in milliseconds.
    pub fn update(&mut self, fingers: &[Finger], now: u64, output: &mut impl FnMut(Output)) {
        for slot in 0..self.held.len() {
            let lifted = self.held[slot]
                .is_some_and(|held| !fingers.iter().any(|finger| finger.id == held.id));
            if lifted {
                self.redraw(self.held[slot].and_then(|held| held.key));
                self.held[slot] = None;
            }
        }
        for &finger in fingers {
            let known = self
                .held
                .iter_mut()
                .flatten()
                .find(|held| held.id == finger.id);
            if let Some(held) = known {
                let Some(number) = held.key else { continue };
                if now >= held.repeat_at
                    && key_at(finger.x, finger.y) == Some(number)
                    && repeats(number)
                {
                    held.repeat_at = now + REPEAT_EVERY_MS;
                    self.press(number, output);
                }
                continue;
            }
            let Some(slot) = self.held.iter().position(Option::is_none) else {
                continue;
            };
            let number = key_at(finger.x, finger.y);
            self.held[slot] = Some(Held {
                id: finger.id,
                key: number,
                repeat_at: now + REPEAT_AFTER_MS,
            });
            output(Output::Down(finger, number));
            if let Some(number) = number {
                self.redraw(Some(number));
                self.press(number, output);
            }
        }
    }

    fn redraw(&mut self, number: Option<usize>) {
        if let Some(number) = number {
            self.changed |= 1 << number;
        }
    }

    fn press(&mut self, number: usize, output: &mut impl FnMut(Output)) {
        let Some((_, key, _)) = keys().nth(number) else {
            return;
        };
        match key.kind {
            Kind::Shift => {
                self.shift = match self.shift {
                    Latch::Off => Latch::Once,
                    Latch::Once => Latch::Locked,
                    Latch::Locked => Latch::Off,
                };
                self.changed = u128::MAX;
            }
            Kind::Control => {
                self.control = !self.control;
                self.changed = u128::MAX;
            }
            Kind::AltGr => {
                self.alt_gr = !self.alt_gr;
                self.changed = u128::MAX;
            }
            Kind::View => output(Output::View),
            Kind::Interrupt => {
                self.control = true;
                self.send(C, false, true, output);
            }
            Kind::Key(code) => match self.symbol(code) {
                // The release of such a code would be the byte 0xE0, which
                // programs take for the start of an extended key.
                Some(symbol) => self.send(symbol, false, false, output),
                None => self.send(code, false, true, output),
            },
            Kind::Extended(code) => self.send(code, true, true, output),
        }
    }

    /// The private code of the character which AltGr and this key type.
    fn symbol(&self, code: u8) -> Option<u8> {
        self.alt_gr.then(|| alt_gr_code(code, layout())).flatten()
    }

    fn send(&mut self, code: u8, extended: bool, release: bool, output: &mut impl FnMut(Output)) {
        let mut key =
            |code, extended, pressed| output(Output::Key(KeyEvent::new(code, extended, pressed)));
        let shift = self.shift != Latch::Off;
        if shift {
            key(SHIFT, false, true);
        }
        if self.control {
            key(CONTROL, false, true);
        }
        key(code, extended, true);
        if release {
            key(code, extended, false);
        }
        if self.control {
            key(CONTROL, false, false);
        }
        if shift {
            key(SHIFT, false, false);
        }
        if self.control || self.alt_gr || self.shift == Latch::Once {
            self.control = false;
            self.alt_gr = false;
            if self.shift == Latch::Once {
                self.shift = Latch::Off;
            }
            self.changed = u128::MAX;
        }
    }

    /// The text on a key, as the latches make it now.
    pub fn label<'a>(&self, number: usize, buffer: &'a mut [u8; 4]) -> &'a str {
        let Some((_, key, _)) = keys().nth(number) else {
            return "";
        };
        match key.kind {
            Kind::Key(code) if key.label.is_empty() => {
                let character = match self.symbol(code) {
                    Some(symbol) => translate(symbol, false),
                    None => translate(code, self.shift != Latch::Off),
                };
                character.map_or("", |character| character.encode_utf8(buffer))
            }
            _ => key.label,
        }
    }

    fn color(&self, number: usize, kind: Kind) -> u32 {
        let active = match kind {
            Kind::Shift => self.shift != Latch::Off,
            Kind::Control => self.control,
            Kind::AltGr => self.alt_gr,
            _ => false,
        };
        if active {
            ACTIVE_COLOR
        } else if self
            .held
            .iter()
            .flatten()
            .any(|held| held.key == Some(number))
        {
            PRESSED_COLOR
        } else {
            KEY_COLOR
        }
    }

    /// Draws every key again next time, after something else covered them.
    pub fn redraw_all(&mut self) {
        self.changed = u128::MAX;
    }

    /// Draws the keys which changed.
    ///
    /// # Safety
    /// `pixels` must be a picture of the tablet's screen, `stride` pixels from
    /// one row to the next, and nothing else may write its keyboard part.
    pub unsafe fn draw(&mut self, pixels: *mut u32, stride: usize) {
        let changed = core::mem::take(&mut self.changed);
        for (number, key, [left, top, right, bottom]) in keys() {
            if changed & 1 << number == 0 {
                continue;
            }
            let color = self.color(number, key.kind);
            for y in top..bottom {
                for x in left..right {
                    let gap =
                        x < left + GAP || x >= right - GAP || y < top + GAP || y >= bottom - GAP;
                    let color = if gap { BLACK } else { color };
                    write_volatile(pixels.add(y * stride + x), color);
                }
            }
            let mut buffer = [0; 4];
            let label = self.label(number, &mut buffer);
            let scale = if label.chars().count() == 1 { 5 } else { 3 };
            let width = label.chars().count() * font::WIDTH as usize * scale;
            let mut x = (left + right).saturating_sub(width) / 2;
            let y = (top + bottom - font::HEIGHT as usize * scale) / 2;
            for character in label.chars() {
                let Some(glyph) = font::glyph(character.into()) else {
                    continue;
                };
                for row in 0..glyph.len() * scale {
                    for column in 0..font::WIDTH as usize * scale {
                        if glyph[row / scale] & (0x80 >> (column / scale)) != 0 {
                            write_volatile(pixels.add((y + row) * stride + x + column), WHITE);
                        }
                    }
                }
                x += font::WIDTH as usize * scale;
            }
        }
    }
}

/// Keys which type again while a finger rests on them.
fn repeats(number: usize) -> bool {
    const BACKSPACE: u8 = 0x0e;
    matches!(
        keys().nth(number),
        Some((_, key, _)) if matches!(key.kind, Kind::Key(BACKSPACE) | Kind::Extended(_))
    )
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    fn number(kind: Kind) -> usize {
        keys().find(|(_, key, _)| key.kind == kind).unwrap().0
    }

    /// A finger in the middle of the first key of this kind.
    fn on(id: u8, kind: Kind) -> Finger {
        let [left, top, right, bottom] = keys().nth(number(kind)).unwrap().2;
        Finger {
            id,
            x: ((left + right) / 2) as u16,
            y: ((top + bottom) / 2) as u16,
        }
    }

    /// The scancodes which the fingers type, `!` marking the extended ones.
    fn typed(keyboard: &mut Keyboard, fingers: &[Finger], now: u64) -> Vec<(u8, bool, bool)> {
        let mut events = Vec::new();
        keyboard.update(fingers, now, &mut |output| {
            if let Output::Key(event) = output {
                events.push((event.scancode, event.extended, event.pressed));
            }
        });
        events
    }

    fn tap(keyboard: &mut Keyboard, kind: Kind) -> Vec<(u8, bool, bool)> {
        let events = typed(keyboard, &[on(0, kind)], 0);
        assert!(typed(keyboard, &[], 1).is_empty());
        events
    }

    #[test]
    fn every_row_fills_the_width_and_every_key_is_found_at_its_place() {
        for row in ROWS {
            assert_eq!(
                row.iter().map(|key| usize::from(key.units)).sum::<usize>(),
                UNITS
            );
        }
        for (number, _, [left, top, right, bottom]) in keys() {
            assert_eq!(key_at(left as u16, top as u16), Some(number));
            assert_eq!(key_at(right as u16 - 1, bottom as u16 - 1), Some(number));
            assert!(bottom <= HEIGHT && right <= WIDTH);
        }
        assert_eq!(key_at(10, TOP as u16 - 1), None);
    }

    #[test]
    fn shift_and_control_count_for_one_key_and_shift_twice_locks() {
        let mut keyboard = Keyboard::new();
        let a = Kind::Key(0x1e);
        let plain = [(0x1e, false, true), (0x1e, false, false)];
        let shifted = [
            (SHIFT, false, true),
            plain[0],
            plain[1],
            (SHIFT, false, false),
        ];
        let mut buffer = [0; 4];
        assert_eq!(keyboard.label(number(a), &mut buffer), "a");
        assert!(tap(&mut keyboard, Kind::Shift).is_empty());
        assert_eq!(keyboard.label(number(a), &mut buffer), "A");
        assert_eq!(tap(&mut keyboard, a), shifted);
        assert_eq!(tap(&mut keyboard, a), plain);
        tap(&mut keyboard, Kind::Shift);
        tap(&mut keyboard, Kind::Shift);
        assert_eq!(tap(&mut keyboard, a), shifted);
        assert_eq!(tap(&mut keyboard, a), shifted);
        tap(&mut keyboard, Kind::Shift);
        tap(&mut keyboard, Kind::Control);
        assert_eq!(
            tap(&mut keyboard, a),
            [
                (CONTROL, false, true),
                plain[0],
                plain[1],
                (CONTROL, false, false)
            ]
        );
        assert_eq!(tap(&mut keyboard, a), plain);
    }

    #[test]
    fn alt_gr_types_a_symbol_without_a_release() {
        let mut keyboard = Keyboard::new();
        let q = Kind::Key(0x10);
        tap(&mut keyboard, Kind::AltGr);
        let mut buffer = [0; 4];
        // The default layout is German.
        assert_eq!(keyboard.label(number(q), &mut buffer), "@");
        assert_eq!(tap(&mut keyboard, q), [(0x60, false, true)]);
        assert_eq!(keyboard.label(number(q), &mut buffer), "q");
    }

    #[test]
    fn two_fingers_type_in_turn_and_held_keys_repeat() {
        let mut keyboard = Keyboard::new();
        let (a, s, up) = (Kind::Key(0x1e), Kind::Key(0x1f), Kind::Extended(0x48));
        assert_eq!(typed(&mut keyboard, &[on(0, a)], 0).len(), 2);
        // The first finger still rests; a letter does not repeat.
        assert_eq!(typed(&mut keyboard, &[on(0, a), on(1, s)], 900).len(), 2);
        assert!(typed(&mut keyboard, &[], 910).is_empty());

        let press = [(0x48, true, true), (0x48, true, false)];
        assert_eq!(typed(&mut keyboard, &[on(0, up)], 1000), press);
        assert!(typed(&mut keyboard, &[on(0, up)], 1499).is_empty());
        assert_eq!(typed(&mut keyboard, &[on(0, up)], 1500), press);
        assert!(typed(&mut keyboard, &[on(0, up)], 1579).is_empty());
        assert_eq!(typed(&mut keyboard, &[on(0, up)], 1580), press);
    }
}
