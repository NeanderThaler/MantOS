//! Screen settings in `/MantOS/conf/desktop.yml`.

use mantos_sdk as sdk;

const PATH: &str = "/MantOS/conf/desktop.yml";
const LEGACY: [&str; 2] = ["/DESKTOP.CFG", "/desktop.cfg"];
const CAPACITY: usize = 4096;

fn parse_legacy(text: &str) -> Option<(u32, u32)> {
    let value = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "resolution").then_some(value)
    })?;
    let (width, height) = value.split_once('x')?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

pub fn load() -> Option<(u32, u32)> {
    let mut text = [0; CAPACITY];
    if sdk::file_exists(PATH) {
        let length = sdk::read_file_range(PATH, 0, &mut text)?;
        let document = sdk::yaml::Document::parse(core::str::from_utf8(&text[..length]).ok()?).ok()?;
        let mut width = [0; 16];
        let mut height = [0; 16];
        return Some((
            document.get("screen.width", &mut width)?.parse().ok()?,
            document.get("screen.height", &mut height)?.parse().ok()?,
        ));
    }
    let length = LEGACY.iter().find_map(|path| sdk::read_file_range(path, 0, &mut text))?;
    parse_legacy(core::str::from_utf8(&text[..length]).ok()?)
}

fn put(output: &mut [u8], at: &mut usize, text: &str) -> Option<()> {
    let end = at.checked_add(text.len())?;
    if end > output.len() {
        return None;
    }
    output[*at..end].copy_from_slice(text.as_bytes());
    *at = end;
    Some(())
}

fn number(value: u32, output: &mut [u8]) -> Option<&str> {
    let mut digits = [0; 10];
    let mut at = digits.len();
    let mut value = value;
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    output[..digits.len() - at].copy_from_slice(&digits[at..]);
    core::str::from_utf8(&output[..digits.len() - at]).ok()
}

fn field(output: &mut [u8], at: &mut usize, name: &str, value: u32, indent: &str) -> Option<()> {
    put(output, at, indent)?;
    put(output, at, name)?;
    put(output, at, ": ")?;
    let mut digits = [0; 10];
    put(output, at, number(value, &mut digits)?)?;
    put(output, at, "\n")
}

fn value_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    if start == line.len() {
        return start;
    }
    if bytes[start] == b'\'' || bytes[start] == b'"' {
        let quote = bytes[start];
        let mut at = start + 1;
        while at < line.len() {
            if quote == b'"' && bytes[at] == b'\\' {
                at += 2;
            } else if bytes[at] == quote {
                if quote == b'\'' && bytes.get(at + 1) == Some(&b'\'') {
                    at += 2;
                } else {
                    return at + 1;
                }
            } else {
                at += 1;
            }
        }
    }
    line.find(" #").unwrap_or(line.len())
}

