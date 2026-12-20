use core::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Layout {
    English = 0,
    German = 1,
}

static LAYOUT: AtomicUsize = AtomicUsize::new(Layout::German as usize);

pub fn layout() -> Layout {
    match LAYOUT.load(Ordering::Relaxed) {
        0 => Layout::English,
        _ => Layout::German,
    }
}

pub fn layout_name() -> &'static str {
    match layout() {
        Layout::English => "English",
        Layout::German => "German",
    }
}

fn set_layout(layout: Layout) {
    LAYOUT.store(layout as usize, Ordering::Relaxed);
}

pub fn translate(scancode: u8, shift: bool) -> Option<char> {
    translate_with_layout(scancode, shift, layout())
}

fn translate_with_layout(scancode: u8, shift: bool, layout: Layout) -> Option<char> {
    let german = layout == Layout::German;
    let (normal, shifted) = match scancode {
        0x02 => ('1', '!'),
        0x03 => ('2', '"'),
        0x04 => {
            if german {
                ('3', '§')
            } else {
                ('3', '#')
            }
        }
        0x05 => ('4', '$'),
        0x06 => ('5', '%'),
        0x07 => ('6', if german { '&' } else { '^' }),
        0x08 => ('7', if german { '/' } else { '&' }),
        0x09 => ('8', if german { '(' } else { '*' }),
        0x0a => ('9', if german { ')' } else { '(' }),
        0x0b => ('0', if german { '=' } else { ')' }),
        0x0c => {
            if german {
                ('ß', '?')
            } else {
                ('-', '_')
            }
        }
        0x0d => {
            if german {
                ('´', '`')
            } else {
                ('=', '+')
            }
        }
        0x10 => ('q', 'Q'),
        0x11 => ('w', 'W'),
        0x12 => ('e', 'E'),
        0x13 => ('r', 'R'),
        0x14 => ('t', 'T'),
        0x15 => {
            if german {
                ('z', 'Z')
            } else {
                ('y', 'Y')
            }
        }
        0x16 => ('u', 'U'),
        0x17 => ('i', 'I'),
        0x18 => ('o', 'O'),
        0x19 => ('p', 'P'),
        0x1a => {
            if german {
                ('ü', 'Ü')
            } else {
                ('[', '{')
            }
        }
        0x1b => {
            if german {
                ('+', '*')
            } else {
                (']', '}')
            }
        }
        0x1e => ('a', 'A'),
        0x1f => ('s', 'S'),
        0x20 => ('d', 'D'),
        0x21 => ('f', 'F'),
        0x22 => ('g', 'G'),
        0x23 => ('h', 'H'),
        0x24 => ('j', 'J'),
        0x25 => ('k', 'K'),
        0x26 => ('l', 'L'),
        0x27 => {
            if german {
                ('ö', 'Ö')
            } else {
                (';', ':')
            }
        }
        0x28 => {
            if german {
                ('ä', 'Ä')
            } else {
                ('\'', '"')
            }
        }
        0x29 => {
            if german {
                ('^', '°')
            } else {
                ('`', '~')
            }
        }
        0x2b => {
            if german {
                ('#', '\'')
            } else {
                ('\\', '|')
            }
        }
        0x2c => {
            if german {
                ('y', 'Y')
            } else {
                ('z', 'Z')
            }
        }
        0x2d => ('x', 'X'),
        0x2e => ('c', 'C'),
        0x2f => ('v', 'V'),
        0x30 => ('b', 'B'),
        0x31 => ('n', 'N'),
        0x32 => ('m', 'M'),
        0x33 => {
            if german {
                (',', ';')
            } else {
                (',', '<')
            }
        }
        0x34 => {
            if german {
                ('.', ':')
            } else {
                ('.', '>')
            }
        }
        0x35 => {
            if german {
                ('-', '_')
            } else {
                ('/', '?')
            }
        }
        0x37 => ('*', '*'),
        0x39 => (' ', ' '),
        0x56 => {
            if german {
                ('<', '>')
            } else {
                ('\\', '|')
            }
        }
        _ => return None,
    };
    Some(if shift { shifted } else { normal })
}

