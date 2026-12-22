//! The small, allocation-free YAML subset used by MantOS settings.

const NONE: usize = usize::MAX;
const MAX_DEPTH: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error { pub line: usize }

#[derive(Clone, Copy)]
struct Scalar<'a> { text: &'a str, quote: u8 }
#[derive(Clone, Copy)]
struct Line<'a> { text: &'a str, indent: usize, number: usize, parent: usize, item: bool, bad: bool }
#[derive(Clone, Copy)]
struct Parent { number: usize, indent: usize }
#[derive(Clone)]
struct Lines<'a> {
    source: &'a str, rest: &'a str, number: usize, first: bool,
    stack: [Parent; MAX_DEPTH], depth: usize,
}
impl<'a> Lines<'a> {
    fn new(source: &'a str) -> Self {
        Self { source, rest: source, number: 0, first: true,
            stack: [Parent { number: NONE, indent: 0 }; MAX_DEPTH], depth: 0 }
    }
    fn peek(&self) -> Option<Line<'a>> { self.clone().next() }
    fn next(&mut self) -> Option<Line<'a>> {
        while !self.rest.is_empty() {
            let end = self.rest.find('\n').unwrap_or(self.rest.len());
            let used = if end < self.rest.len() { end + 1 } else { end };
            let raw = &self.rest[..end];
            self.rest = &self.rest[used..];
            self.number += 1;
            let text = raw.strip_suffix('\r').unwrap_or(raw);
            let indent = text.bytes().take_while(|byte| *byte == b' ').count();
            let body = text[indent..].trim_end();
            let bad = text.as_bytes().get(indent) == Some(&b'\t');
            if !bad && (body.is_empty() || body.starts_with('#')) { continue; }
            if bad { return Some(Line { text: body, indent, number: self.number, parent: NONE, item: false, bad }); }
            if self.first {
                self.first = false;
                if indent == 0 && marker(body) { continue; }
            }
            let is_item = item(body).is_some();
            if is_item {
                while self.depth > 0 && self.stack[self.depth - 1].indent > indent { self.depth -= 1; }
            } else {
                while self.depth > 0 && self.stack[self.depth - 1].indent >= indent { self.depth -= 1; }
            }
            let parent = if self.depth == 0 { NONE } else { self.stack[self.depth - 1].number };
            let line = Line { text: body, indent, number: self.number, parent, item: is_item, bad };
            if !is_item && container(body) && self.depth < self.stack.len() {
                self.stack[self.depth] = Parent { number: self.number, indent };
                self.depth += 1;
            }
            return Some(line);
        }
        None
    }
}

