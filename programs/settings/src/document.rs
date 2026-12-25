//! A settings document whose scalar values and module lists can change without
//! rewriting comments or unrelated content.

use core::fmt;

use mantos_core::yaml::{self, Value};

/// The kernel reads settings files up to this size.
pub const CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct Document {
    /// One extra byte makes an oversized input detectable.
    bytes: [u8; CAPACITY + 1],
    length: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditError {
    Line(usize),
    Full,
    /// No supported quoting can hold this value.
    Quotes,
}

impl EditError {
    pub fn at<'a>(self, path: &'static str) -> crate::Error<'a> {
        match self {
            Self::Line(line) => crate::Error::Damaged(path, line),
            Self::Full => crate::Error::TooLong(path),
            Self::Quotes => crate::Error::Conflict(path),
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Write for Document {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text).map_err(|_| fmt::Error)
    }
}

/// Positions of one name in the original text.
#[derive(Default)]
struct Found {
    /// Start of the line and end of the name.
    name: Option<(usize, usize)>,
    /// Value including its quotes, if it has one.
    value: Option<(usize, usize)>,
    /// Start of the parent line and position of its first child.
    parent: Option<usize>,
    child: Option<usize>,
}

#[derive(Clone, Copy, Default)]
struct SourceLine {
    indent: usize,
    comment: Option<(usize, usize)>,
    terminated: bool,
    crlf: bool,
}

#[derive(Default)]
struct ListLocation {
    header: Option<SourceLine>,
    first_item: Option<SourceLine>,
    item_count: usize,
}

fn position(text: &str, part: &str) -> Option<usize> {
    let offset = (part.as_ptr() as usize).checked_sub(text.as_ptr() as usize)?;
    (offset + part.len() <= text.len()).then_some(offset)
}

fn line_start(text: &str, at: usize) -> usize {
    text.as_bytes()[..at]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text.as_bytes()[at..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(text.len(), |end| at + end + 1)
}

fn source_line(text: &str, start: usize) -> SourceLine {
    let end = line_end(text, start);
    let terminated = end > start && text.as_bytes()[end - 1] == b'\n';
    let crlf = terminated && end > start + 1 && text.as_bytes()[end - 2] == b'\r';
    let content_end = end - usize::from(terminated) - usize::from(terminated && crlf);
    let indent = text.as_bytes()[start..content_end]
        .iter()
        .take_while(|byte| **byte == b' ')
        .count();
    let mut quote = None;
    let mut comment = None;
    for (offset, byte) in text.as_bytes()[start..content_end]
        .iter()
        .copied()
        .enumerate()
    {
        match (quote, byte) {
            (Some(current), byte) if current == byte => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'#')
                if offset == 0 || matches!(text.as_bytes()[start + offset - 1], b' ' | b'\t') =>
            {
                comment = Some((start + offset, content_end));
                break;
            }
            _ => {}
        }
    }
    SourceLine {
        indent,
        comment,
        terminated,
        crlf,
    }
}

fn list_header(text: &str, start: usize, name: &str) -> bool {
    let end = line_end(text, start);
    let line = text[start..end].trim_end_matches(['\r', '\n']);
    if line.starts_with(' ') {
        return false;
    }
    let Some(rest) = line
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(':'))
    else {
        return false;
    };
    rest.is_empty() || rest.starts_with(' ')
}

fn list_item(text: &str, start: usize) -> bool {
    let end = line_end(text, start);
    let line = text[start..end].trim_start_matches(' ');
    line.strip_prefix('-')
        .is_some_and(|rest| rest.starts_with(' '))
}

fn locate_list(text: &str, kind: crate::lists::ListKind) -> Result<ListLocation, usize> {
    crate::lists::validate_list(kind, text).map_err(|error| error.line)?;
    let name = kind.yaml_name();
    let wanted = [name];
    let mut location = ListLocation::default();
    yaml::read(text, &mut |path, value| {
        if path == wanted && matches!(value, Value::Item(_)) {
            location.item_count += 1;
        }
        true
    })?;
    let mut offset = 0;
    let mut number = 1;
    while offset < text.len() {
        let end = line_end(text, offset);
        let line = source_line(text, offset);
        if list_header(text, offset, name) {
            if location.header.is_some() {
                return Err(number);
            }
            location.header = Some(line);
        } else if list_item(text, offset) {
            if location.first_item.is_none() {
                location.first_item = Some(line);
            }
        }
        offset = end;
        number += 1;
    }
    Ok(location)
}

fn indent(text: &str, line: usize) -> usize {
    text.as_bytes()[line..]
        .iter()
        .take_while(|byte| **byte == b' ')
        .count()
}