pub fn parse_layout_config(config: &str) -> Option<Layout> {
    for line in config.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("layout") {
            continue;
        }
        let value = value.trim();
        if value.eq_ignore_ascii_case("de") || value.eq_ignore_ascii_case("german") {
            return Some(Layout::German);
        }
        if value.eq_ignore_ascii_case("en") || value.eq_ignore_ascii_case("english") {
            return Some(Layout::English);
        }
        return None;
    }
    None
}

pub fn set_layout_from_config(config: &str) -> bool {
    if let Some(layout) = parse_layout_config(config) {
        set_layout(layout);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_and_german_swap_y_and_z() {
        assert_eq!(
            translate_with_layout(0x15, false, Layout::English),
            Some('y')
        );
        assert_eq!(
            translate_with_layout(0x2c, false, Layout::English),
            Some('z')
        );
        assert_eq!(
            translate_with_layout(0x15, false, Layout::German),
            Some('z')
        );
        assert_eq!(translate_with_layout(0x2c, true, Layout::German), Some('Y'));
    }

    #[test]
    fn german_umlauts_and_sharp_s_are_available() {
        assert_eq!(
            translate_with_layout(0x1a, false, Layout::German),
            Some('ü')
        );
        assert_eq!(translate_with_layout(0x1a, true, Layout::German), Some('Ü'));
        assert_eq!(
            translate_with_layout(0x27, false, Layout::German),
            Some('ö')
        );
        assert_eq!(translate_with_layout(0x28, true, Layout::German), Some('Ä'));
        assert_eq!(
            translate_with_layout(0x0c, false, Layout::German),
            Some('ß')
        );
        assert_eq!(translate_with_layout(0x0c, true, Layout::German), Some('?'));
    }

    #[test]
    fn german_punctuation_and_shifted_digits_are_mapped() {
        assert_eq!(translate_with_layout(0x04, true, Layout::German), Some('§'));
        assert_eq!(translate_with_layout(0x29, true, Layout::German), Some('°'));
        assert_eq!(
            translate_with_layout(0x1b, false, Layout::German),
            Some('+')
        );
        assert_eq!(
            translate_with_layout(0x2b, true, Layout::German),
            Some('\'')
        );
        assert_eq!(translate_with_layout(0x33, true, Layout::German), Some(';'));
        assert_eq!(translate_with_layout(0x34, true, Layout::German), Some(':'));
        assert_eq!(translate_with_layout(0x35, true, Layout::German), Some('_'));
        assert_eq!(
            translate_with_layout(0x56, false, Layout::German),
            Some('<')
        );
    }

    #[test]
    fn english_punctuation_remains_available() {
        assert_eq!(
            translate_with_layout(0x04, true, Layout::English),
            Some('#')
        );
        assert_eq!(
            translate_with_layout(0x1a, false, Layout::English),
            Some('[')
        );
        assert_eq!(
            translate_with_layout(0x28, false, Layout::English),
            Some('\'')
        );
        assert_eq!(
            translate_with_layout(0x35, true, Layout::English),
            Some('?')
        );
        assert_eq!(translate_with_layout(0x2a, false, Layout::English), None);
    }

    #[test]
    fn parses_layout_configuration() {
        assert_eq!(parse_layout_config("layout=de\n"), Some(Layout::German));
        assert_eq!(
            parse_layout_config(" # comment\nlayout = en\n"),
            Some(Layout::English)
        );
        assert_eq!(parse_layout_config("layout=german"), Some(Layout::German));
        assert_eq!(parse_layout_config("layout=english"), Some(Layout::English));
        assert_eq!(parse_layout_config("layout=fr"), None);
        assert_eq!(parse_layout_config("other=value"), None);
    }
}