fn mapping(text: &str) -> Option<(&str, &str)> {
    let colon = text.char_indices().find_map(|(index, character)|
        (character == ':' && text.as_bytes().get(index + 1).map_or(true, |byte| *byte == b' ')).then_some(index))?;
    if text[..colon].contains(" #") { return None; }
    let key = text[..colon].trim();
    (!key.is_empty() && !key.starts_with(['\'', '"', '[', '{', '&', '*', '!', '|', '>']))
        .then_some((key, text[colon + 1..].trim_start()))
}
fn item(text: &str) -> Option<&str> { (text == "-" || text.starts_with("- ")).then_some(text[1..].trim_start()) }
fn marker(text: &str) -> bool {
    text == "---" || text.strip_prefix("---").map_or(false, |rest| rest.starts_with(' ') && rest.trim_start().starts_with('#'))
}
fn scalar(raw: &str) -> Result<Scalar<'_>, ()> {
    if raw.is_empty() || raw.starts_with('#') { return Ok(Scalar { text: "", quote: 0 }); }
    if raw.starts_with(['[', '{', '&', '*', '!', '|', '>']) { return Err(()); }
    if !raw.starts_with(['\'', '"']) {
        let end = raw.find(" #").unwrap_or(raw.len()); let value = raw[..end].trim_end();
        if value.is_empty() || value.starts_with('#') { return Ok(Scalar { text: "", quote: 0 }); }
        if value.starts_with(['[', '{', '&', '*', '!', '|', '>']) || value == "-" || value.starts_with("- ") { return Err(()); }
        if value.char_indices().any(|(index, character)| character == ':' &&
            value.as_bytes().get(index + 1).map_or(true, |byte| *byte == b' ')) { return Err(()); }
        return Ok(Scalar { text: value, quote: 0 });
    }
    let quote = raw.as_bytes()[0]; let mut index = 1;
    while index < raw.len() {
        let byte = raw.as_bytes()[index];
        if quote == b'"' && byte == b'\\' {
            if !matches!(raw.as_bytes().get(index + 1), Some(b'"' | b'\\')) { return Err(()); } index += 2;
        } else if byte == quote {
            if quote == b'\'' && raw.as_bytes().get(index + 1) == Some(&b'\'') { index += 2; continue; }
            let rest = &raw[index + 1..];
            if !rest.is_empty() && !(rest.starts_with(' ') && rest.trim_start().starts_with('#')) { return Err(()); }
            return Ok(Scalar { text: &raw[1..index], quote });
        } else { index += 1; }
    }
    Err(())
}
fn container(text: &str) -> bool {
    mapping(text).and_then(|(_, raw)| scalar(raw).ok()).map_or(false, |value|
        value.quote == 0 && value.text.is_empty())
}
fn error(line: &Line<'_>) -> Error { Error { line: line.number } }
fn duplicate(source: &str, line: &Line<'_>, key: &str) -> bool {
    let mut lines = Lines::new(source);
    while let Some(old) = lines.next() {
        if old.number == line.number { break; }
        if !old.item && old.parent == line.parent &&
            mapping(old.text).map_or(false, |(name, _)| name == key) { return true; }
    }
    false
}

fn parse_list(lines: &mut Lines<'_>, indent: usize) -> Result<(), Error> {
    while let Some(line) = lines.peek() {
        if line.indent < indent { break; } if line.indent > indent { return Err(error(&line)); }
        let Some(raw) = item(line.text) else { break; }; if raw.is_empty() || raw.starts_with('#') { return Err(error(&line)); }
        scalar(raw).map_err(|_| error(&line))?; lines.next();
    }
    Ok(())
}
fn parse_map(lines: &mut Lines<'_>, indent: usize, depth: usize) -> Result<(), Error> {
    let Some(first) = lines.peek() else { return Ok(()); }; if depth > MAX_DEPTH { return Err(error(&first)); }
    while let Some(line) = lines.peek() {
        if line.indent < indent { break; } if line.indent > indent || line.item { return Err(error(&line)); }
        let Some((key, raw)) = mapping(line.text) else { return Err(error(&line)); }; if duplicate(lines.source, &line, key) { return Err(error(&line)); }
        let value = scalar(raw).map_err(|_| error(&line))?; lines.next();
        if value.quote == 0 && value.text.is_empty() {
            if let Some(next) = lines.peek() {
                if next.indent > indent {
                    if next.item { parse_list(lines, next.indent)?; }
                    else if mapping(next.text).is_some() { parse_map(lines, next.indent, depth + 1)?; }
                    else { return Err(error(&next)); }
                } else if next.indent == indent && next.item { parse_list(lines, indent)?; }
            }
        }
    }
    Ok(())
}

pub struct Document<'a> { source: &'a str }
impl<'a> Document<'a> {
    pub fn parse(text: &'a str) -> Result<Self, Error> {
        let document = Self { source: text }; let mut scan = Lines::new(text);
        while let Some(line) = scan.next() { if line.bad { return Err(error(&line)); } }
        let mut lines = Lines::new(text); let Some(first) = lines.peek() else { return Ok(document); };
        if first.indent != 0 { return Err(error(&first)); }
        parse_map(&mut lines, 0, 1)?; if let Some(line) = lines.peek() { return Err(error(&line)); }
        Ok(document)
    }
    fn lines(&self) -> Lines<'a> { Lines::new(self.source) }
    fn entry(&self, parent: usize, key: &str) -> Option<Line<'a>> {
        let mut lines = self.lines(); while let Some(line) = lines.next() {
            if !line.item && line.parent == parent && mapping(line.text).map_or(false, |(name, _)| name == key) { return Some(line); }
        }
        None
    }
    fn path_entry(&self, path: &str) -> Option<Line<'a>> {
        let (mut parent, mut found, mut depth) = (NONE, None, 0);
        for key in path.split('.') {
            if key.is_empty() || depth == MAX_DEPTH { return None; }
            let line = self.entry(parent, key)?; parent = line.number; found = Some(line); depth += 1;
        }
        found
    }
    pub fn check_names(&self, allowed: &[&str]) -> Result<(), usize> {
        let mut lines = self.lines(); while let Some(line) = lines.next() {
            if line.item || line.parent != NONE { return Err(line.number); }
            let Some((name, _)) = mapping(line.text) else { return Err(line.number); }; if !allowed.contains(&name) { return Err(line.number); }
        }
        Ok(())
    }
    pub fn is_empty(&self) -> bool { self.lines().next().is_none() }
    pub fn check_root(&self, allowed: &[&str]) -> Result<(), usize> {
        let mut lines = self.lines(); while let Some(line) = lines.next() {
            if line.item || line.parent != NONE { continue; }
            let Some((name, _)) = mapping(line.text) else { return Err(line.number); }; if !allowed.contains(&name) { return Err(line.number); }
        }
        Ok(())
    }
    pub fn is_list(&self, path: &str) -> Option<bool> {
        let line = self.path_entry(path)?; let (_, raw) = mapping(line.text)?; let value = scalar(raw).ok()?;
        if value.quote != 0 || !value.text.is_empty() { return Some(false); }
        let mut lines = self.lines(); while let Some(old) = lines.next() { if old.item && old.parent == line.number { return Some(true); } }
        Some(false)
    }
    pub fn line(&self, path: &str) -> Option<usize> { Some(self.path_entry(path)?.number) }
    pub fn get<'b>(&self, path: &str, output: &'b mut [u8]) -> Option<&'b str> {
        let line = self.path_entry(path)?; let (_, raw) = mapping(line.text)?;
        decode(scalar(raw).ok()?, output)
    }
    pub fn items(&self, path: &str) -> Items<'_, 'a> {
        Items { _document: self, parent: self.path_entry(path).map(|line| line.number), lines: self.lines(), error: None }
    }
}

