//! The screen size chosen by the user, stored in `/MantOS/conf/desktop.yml`.

use mantos_sdk as sdk;
use sdk::yaml::{self, Value};

use crate::label::Label;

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

/// Fails if the file cannot be written, or has an error, because saving would lose
/// its content.
pub fn save((width, height): (u32, u32)) -> bool {
    let width = Label::new(format_args!("{width}"));
    let height = Label::new(format_args!("{height}"));
    let changes = [
        ("desktop.screen.width", Some(width.as_str())),
        ("desktop.screen.height", Some(height.as_str())),
    ];
    mantos_settings::change(&mut mantos_settings::System, &changes).is_ok()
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
    fn every_offered_size_can_be_saved() {
        for (width, height) in crate::scene::SIZES {
            for (name, value) in [("width", width), ("height", height)] {
                let name = std::format!("desktop.screen.{name}");
                let setting = mantos_settings::find(&name).unwrap();
                assert_eq!(setting.check(&std::format!("{value}")), Ok(()));
            }
        }
        assert_eq!(parse("screen:\n  width: 1920\n  height: 1080\n"), Some((1920, 1080)));
    }
}