fn locate(text: &str, wanted: &[&str]) -> Result<Found, EditError> {
    if wanted.is_empty() {
        return Err(EditError::Line(0));
    }
    let mut found = Found::default();
    let mut twice = false;
    yaml::read(text, &mut |path, value| {
        let start = |level: usize| position(text, path[level]);
        if wanted.len() == 2
            && path.first().is_some_and(|name| *name == wanted[0])
            && found.parent.is_none()
        {
            found.parent = start(0).map(|at| line_start(text, at));
            found.child = path.get(1).and_then(|name| position(text, name));
        }
        if path != wanted {
            return true;
        }
        let Some(name) = path.last().and_then(|_| start(path.len() - 1)) else {
            return true;
        };
        let line = line_start(text, name);
        twice = found.name.is_some_and(|(other, _)| other != line);
        found.name = Some((line, name + path[path.len() - 1].len()));
        if let Value::Text(value) = value {
            found.value = position(text, value).filter(|at| *at > name).map(|at| {
                let quote = text.as_bytes()[at - 1];
                let quoted = usize::from(matches!(quote, b'"' | b'\''));
                (at - quoted, at + value.len() + quoted)
            });
        }
        !twice
    })
    .map_err(EditError::Line)?;
    Ok(found)
}

/// Whether the small YAML reader accepts this value with the given quotes.
fn fits(value: &str, quote: &str) -> bool {
    let mut line = Document::new();
    let mut same = false;
    for part in ["a: ", quote, value, quote] {
        if line.push(part).is_err() {
            return false;
        }
    }
    yaml::read(line.text(), &mut |_, read| {
        same = read == Value::Text(value);
        true
    })
    .is_ok()
        && same
}

