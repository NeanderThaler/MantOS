//! The small part of YAML that the settings files use.
//!
//! These are names with values, lists of single values, up to three levels,
//! comments and quotes. Everything else is an error, so that nobody relies on
//! something that MantOS understands differently.
//!
//! The kernel uses this too. Slices like `text[1..]` and `trim()` would add large
//! Unicode tables to it.

pub const MAX_DEPTH: usize = 3;
const SPACE: [char; 2] = [' ', '\t'];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value<'a> {
    /// The value after a name. It is empty if nothing follows, also for an empty list.
    Text(&'a str),
    /// One value of a list.
    Item(&'a str),
}

/// Reads the text once and reports each value with the names that lead to it.
/// `entry` returns `false` for a name or value that it does not accept. An error is
/// the number of the line; then the values reported before must not be used.
///
/// The same name may come twice. YAML forbids it, but only `entry` knows whether it
/// matters.
pub fn read<'a>(
    text: &'a str,
    entry: &mut dyn FnMut(&[&'a str], Value<'a>) -> bool,
) -> Result<(), usize> {
    let mut names = [""; MAX_DEPTH];
    let mut indents = [0; MAX_DEPTH];
    let mut depth = 0;
    // The line of the last name, while neither a value, a list nor names followed.
    let mut open = None;
    let mut list_indent = None;

    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let content = line.trim_start_matches(' ');
        let indent = line.len() - content.len();
        let content = content.trim_end_matches(SPACE);
        let is_start = depth == 0 && indent == 0 && content == "---";
        if content.is_empty() || content.starts_with('#') || is_start {
            continue;
        }

        if let Some(rest) = content.strip_prefix('-') {
            let begins = open.is_some() && indent >= indents[depth - 1];
            let item = scalar(rest).filter(|_| rest.starts_with(' ')).ok_or(number)?;
            if !(begins || list_indent == Some(indent)) || item.missing {
                return Err(number);
            }
            open = None;
            list_indent = Some(indent);
            if !entry(&names[..depth], Value::Item(item.text)) {
                return Err(number);
            }
            continue;
        }

        let (name, rest) = content.split_once(':').ok_or(number)?;
        let known = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
        let separated = rest.is_empty() || rest.starts_with(' ');
        if name.is_empty() || !name.bytes().all(known) || !separated {
            return Err(number);
        }
        list_indent = None;
        if open.is_some() && indent > indents[depth - 1] {
            if depth == MAX_DEPTH {
                return Err(number);
            }
            depth += 1;
        } else {
            if let Some(line) = open {
                report_empty(&names[..depth], line, entry)?;
            }
            while depth > 1 && indents[depth - 1] > indent {
                depth -= 1;
            }
            depth = depth.max(1);
            if indents[depth - 1] != indent {
                return Err(number);
            }
        }
        names[depth - 1] = name;
        indents[depth - 1] = indent;

        let value = scalar(rest).ok_or(number)?;
        open = value.missing.then_some(number);
        if !value.missing && !entry(&names[..depth], Value::Text(value.text)) {
            return Err(number);
        }
    }
    match open {
        Some(line) => report_empty(&names[..depth], line, entry),
        None => Ok(()),
    }
}

fn report_empty<'a>(
    names: &[&'a str],
    line: usize,
    entry: &mut dyn FnMut(&[&'a str], Value<'a>) -> bool,
) -> Result<(), usize> {
    if entry(names, Value::Text("")) {
        Ok(())
    } else {
        Err(line)
    }
}

struct Scalar<'a> {
    text: &'a str,
    /// Nothing is there, not even empty quotes.
    missing: bool,
}

/// Much smaller than `str::find`.
fn find(text: &str, pair: &[u8; 2]) -> Option<usize> {
    text.as_bytes().windows(2).position(|bytes| bytes == pair)
}

