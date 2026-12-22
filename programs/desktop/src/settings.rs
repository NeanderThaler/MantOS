//! The screen size chosen by the user, stored in /desktop.cfg.

use mantos_sdk as sdk;

use crate::label::Label;

/// The file system can only create short names, which should be in capitals. A
/// file copied from another system may have a long name in lower case.
const PATHS: [&str; 2] = ["/DESKTOP.CFG", "/desktop.cfg"];

fn parse(text: &str) -> Option<(u32, u32)> {
    let value = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "resolution").then_some(value)
    })?;
    let (width, height) = value.split_once('x')?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

/// Returns the saved width and height.
pub fn load() -> Option<(u32, u32)> {
    let mut text = [0; 512];
    let length = PATHS.iter().find_map(|path| sdk::read_file_range(path, 0, &mut text))?;
    parse(core::str::from_utf8(&text[..length]).ok()?)
}

pub fn save((width, height): (u32, u32)) -> bool {
    let text = Label::new(format_args!("resolution={width}x{height}\n"));
    sdk::write_file(PATHS[0], text.as_str().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_resolution_and_ignores_the_rest() {
        assert_eq!(parse("resolution=1280x720\n"), Some((1280, 720)));
        assert_eq!(parse("# size\r\ncolor=1\r\n resolution = 1920 x 1080 \r\n"), Some((1920, 1080)));
        for text in ["", "resolution", "resolution=", "resolution=big", "resolution=1x", "x=1x2"] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
