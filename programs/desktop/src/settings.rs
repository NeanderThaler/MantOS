//! The screen size chosen by the user, stored in `/MantOS/conf/desktop.yml`.

use mantos_sdk as sdk;
use sdk::yaml::{self, Value};

use crate::label::Label;

const FOLDERS: [&str; 2] = ["/MantOS", "/MantOS/conf"];
const PATH: &str = "/MantOS/conf/desktop.yml";
/// Used before there was a folder for settings.
const OLD_PATHS: [&str; 2] = ["/DESKTOP.CFG", "/desktop.cfg"];
const CAPACITY: usize = 4096;

fn parse_old(text: &str) -> Option<(u32, u32)> {
    let value = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "resolution").then_some(value)
    })?;
    let (width, height) = value.split_once('x')?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

/// Finds the texts of width and height. Fails if the file is not valid.
fn find(text: &str) -> Option<[Option<&str>; 2]> {
    let mut size = [None; 2];
    yaml::read(text, &mut |path, value| {
        match (path, value) {
            (["screen", "width"], Value::Text(width)) => size[0] = Some(width),
            (["screen", "height"], Value::Text(height)) => size[1] = Some(height),
            _ => {}
        }
        true
    })
    .ok()?;
    Some(size)
}

fn parse(text: &str) -> Option<(u32, u32)> {
    let [width, height] = find(text)?;
    Some((width?.parse().ok()?, height?.parse().ok()?))
}

fn read<'a>(path: &str, bytes: &'a mut [u8]) -> Option<&'a str> {
    let length = sdk::read_file_range(path, 0, bytes)?;
    core::str::from_utf8(&bytes[..length]).ok()
}

/// Returns the saved width and height.
pub fn load() -> Option<(u32, u32)> {
    let mut bytes = [0; CAPACITY];
    if sdk::file_exists(PATH) {
        return parse(read(PATH, &mut bytes)?);
    }
    OLD_PATHS.iter().find_map(|path| parse_old(read(path, &mut bytes)?))
}

/// Changes the size in the text of the file and keeps everything else. Returns the
/// parts of the new text.
fn change<'a>(text: &'a str, width: &'a str, height: &'a str) -> Option<[&'a str; 5]> {
    match find(text)? {
        [Some(old_width), Some(old_height)] => {
            let start = |part: &str| part.as_ptr() as usize - text.as_ptr() as usize;
            let mut changes = [(old_width, width), (old_height, height)];
            changes.sort_unstable_by_key(|(old, _)| start(old));
            let [(first, new_first), (second, new_second)] = changes;
            Some([
                &text[..start(first)],
                new_first,
                &text[start(first) + first.len()..start(second)],
                new_second,
                &text[start(second) + second.len()..],
            ])
        }
        [None, None] => {
            let name = if text.is_empty() || text.ends_with('\n') {
                "screen:\n  width: "
            } else {
                "\nscreen:\n  width: "
            };
            Some([text, name, width, "\n  height: ", height])
        }
        _ => None,
    }
}

/// Fails if the file exists and has an error, because saving would lose its content.
pub fn save((width, height): (u32, u32)) -> bool {
    for folder in FOLDERS {
        if !sdk::path_is_directory(folder) && !sdk::make_directory(folder) {
            return false;
        }
    }
    let mut bytes = [0; CAPACITY];
    let text = match sdk::file_exists(PATH) {
        true => read(PATH, &mut bytes),
        false => Some(""),
    };
    let width = Label::new(format_args!("{width}"));
    let height = Label::new(format_args!("{height}"));
    let Some(parts) = text.and_then(|text| change(text, width.as_str(), height.as_str())) else {
        return false;
    };
    let mut output = [0; CAPACITY];
    let mut written = 0;
    for part in parts {
        let Some(space) = output.get_mut(written..written + part.len()) else {
            return false;
        };
        space.copy_from_slice(part.as_bytes());
        written += part.len();
    }
    sdk::write_file(PATH, &output[..written])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_old_file() {
        assert_eq!(parse_old("resolution=1280x720\n"), Some((1280, 720)));
        assert_eq!(parse_old("# size\r\ncolor=1\r\n resolution = 1920 x 1080 \r\n"), Some((1920, 1080)));
        for text in ["", "resolution", "resolution=", "resolution=big", "resolution=1x", "x=1x2"] {
            assert_eq!(parse_old(text), None, "{text}");
        }
    }

    #[test]
    fn changes_only_the_size() {
        for (old, new) in [
            (
                "# my screen\r\nscreen:\r\n  height: '2' # rows\r\n  width: 1\r\ncolor: red\r\n",
                "# my screen\r\nscreen:\r\n  height: '1080' # rows\r\n  width: 1920\r\ncolor: red\r\n",
            ),
            ("", "screen:\n  width: 1920\n  height: 1080"),
            ("color: red", "color: red\nscreen:\n  width: 1920\n  height: 1080"),
        ] {
            let text = change(old, "1920", "1080").unwrap().concat();
            assert_eq!(text, new);
            assert_eq!(parse(&text), Some((1920, 1080)));
        }
        assert_eq!(change("screen:\n  width: 1\n", "1920", "1080"), None);
        assert_eq!(change("screen: [1, 2]\n", "1920", "1080"), None);
    }
}