impl Document {
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY + 1],
            length: 0,
        }
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    pub(crate) fn space(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    pub(crate) fn set_length(&mut self, length: usize) -> bool {
        self.length = length;
        core::str::from_utf8(&self.bytes[..length]).is_ok()
    }

    fn push(&mut self, text: &str) -> Result<(), EditError> {
        let end = self.length + text.len();
        if end > CAPACITY {
            return Err(EditError::Full);
        }
        self.bytes[self.length..end].copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }

    fn push_value(&mut self, value: &str) -> Result<(), EditError> {
        let quote = ["", "'", "\""].into_iter().find(|quote| fits(value, quote));
        let quote = quote.ok_or(EditError::Quotes)?;
        self.push(quote)?;
        self.push(value)?;
        self.push(quote)
    }

    fn begin_line(&mut self, indent: usize, newline: &str) -> Result<(), EditError> {
        if self.length > 0 && self.bytes[self.length - 1] != b'\n' {
            self.push(newline)?;
        }
        (0..indent).try_for_each(|_| self.push(" "))
    }

    /// Writes the value of a scalar setting. `Ok(false)` means it is absent.
    pub(crate) fn value(
        &self,
        wanted: &[&str],
        output: &mut dyn fmt::Write,
    ) -> Result<bool, usize> {
        let mut found = false;
        let mut twice = false;
        yaml::read(self.text(), &mut |path, value| {
            if path == wanted {
                twice |= found;
                if let Value::Text(text) = value {
                    found = true;
                    let _ = output.write_str(text);
                }
            }
            !twice
        })?;
        Ok(found)
    }

    pub(crate) fn contains(&self, path: &[&str]) -> bool {
        locate(self.text(), path).is_ok_and(|found| found.name.is_some())
    }

    /// Writes a canonical list, or reports that it is absent.
    pub(crate) fn list(
        &self,
        kind: crate::lists::ListKind,
        output: &mut dyn fmt::Write,
    ) -> Result<bool, usize> {
        let location = locate_list(self.text(), kind)?;
        if location.header.is_none() {
            return Ok(false);
        }
        let _ = output.write_str("[");
        let name = kind.yaml_name();
        let wanted = [name];
        let mut index = 0;
        yaml::read(self.text(), &mut |path, value| {
            if path == wanted {
                if let Value::Item(item) = value {
                    if index != 0 {
                        let _ = output.write_str(", ");
                    }
                    let _ = output.write_str(item);
                    index += 1;
                }
            }
            true
        })?;
        let _ = output.write_str("]");
        Ok(true)
    }

    fn push_list_item(
        &mut self,
        text: &str,
        old: Option<SourceLine>,
        value: &str,
        default_indent: usize,
        newline: &str,
    ) -> Result<(), EditError> {
        let indent = old.map_or(default_indent, |line| line.indent);
        self.begin_line(indent, newline)?;
        self.push("- ")?;
        self.push_value(value)?;
        if let Some((start, end)) = old.and_then(|line| line.comment) {
            self.push(" ")?;
            self.push(text[start..end].trim_end_matches(['\r', '\n']))?;
        }
        if let Some(old) = old {
            if old.terminated {
                self.push(if old.crlf { "\r\n" } else { "\n" })?;
            }
        } else {
            self.push(newline)?;
        }
        Ok(())
    }

    fn push_list_comment(
        &mut self,
        text: &str,
        line: SourceLine,
        newline: &str,
    ) -> Result<(), EditError> {
        let Some((start, end)) = line.comment else {
            return Ok(());
        };
        let comment = text[start..end].trim_end_matches(['\r', '\n']);
        if comment.is_empty() {
            return Ok(());
        }
        self.begin_line(line.indent, newline)?;
        self.push(comment)?;
        if line.terminated {
            self.push(if line.crlf { "\r\n" } else { "\n" })?;
        }
        Ok(())
    }

    /// Changes one complete list, or removes it with `None`.
    pub(crate) fn set_list(
        &mut self,
        kind: crate::lists::ListKind,
        requested: Option<&[&str]>,
    ) -> Result<(), EditError> {
        let location = locate_list(self.text(), kind).map_err(EditError::Line)?;
        let text = self.text();
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let name = kind.yaml_name();
        let Some(header) = location.header else {
            let Some(values) = requested else {
                return Ok(());
            };
            let mut new = Self::new();
            new.push(text)?;
            if !text.is_empty() && !text.ends_with('\n') {
                new.push(newline)?;
            }
            new.push(name)?;
            new.push(":")?;
            new.push(newline)?;
            for value in values {
                new.begin_line(2, newline)?;
                new.push("- ")?;
                new.push_value(value)?;
                new.push(newline)?;
            }
            *self = new;
            return Ok(());
        };

        let values = requested.unwrap_or(&[]);
        let reset = requested.is_none();
        let default_indent = location
            .first_item
            .map_or(header.indent + 2, |line| line.indent);
        let mut new = Self::new();
        let mut offset = 0;
        let mut old_index = 0;
        let mut header_seen = false;
        let mut inserted = false;
        while offset < text.len() {
            let end = line_end(text, offset);
            let line = source_line(text, offset);
            if list_header(text, offset, name) {
                header_seen = true;
                if reset {
                    new.push_list_comment(text, line, newline)?;
                } else {
                    new.push(name)?;
                    new.push(":")?;
                    if let Some((start, end)) = line.comment {
                        new.push(" ")?;
                        new.push(text[start..end].trim_end_matches(['\r', '\n']))?;
                    }
                    if line.terminated {
                        new.push(if line.crlf { "\r\n" } else { "\n" })?;
                    }
                }
            } else if list_item(text, offset) {
                if !reset && old_index < values.len() {
                    new.push_list_item(
                        text,
                        Some(line),
                        values[old_index],
                        default_indent,
                        newline,
                    )?;
                } else {
                    new.push_list_comment(text, line, newline)?;
                }
                old_index += 1;
            } else {
                if !reset
                    && header_seen
                    && !inserted
                    && old_index == location.item_count
                    && values.len() > old_index
                {
                    for value in &values[old_index..] {
                        new.push_list_item(text, None, value, default_indent, newline)?;
                    }
                    inserted = true;
                }
                new.push(&text[offset..end])?;
            }
            offset = end;
        }
        if !reset
            && header_seen
            && !inserted
            && old_index == location.item_count
            && values.len() > old_index
        {
            for value in &values[old_index..] {
                new.push_list_item(text, None, value, default_indent, newline)?;
            }
        }
        *self = new;
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Changes one scalar value, or removes it with `None`. The original is
    /// replaced only after the complete new document has been built.
    pub(crate) fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<(), EditError> {
        let mut new = Self::new();
        let text = self.text();
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let found = locate(text, path)?;
        match (found.name, value) {
            (None, None) => return Ok(()),
            (Some((line, name)), None) => {
                new.push(&text[..line])?;
                let end = line_end(text, line);
                let value_end = found.value.map(|(_, end)| end).unwrap_or(name);
                let comment = text[value_end..end]
                    .find('#')
                    .map(|at| &text[value_end + at..end]);
                if let Some(comment) = comment {
                    new.begin_line(indent(text, line), newline)?;
                    new.push(comment.trim_end_matches(['\r', '\n']))?;
                    new.push(newline)?;
                }
                new.push(&text[end..])?;
            }
            (Some((_, name)), Some(value)) => {
                let (start, end) = found.value.unwrap_or((name + 1, name + 1));
                new.push(&text[..start])?;
                if found.value.is_none() {
                    new.push(" ")?;
                }
                new.push_value(value)?;
                new.push(&text[end..])?;
            }
            (None, Some(value)) => {
                let name = path[path.len() - 1];
                let (at, depth) = match (found.parent, path.len()) {
                    (Some(parent), _) => {
                        let child = found.child.map(|child| child - line_start(text, child));
                        (
                            line_end(text, parent),
                            child.unwrap_or(indent(text, parent) + 2),
                        )
                    }
                    (None, 1) => (text.len(), 0),
                    (None, _) => (text.len(), 2),
                };
                new.push(&text[..at])?;
                if found.parent.is_none() && path.len() == 2 {
                    new.begin_line(0, newline)?;
                    new.push(path[0])?;
                    new.push(":")?;
                    new.push(newline)?;
                }
                new.begin_line(depth, newline)?;
                new.push(name)?;
                new.push(":")?;
                new.push(" ")?;
                new.push_value(value)?;
                new.push(newline)?;
                new.push(&text[at..])?;
            }
        }
        *self = new;
        Ok(())
    }
}