fn decode<'b>(value: Scalar<'_>, output: &'b mut [u8]) -> Option<&'b str> {
    if value.quote == 0 {
        if value.text.len() > output.len() { return None; }
        output[..value.text.len()].copy_from_slice(value.text.as_bytes());
        return core::str::from_utf8(&output[..value.text.len()]).ok();
    }
    let (mut source, mut written) = (0, 0);
    while source < value.text.len() {
        let bytes = value.text.as_bytes();
        let byte = bytes[source];
        let doubled = value.quote == b'\'' && byte == b'\'' && bytes.get(source + 1) == Some(&b'\'');
        let slash = value.quote == b'"' && byte == b'\\';
        if written == output.len() { return None; }
        output[written] = if slash { bytes[source + 1] } else { byte };
        written += 1;
        source += if doubled || slash { 2 } else { 1 };
    }
    core::str::from_utf8(&output[..written]).ok()
}

pub struct Items<'a, 'b> {
    _document: &'b Document<'a>, parent: Option<usize>, lines: Lines<'a>, error: Option<Error>,
}
impl Items<'_, '_> {
    pub fn next<'b>(&mut self, output: &'b mut [u8]) -> Option<&'b str> {
        let parent = self.parent?;
        while let Some(line) = self.lines.next() {
            if line.item && line.parent == parent {
                let Some(raw) = item(line.text) else {
                    self.error = Some(error(&line));
                    return None;
                };
                let value = match scalar(raw) {
                    Ok(value) => value,
                    Err(()) => {
                        self.error = Some(error(&line));
                        return None;
                    }
                };
                return match decode(value, output) {
                    Some(text) => Some(text),
                    None => {
                        self.error = Some(error(&line));
                        None
                    }
                };
            }
        }
        None
    }

    pub fn error(&self) -> Option<Error> { self.error }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::borrow::ToOwned;
    use std::string::String;

    fn get(text: &str, path: &str) -> Option<String> {
        let document = Document::parse(text).unwrap();
        let mut output = [0; 256];
        document.get(path, &mut output).map(str::to_owned)
    }

    #[test]
    fn accepted_yaml_subset() {
        let text = "---\r\nscreen:\r\n  width: 1920 # pixels\r\n  height: '1080'\r\nprograms:\r\n- /bin/status\r\n- \"/bin/webserver\"\r\nother: 'it''s'\r\n";
        assert_eq!(get(text, "screen.width"), Some("1920".into()));
        assert_eq!(get(text, "screen.height"), Some("1080".into()));
        assert_eq!(get(text, "other"), Some("it's".into()));
        let document = Document::parse(text).unwrap();
        let mut items = document.items("programs");
        let mut output = [0; 64];
        assert_eq!(items.next(&mut output), Some("/bin/status"));
        assert_eq!(items.next(&mut output), Some("/bin/webserver"));
        assert_eq!(items.next(&mut output), None);
    }

    #[test]
    fn nested_mappings_and_duplicate_names() {
        let text = "a:\n  b:\n    c: 1\n  d: 2\na2:\n  b: 3\n";
        assert_eq!(get(text, "a.b.c"), Some("1".into()));
        assert_eq!(get(text, "a.d"), Some("2".into()));
        assert_eq!(get(text, "a2.b"), Some("3".into()));
        assert_eq!(Document::parse("a:\n  b: 1\n  b: 2\n").err().unwrap().line, 3);
        assert!(Document::parse("a:\n  b:\n    c:\n      d: 1\n").is_err());
    }

    #[test]
    fn rejected_yaml_has_a_line() {
        for text in [
            "a: 1\na: 2\n", "a:\n\t- b\n", "a: [b]\n", "a: &x b\n",
            "a: |\n  b\n", "---\n---\n", "- a\n", "a:\n  - b: c\n",
            "a: \"bad\\n\"\n", "  ---\n", "a: 1\n---\n",
        ] {
            assert!(Document::parse(text).is_err(), "{text}");
        }
        assert_eq!(Document::parse("# comment\na: [bad]\n").err().unwrap().line, 2);
    }
    #[test]
    fn accepts_more_than_128_non_comment_lines() {
        let mut text = String::new();
        for index in 0..160 {
            text.push_str(&std::format!("key{index}: value{index}\n"));
        }
        let document = Document::parse(&text).unwrap();
        assert_eq!(document.line("key159"), Some(160));
        let mut output = [0; 32];
        assert_eq!(document.get("key159", &mut output), Some("value159"));
    }

    #[test]
    fn startup_file_with_32_programs() {
        let mut text = String::from("programs:\n");
        for index in 0..32 {
            text.push_str(&std::format!(
                "  - /bin/program{index:02} {}\n", "x".repeat(100)
            ));
        }
        assert!(text.len() <= 4096);
        let document = Document::parse(&text).unwrap();
        assert!(document.check_root(&["programs"]).is_ok());
        assert_eq!(document.is_list("programs"), Some(true));
        let mut items = document.items("programs");
        let mut output = [0; 256];
        let mut count = 0;
        while items.next(&mut output).is_some() { count += 1; }
        assert_eq!(count, 32);
    }

}