/// Removes quotes and the comment. Quotes within quotes are not supported.
fn scalar(text: &str) -> Option<Scalar<'_>> {
    let text = text.trim_matches(SPACE);
    for quote in ['"', '\''] {
        if let Some(rest) = text.strip_prefix(quote) {
            let (value, rest) = rest.split_once(quote)?;
            let escaped = quote == '"' && value.contains('\\');
            let comment = rest.starts_with(' ') && rest.trim_start_matches(SPACE).starts_with('#');
            let valid = !escaped && (rest.is_empty() || comment);
            return valid.then_some(Scalar { text: value, missing: false });
        }
    }
    let value = match text.starts_with('#') {
        true => "",
        false => text.get(..find(text, b" #").unwrap_or(text.len()))?.trim_end_matches(SPACE),
    };
    // These have a meaning in YAML that is not supported here.
    let special = value.bytes().next().is_some_and(|first| b"[]{}&*!|>%@`,?".contains(&first))
        || value == "-"
        || value.starts_with("- ")
        || find(value, b": ").is_some()
        || value.ends_with(':');
    (!special).then_some(Scalar { text: value, missing: value.is_empty() })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::String;
    use std::vec::Vec;

    fn values(text: &str) -> Result<Vec<String>, usize> {
        let mut found = Vec::new();
        read(text, &mut |path, value| {
            found.push(match value {
                Value::Text(text) => std::format!("{}={text}", path.join(".")),
                Value::Item(text) => std::format!("{}+{text}", path.join(".")),
            });
            true
        })?;
        Ok(found)
    }

    #[test]
    fn values_lists_levels_quotes_and_comments_are_read() {
        let text = "---\r\n# all\r\nscreen:\r\n  width: 1920 # pixels\r\n\r\n  height: '1080'\r\n\
            programs:\r\n- /bin/status\r\n- \"/bin/web # server\"  # why\r\nurl: http://a/#b\r\n\
            a:\r\n   b:\r\n     c: 1\r\n     d:\r\n        - x\r\n   e: \"\"\r\nempty:\r\nlast:";
        assert_eq!(
            values(text).unwrap(),
            [
                "screen.width=1920",
                "screen.height=1080",
                "programs+/bin/status",
                "programs+/bin/web # server",
                "url=http://a/#b",
                "a.b.c=1",
                "a.b.d+x",
                "a.e=",
                "empty=",
                "last=",
            ]
        );
        assert_eq!(values(""), Ok(Vec::new()));
        assert_eq!(values("# nothing\n---\n"), Ok(Vec::new()));
    }

    #[test]
    fn everything_else_is_an_error_with_its_line() {
        for (text, line) in [
            ("a: 1\n\tb: 2\n", 2),
            ("a:\n\t- b\n", 2),
            ("a: [b]\n", 1),
            ("a: {b: c}\n", 1),
            ("a: &x b\n", 1),
            ("a: |\n  b\n", 1),
            ("a: 1\n---\nb: 2\n", 2),
            ("- a\n", 1),
            (" a: 1\n", 1),
            ("a: 1\n  b: 2\n", 2),
            ("a:\n  b: 1\n c: 2\n", 3),
            ("a:\n  - b\n  c: 1\n", 3),
            ("a:\n  - b\n - c\n", 3),
            ("a:\n  - b: c\n", 2),
            ("a:\n  - - b\n", 2),
            ("a:\n  -\n", 2),
            ("a: 1\n- b\n", 2),
            ("a:\n  b:\n    c:\n      d: 1\n", 4),
            ("a: \"b\\n\"\n", 1),
            ("a: 'it''s'\n", 1),
            ("a: \"b\n", 1),
            ("a: 'b' c\n", 1),
            ("a:1\n", 1),
            ("a b: 1\n", 1),
            ("text\n", 1),
        ] {
            assert_eq!(values(text), Err(line), "{text:?}");
        }
    }

    #[test]
    fn a_refused_value_is_an_error_in_its_line() {
        for (refused, line) in [("a", 1), ("b", 2), ("c", 4), ("d", 5)] {
            let result = read("a: 1\nb:\n# x\nc: 2\nd:", &mut |path, _| path[0] != refused);
            assert_eq!(result, Err(line), "{refused}");
        }
    }
}
