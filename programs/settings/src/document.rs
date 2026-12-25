//! The text of a settings file, in which single values change and the rest stays.

use core::fmt;

use mantos_core::yaml::{self, Value};

use crate::table::items;

/// The kernel does not read larger files.
pub const CAPACITY: usize = 4096;

#[derive(Clone)]
pub struct Document {
    /// One byte more, to notice files that are too long.
    bytes: [u8; CAPACITY + 1],
    length: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EditError {
    Line(usize),
    Full,
    /// No kind of quotes can hold this value.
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

/// Where a name is in the text. All numbers are positions in it.
#[derive(Default)]
struct Found {
    /// The start of the line with the name, and the end of the name.
    name: Option<(usize, usize)>,
    /// The value with its quotes. `None` if nothing follows the name.
    value: Option<(usize, usize)>,
    items: usize,
    /// The start of the line with the name above, and the first name below that.
    parent: Option<usize>,
    child: Option<usize>,
}

fn position(text: &str, part: &str) -> Option<usize> {
    let offset = (part.as_ptr() as usize).checked_sub(text.as_ptr() as usize)?;
    (offset + part.len() <= text.len()).then_some(offset)
}

fn line_start(text: &str, at: usize) -> usize {
    text.as_bytes()[..at].iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1)
}

/// The start of the next line.
fn line_end(text: &str, at: usize) -> usize {
    text.as_bytes()[at..].iter().position(|byte| *byte == b'\n').map_or(text.len(), |end| at + end + 1)
}

fn indent(text: &str, line: usize) -> usize {
    text.as_bytes()[line..].iter().take_while(|byte| **byte == b' ').count()
}

fn locate(text: &str, wanted: &[&str]) -> Result<Found, EditError> {
    let mut found = Found::default();
    let mut twice = false;
    yaml::read(text, &mut |path, value| {
        let start = |level: usize| position(text, path[level]);
        if wanted.len() == 2 && path[0] == wanted[0] && found.parent.is_none() {
            found.parent = start(0).map(|at| line_start(text, at));
            found.child = path.get(1).and_then(|name| position(text, name));
        }
        if path != wanted {
            return true;
        }
        let Some(name) = start(path.len() - 1) else { return true };
        let line = line_start(text, name);
        twice = found.name.is_some_and(|(other, _)| other != line);
        found.name = Some((line, name + path[path.len() - 1].len()));
        match value {
            Value::Item(_) => found.items += 1,
            Value::Text(value) => {
                found.value = position(text, value).filter(|at| *at > name).map(|at| {
                    let quote = text.as_bytes()[at - 1];
                    let quoted = usize::from(matches!(quote, b'"' | b'\''));
                    (at - quoted, at + value.len() + quoted)
                });
            }
        }
        !twice
    })
    .map_err(EditError::Line)?;
    Ok(found)
}

/// Whether the reader understands the value without quotes, or within these.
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
        Self { bytes: [0; CAPACITY + 1], length: 0 }
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    pub(crate) fn space(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    /// Returns `false` if the bytes are no text.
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

    /// Starts a line, also behind a last line without an end.
    fn begin_line(&mut self, indent: usize, newline: &str) -> Result<(), EditError> {
        if self.length > 0 && self.bytes[self.length - 1] != b'\n' {
            self.push(newline)?;
        }
        (0..indent).try_for_each(|_| self.push(" "))
    }

    pub(crate) fn value(
        &self,
        wanted: &[&str],
        output: &mut dyn fmt::Write,
    ) -> Result<bool, usize> {
        let mut found = false;
        yaml::read(self.text(), &mut |path, value| {
            if path == wanted {
                let (Value::Text(text) | Value::Item(text)) = value;
                let separator = if found { ", " } else { "" };
                found = true;
                let _ = output.write_str(separator).and_then(|()| output.write_str(text));
            }
            true
        })?;
        Ok(found)
    }

    pub(crate) fn contains(&self, path: &[&str]) -> bool {
        locate(self.text(), path).is_ok_and(|found| found.name.is_some())
    }

    /// Whether only comments and names without a value are left.
    pub(crate) fn is_unused(&self) -> bool {
        yaml::read(self.text(), &mut |_, value| value == Value::Text("")).is_ok()
    }

    /// Changes one value, or removes it with its name. Nothing changes on an error.
    pub(crate) fn set(
        &mut self,
        path: &[&str],
        list: bool,
        value: Option<&str>,
    ) -> Result<(), EditError> {
        let mut new = Self::new();
        let text = self.text();
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let found = locate(text, path)?;
        match (found.name, value) {
            (None, None) => return Ok(()),
            (Some((line, _)), None) => {
                new.push(&text[..line])?;
                new.push_items(text, line_end(text, line), found.items, None, newline)?;
            }
            (Some((line, _)), Some(value)) if list => {
                let next = line_end(text, line);
                new.push(&text[..next])?;
                let below = indent(text, line) + 2;
                new.push_items(text, next, found.items, Some((value, below)), newline)?;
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
                        (line_end(text, parent), child.unwrap_or(indent(text, parent) + 2))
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
                if list {
                    new.push(newline)?;
                    new.push_items(text, at, 0, Some((value, depth + 2)), newline)?;
                } else {
                    new.push(" ")?;
                    new.push_value(value)?;
                    new.push(newline)?;
                    new.push(&text[at..])?;
                }
            }
        }
        *self = new;
        Ok(())
    }

    /// Copies the text from the line `at` on, but with other items in the next `count`
    /// lines that hold one. Items that stay keep their lines. `new` has the items and
    /// the indent for the first ones of a list.
    fn push_items(
        &mut self,
        text: &str,
        mut at: usize,
        count: usize,
        new: Option<(&str, usize)>,
        newline: &str,
    ) -> Result<(), EditError> {
        let (value, mut depth) = new.unwrap_or(("", 0));
        let mut items = items(value);
        let mut left = count;
        while left > 0 && at < text.len() {
            let end = line_end(text, at);
            let line = &text[at..end];
            if !line.trim_ascii_start().starts_with('-') {
                self.push(line)?;
                at = end;
                continue;
            }
            depth = indent(text, at);
            left -= 1;
            if let Some(item) = items.next() {
                if item_of(line) == Some(item) {
                    self.push(line)?;
                } else {
                    self.push_item(item, depth, newline)?;
                }
            }
            at = end;
        }
        for item in items {
            self.push_item(item, depth, newline)?;
        }
        self.push(&text[at..])
    }

    fn push_item(&mut self, item: &str, depth: usize, newline: &str) -> Result<(), EditError> {
        self.begin_line(depth, newline)?;
        self.push("- ")?;
        self.push_value(item)?;
        self.push(newline)
    }
}

/// The item in a line like `  - 'text' # comment`.
fn item_of(line: &str) -> Option<&str> {
    let mut one = Document::new();
    one.push("a: ").ok()?;
    one.push(line.trim_ascii().strip_prefix("- ")?).ok()?;
    let mut range = None;
    yaml::read(one.text(), &mut |_, value| {
        if let Value::Text(value) = value {
            range = position(one.text(), value).map(|at| (at, value.len()));
        }
        true
    })
    .ok()?;
    let (at, length) = range?;
    let start = line.len() - line.trim_ascii_start().len() + 2;
    // Without the "a: ", which is not in the line.
    line.get(start + at - 3..start + at - 3 + length)
}
