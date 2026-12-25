//! Isolated msh-style dispatch for the settings command frontend.
//!
//! This module deliberately does not access a shell, SDK, mount, or disk. The
//! caller supplies the command line, `Files`, and an output sink. `None` means
//! that the line is not a settings command; `Some(success)` means it was handled.

use core::fmt;

use super::{command, Files};

const MAX_LINE: usize = 511;
const MAX_ARGUMENTS: usize = 128;
const MAX_TOKENS: usize = MAX_ARGUMENTS + 1;
const BUFFER_CAPACITY: usize = 512;

struct Arguments {
    ranges: [(usize, usize); MAX_TOKENS],
    len: usize,
}

fn whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r')
}

fn operator(byte: u8) -> bool {
    matches!(byte, b'|' | b'<' | b'>')
}

fn push(buffer: &mut [u8], used: &mut usize, byte: u8) -> Result<(), ()> {
    let slot = buffer.get_mut(*used).ok_or(())?;
    *slot = byte;
    *used += 1;
    Ok(())
}

/// Splits one simple command line without allocating. Quotes group arguments
/// and are removed; backslashes escape the following byte outside single
/// quotes. Shell operators are rejected here so this adapter never executes a
/// pipeline or redirection implicitly.
fn parse(line: &[u8], buffer: &mut [u8]) -> Result<Arguments, ()> {
    if line.len() > MAX_LINE || buffer.len() < line.len() {
        return Err(());
    }
    let mut arguments = Arguments {
        ranges: [(0, 0); MAX_TOKENS],
        len: 0,
    };
    let mut at = 0;
    let mut used = 0;
    while at < line.len() {
        while at < line.len() && whitespace(line[at]) {
            at += 1;
        }
        if at == line.len() {
            break;
        }
        if arguments.len == MAX_TOKENS {
            return Err(());
        }
        let start = used;
        let mut quote = 0;
        while at < line.len() {
            let byte = line[at];
            if quote != 0 {
                if byte == quote {
                    quote = 0;
                    at += 1;
                    continue;
                }
                if byte == b'\\'
                    && quote == b'"'
                    && at + 1 < line.len()
                    && matches!(line[at + 1], b'"' | b'\\')
                {
                    push(buffer, &mut used, line[at + 1])?;
                    at += 2;
                    continue;
                }
                push(buffer, &mut used, byte)?;
                at += 1;
                continue;
            }
            if whitespace(byte) {
                break;
            }
            if matches!(byte, b'\'' | b'"') {
                quote = byte;
                at += 1;
                continue;
            }
            if byte == b'\\' {
                if at + 1 == line.len() {
                    return Err(());
                }
                push(buffer, &mut used, line[at + 1])?;
                at += 2;
                continue;
            }
            if operator(byte) {
                return Err(());
            }
            push(buffer, &mut used, byte)?;
            at += 1;
        }
        if quote != 0 {
            return Err(());
        }
        core::str::from_utf8(&buffer[start..used]).map_err(|_| ())?;
        arguments.ranges[arguments.len] = (start, used);
        arguments.len += 1;
    }
    Ok(arguments)
}

fn arguments<'a>(arguments: &Arguments, buffer: &'a [u8]) -> [&'a str; MAX_TOKENS] {
    let mut values = [""; MAX_TOKENS];
    for (index, (start, end)) in arguments.ranges.iter().enumerate().take(arguments.len) {
        values[index] = core::str::from_utf8(&buffer[*start..*end]).unwrap_or("");
    }
    values
}

fn is_settings_line(line: &[u8]) -> bool {
    let mut start = 0;
    while start < line.len() && whitespace(line[start]) {
        start += 1;
    }
    let rest = &line[start..];
    if rest == b"settings" {
        return true;
    }
    let Some(rest) = rest.strip_prefix(b"settings") else {
        return false;
    };
    rest.first().is_some_and(|byte| whitespace(*byte))
}

fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Dispatches one msh-style command line through the existing settings frontend.
///
/// `None` leaves unrelated commands to the caller. A settings command returns
/// `Some` with the frontend's success flag. Malformed settings input produces
/// the frontend's static usage text and never echoes the input or its values.
pub fn dispatch(files: &mut dyn Files, line: &[u8], output: &mut dyn fmt::Write) -> Option<bool> {
    let mut buffer = [0; BUFFER_CAPACITY];
    let parsed = match parse(line, &mut buffer) {
        Ok(arguments) => arguments,
        Err(()) if is_settings_line(line) => {
            return Some(command::run(files, &[], output));
        }
        Err(()) => return None,
    };
    let values = arguments(&parsed, &buffer);
    let first = (parsed.len != 0).then_some(values[0]);
    if first != Some("settings") {
        return None;
    }
    // Unknown setting names are included in frontend errors. Reject control
    // characters in that position so input cannot inject output lines.
    if parsed.len > 2
        && matches!(values[1], "get" | "set" | "info" | "reset")
        && has_control(values[2])
    {
        return Some(command::run(files, &[], output));
    }
    let rest = if parsed.len == 0 {
        &[][..]
    } else {
        &values[1..parsed.len]
    };
    Some(command::run(files, rest, output))
}
