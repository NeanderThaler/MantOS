//! The command `settings`: shows and changes what is in `/MantOS/conf`.

use core::fmt::{self, Write};

use mantos_sdk as sdk;
use mantos_settings::{self as settings, Applies, Change, Kind, Setting, System, SETTINGS};

const USAGE: &str = "Usage: settings [list [START]]\n       settings info NAME\n       settings get NAME\n       settings set NAME VALUE [NAME VALUE]...\n       settings reset NAME...\nPut quotes around a value with spaces. In a list, put commas between the items.\n";
/// A name and a value for each setting that a file can have, and the command.
const MAX_WORDS: usize = 25;

struct Output;

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        sdk::write_str(text);
        Ok(())
    }
}

struct Errors;

impl Write for Errors {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        sdk::write_error(text.as_bytes());
        Ok(())
    }
}

/// Splits at spaces outside of quotes, which may only be around a whole word.
fn split(text: &str) -> Option<([&str; MAX_WORDS], usize)> {
    let mut words = [""; MAX_WORDS];
    let mut count = 0;
    let mut rest = text.trim_ascii_start();
    while !rest.is_empty() {
        let quote = rest.as_bytes()[0];
        let (word, after) = if matches!(quote, b'"' | b'\'') {
            let end = rest.bytes().skip(1).position(|byte| byte == quote)? + 1;
            (&rest[1..end], &rest[end + 1..])
        } else {
            let end = rest.bytes().position(|byte| byte.is_ascii_whitespace());
            rest.split_at(end.unwrap_or(rest.len()))
        };
        if !after.is_empty() && !after.as_bytes()[0].is_ascii_whitespace() {
            return None;
        }
        *words.get_mut(count)? = word;
        count += 1;
        rest = after.trim_ascii_start();
    }
    Some((words, count))
}

fn fail(message: fmt::Arguments) -> i32 {
    let _ = writeln!(Errors, "settings: {message}");
    1
}

/// Writes `name = value` and where the value comes from.
fn show(setting: &'static Setting) -> i32 {
    let _ = write!(Output, "{} = ", setting.name);
    match settings::read(&System, setting, &mut Output) {
        Ok(set) => {
            let _ = match (setting.kind, set) {
                (Kind::Secret, true) => writeln!(Output, "(secret)"),
                (_, true) => writeln!(Output),
                (_, false) if setting.default.is_empty() => writeln!(Output, "(not set)"),
                (_, false) => writeln!(Output, "{} (default)", setting.default),
            };
            0
        }
        Err(error) => {
            let _ = writeln!(Output, "?");
            fail(format_args!("{error}"))
        }
    }
}

fn list(start: &str) -> i32 {
    let mut status = 0;
    let mut found = false;
    for setting in SETTINGS.iter().filter(|setting| setting.name.starts_with(start)) {
        found = true;
        status |= show(setting);
    }
    if found { status } else { fail(format_args!("no setting starts with {start}")) }
}

fn info(setting: &'static Setting) -> i32 {
    let status = show(setting);
    let _ = writeln!(Output, "{}", setting.text);
    let _ = match setting.kind {
        Kind::Choice(values) => {
            let _ = write!(Output, "Values:");
            values.iter().for_each(|value| {
                let _ = write!(Output, " {value}");
            });
            writeln!(Output)
        }
        Kind::Number { min, max } => writeln!(Output, "Values: {min} to {max}"),
        _ => Ok(()),
    };
    if !setting.default.is_empty() {
        let _ = writeln!(Output, "Default: {}", setting.default);
    }
    let _ = writeln!(Output, "Applies {}", setting.applies.text());
    status
}

/// Only the value, for pipes.
fn get(setting: &'static Setting) -> i32 {
    if setting.kind == Kind::Secret {
        return fail(format_args!("{}", settings::Error::Secret(setting)));
    }
    match settings::read(&System, setting, &mut Output) {
        Ok(set) => {
            let _ = writeln!(Output, "{}", if set { "" } else { setting.default });
            0
        }
        Err(error) => fail(format_args!("{error}")),
    }
}

fn change(changes: &[Change]) -> i32 {
    if let Err(error) = settings::change(&mut System, changes) {
        return fail(format_args!("{error}"));
    }
    // All of them are in one file, and so apply at the same time.
    let Some(setting) = changes.first().and_then(|(name, _)| settings::find(name)) else {
        return 0;
    };
    if setting.applies == Applies::Layout && sdk::reload_layout().is_none() {
        return fail(format_args!("saved, but the keyboard layout could not be loaded"));
    }
    let _ = writeln!(Output, "Saved. This applies {}.", setting.applies.text());
    0
}

pub fn run(argument: &[u8]) -> i32 {
    let words = core::str::from_utf8(argument).ok().and_then(split);
    let Some((words, count)) = words else {
        sdk::write_error(USAGE.as_bytes());
        return 1;
    };
    let one = |command: fn(&'static Setting) -> i32, name: &str| match settings::find(name) {
        Some(setting) => command(setting),
        None => fail(format_args!("{}", settings::Error::Unknown(name))),
    };
    let mut changes: [Change; MAX_WORDS] = [("", None); MAX_WORDS];
    match &words[..count] {
        [] | ["list"] => list(""),
        ["list", start] => list(start),
        ["info", name] => one(info, name),
        ["get", name] => one(get, name),
        ["set", pairs @ ..] if !pairs.is_empty() && pairs.len() % 2 == 0 => {
            for (change, pair) in changes.iter_mut().zip(pairs.chunks_exact(2)) {
                *change = (pair[0], Some(pair[1]));
            }
            change(&changes[..pairs.len() / 2])
        }
        ["reset", names @ ..] if !names.is_empty() => {
            for (change, name) in changes.iter_mut().zip(names) {
                *change = (name, None);
            }
            change(&changes[..names.len()])
        }
        _ => {
            sdk::write_error(USAGE.as_bytes());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_quotes() {
        let words = |text| split(text).map(|(words, count)| words[..count].to_vec());
        assert_eq!(words(" set  a 'b c'  \"\" "), Some(std::vec!["set", "a", "b c", ""]));
        assert_eq!(words("set a \"it's ä\""), Some(std::vec!["set", "a", "it's ä"]));
        assert_eq!(words(""), Some(std::vec![]));
        for wrong in ["'a", "'a'b", "set 'a''b'"] {
            assert_eq!(words(wrong), None, "{wrong}");
        }
        assert!(split(&"a ".repeat(MAX_WORDS)).is_some());
        assert!(split(&"a ".repeat(MAX_WORDS + 1)).is_none());
    }
}