/// Copies all text and changes only the two screen values.
fn edit(text: &str, width: u32, height: u32, output: &mut [u8]) -> Option<usize> {
    if !text.is_empty() {
        sdk::yaml::Document::parse(text).ok()?;
    }
    let mut at = 0;
    let mut screen_indent = None;
    let mut screen_seen = false;
    let mut child_indent = 0;
    let mut have_width = false;
    let mut have_height = false;
    let mut inserted = false;
    let insert_fields = |output: &mut [u8], at: &mut usize, indent: &str,
                         width: u32, height: u32, have_width: bool, have_height: bool| {
        if *at > 0 && output[*at - 1] != b'\n' {
            put(output, at, "\n")?;
        }
        if !have_width {
            field(output, at, "width", width, indent)?;
        }
        if !have_height {
            field(output, at, "height", height, indent)?;
        }
        Some(())
    };
    if text.is_empty() {
        put(output, &mut at, "# MantOS desktop settings\n")?;
        put(output, &mut at, "screen:\n")?;
        insert_fields(output, &mut at, "  ", width, height, false, false)?;
        return Some(at);
    }
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        let indent = line.bytes().take_while(|byte| *byte == b' ').count();
        let body = &line[indent..];
        let trimmed = body.trim_end();
        let is_comment = trimmed.is_empty() || trimmed.starts_with('#');
        if let Some(parent) = screen_indent {
            if !is_comment && indent <= parent {
                if !inserted {
                    let spaces = "  ";
                    insert_fields(output, &mut at, spaces, width, height, have_width, have_height)?;
                    inserted = true;
                }
                screen_indent = None;
            }
        }
        if let Some((key, _)) = trimmed.split_once(':') {
            if key == "screen" && !is_comment && indent == 0 && !screen_seen {
                screen_seen = true;
                screen_indent = Some(indent);
                child_indent = indent + 2;
                have_width = false;
                have_height = false;
                inserted = false;
            } else if screen_indent.is_some() && !is_comment && indent == child_indent
                && (key == "width" || key == "height")
            {
                let is_width = key == "width";
                if is_width { have_width = true; } else { have_height = true; }
                let colon = trimmed.find(':')?;
                let start = colon + 1 + trimmed[colon + 1..].bytes().position(|byte| byte != b' ')?;
                let end = value_end(trimmed, start);
                put(output, &mut at, &line[..indent + start])?;
                let value = if is_width { width } else { height };
                let mut digits = [0; 10];
                put(output, &mut at, number(value, &mut digits)?)?;
                if end < trimmed.len() {
                    put(output, &mut at, &trimmed[end..])?;
                }
                if raw.ends_with("\r\n") {
                    put(output, &mut at, "\r\n")?;
                } else if raw.ends_with('\n') {
                    put(output, &mut at, "\n")?;
                }
                continue;
            }
        }
        put(output, &mut at, raw)?;
    }
    if let Some(parent) = screen_indent {
        let _ = parent;
        if !inserted {
            insert_fields(output, &mut at, "  ", width, height, have_width, have_height)?;
        }
    } else if !screen_seen {
        if !text.ends_with('\n') {
            put(output, &mut at, "\n")?;
        }
        put(output, &mut at, "screen:\n")?;
        insert_fields(output, &mut at, "  ", width, height, false, false)?;
    }
    Some(at)
}

pub fn save(size: (u32, u32)) -> bool {
    if !sdk::path_is_directory("/MantOS") && !sdk::make_directory("/MantOS") {
        return false;
    }
    if !sdk::path_is_directory("/MantOS/conf") && !sdk::make_directory("/MantOS/conf") {
        return false;
    }
    let mut input = [0; CAPACITY];
    let length = if sdk::file_exists(PATH) {
        let Some(length) = sdk::read_file_range(PATH, 0, &mut input) else { return false };
        length
    } else {
        0
    };
    let text = match core::str::from_utf8(&input[..length]) {
        Ok(text) => text,
        Err(_) => return false,
    };
    if !text.is_empty() && sdk::yaml::Document::parse(text).is_err() {
        return false;
    }
    let mut output = [0; CAPACITY];
    let Some(length) = edit(text, size.0, size.1, &mut output) else { return false };
    sdk::write_file(PATH, &output[..length])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_and_preserves_yaml() {
        assert_eq!(parse_legacy("resolution=1280x720\n"), Some((1280, 720)));
        let mut output = [0; CAPACITY];
        let length = edit("# keep\nscreen:\n  width: 1\n  height: 2\nother: yes\n", 1920, 1080, &mut output).unwrap();
        let text = core::str::from_utf8(&output[..length]).unwrap();
        assert!(text.contains("# keep"));
        assert!(text.contains("width: 1920"));
        assert!(text.contains("height: 1080"));
        assert!(text.contains("other: yes"));
        let length = edit("screen:\n  width: 1\nother: yes\n", 1920, 1080, &mut output).unwrap();
        let text = core::str::from_utf8(&output[..length]).unwrap();
        assert!(text.contains("height: 1080"));
        assert!(text.contains("other: yes"));
        let length = edit("screen:\r\n  width: 1\r\n  height: 2\r\n", 1920, 1080, &mut output).unwrap();
        let text = core::str::from_utf8(&output[..length]).unwrap();
        assert!(text.contains("width: 1920\r\n"));
        assert!(text.contains("height: 1080\r\n"));
    }
}
