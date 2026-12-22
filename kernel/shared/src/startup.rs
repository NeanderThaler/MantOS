//! Start the programs listed in `/MantOS/conf/startup.yml`.

use crate::files::FileSystem;
use crate::runtime::{self, Target};
use crate::yaml::{Document, Error};

pub const PATH: &str = "/MantOS/conf/startup.yml";
pub const FILE_CAPACITY: usize = 4096;
pub const MAX_PROGRAMS: usize = 32;
const MAX_ARGUMENTS: usize = 4;
static mut FILE_BYTES: [u8; FILE_CAPACITY + 1] = [0; FILE_CAPACITY + 1];
static mut COMMAND_BYTES: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];

pub enum Problem<'a> {
    Invalid(Option<Error>),
    TooLarge,
    TooMany,
    Program(&'a str),
}

/// Runs commands from an optional file. `None` means that the file is missing.
/// Invalid or oversized lists use `defaults`; an empty valid list starts none.
fn start_with_impl(
    text: Option<&str>,
    defaults: &[&str],
    value: &mut [u8],
    mut start: impl FnMut(&str, &[&str]) -> Option<u32>,
    mut report: impl for<'a> FnMut(Problem<'a>),
) -> Option<u32> {
    let Some(text) = text else {
        return start_defaults(defaults, &mut start, &mut report);
    };
    let document = match Document::parse(text) {
        Ok(document) => document,
        Err(error) => {
            report(Problem::Invalid(Some(error)));
            return start_defaults(defaults, &mut start, &mut report);
        }
    };
    if let Err(line) = document.check_root(&["programs"]) {
        report(Problem::Invalid(Some(Error { line })));
        return start_defaults(defaults, &mut start, &mut report);
    }
    let has_programs = document.line("programs").is_some();
    if !document.is_empty() && (!has_programs || document.is_list("programs") != Some(true)) {
        report(Problem::Invalid(Some(Error { line: document.line("programs").unwrap_or(1) })));
        return start_defaults(defaults, &mut start, &mut report);
    }
    let mut count = 0;
    let mut items = document.items("programs");
    while items.next(value).is_some() {
        count += 1;
    }
    if let Some(error) = items.error() {
        report(Problem::Invalid(Some(error)));
        return start_defaults(defaults, &mut start, &mut report);
    }
    if count > MAX_PROGRAMS {
        report(Problem::TooMany);
        return start_defaults(defaults, &mut start, &mut report);
    }
    let mut status = None;
    let mut items = document.items("programs");
    while let Some(command) = items.next(value) {
        let mut words = command.split(' ').filter(|word| !word.is_empty());
        let Some(path) = words.next() else { continue };
        let mut arguments = [""; MAX_ARGUMENTS];
        let mut count = 0;
        let mut too_many = false;
        for word in words {
            if count == MAX_ARGUMENTS {
                too_many = true;
                break;
            }
            arguments[count] = word;
            count += 1;
        }
        if too_many {
            report(Problem::Program(path));
            continue;
        }
        if let Some(id) = start(path, &arguments[..count]) {
            if path == "/bin/status" {
                status = Some(id);
            }
        } else {
            report(Problem::Program(path));
        }
    }
    if let Some(error) = items.error() {
        report(Problem::Invalid(Some(error)));
        return start_defaults(defaults, &mut start, &mut report);
    }
    status
}

pub fn start_with(
    text: Option<&str>,
    defaults: &[&str],
    start: impl FnMut(&str, &[&str]) -> Option<u32>,
    report: impl for<'a> FnMut(Problem<'a>),
) -> Option<u32> {
    let mut value = [0; 512];
    start_with_impl(text, defaults, &mut value, start, report)
}

fn start_defaults(
    defaults: &[&str],
    start: &mut impl FnMut(&str, &[&str]) -> Option<u32>,
    report: &mut impl for<'a> FnMut(Problem<'a>),
) -> Option<u32> {
    let mut status = None;
    for path in defaults {
        if let Some(id) = start(path, &[]) {
            if *path == "/bin/status" {
                status = Some(id);
            }
        } else {
            report(Problem::Program(path));
        }
    }
    status
}

/// Reads the file and starts its commands in the background.
pub fn start<T: Target>(
    defaults: &[&str],
    mut report: impl for<'a> FnMut(Problem<'a>),
) -> Option<u32> {
    let bytes = unsafe { &mut *core::ptr::addr_of_mut!(FILE_BYTES) };
    let present = T::files(|files| files.is_file(PATH)).unwrap_or(false);
    let read = T::files(|files| files.read(PATH, bytes)).flatten();
    let text = match (present, read) {
        (false, _) => None,
        (true, Some(length)) if length <= FILE_CAPACITY => {
            match core::str::from_utf8(&bytes[..length]) {
                Ok(text) => Some(text),
                Err(_) => {
                    report(Problem::Invalid(None));
                    return start_defaults(defaults, &mut |path, arguments| {
                        runtime::start::<T>(path, arguments).ok()
                    }, &mut report);
                }
            }
        }
        (true, _) => {
            report(Problem::TooLarge);
            return start_defaults(defaults, &mut |path, arguments| {
                runtime::start::<T>(path, arguments).ok()
            }, &mut report);
        }
    };
    let command = unsafe { &mut *core::ptr::addr_of_mut!(COMMAND_BYTES) };
    start_with_impl(text, defaults, command, |path, arguments| {
        runtime::start::<T>(path, arguments).ok()
    }, |problem| report(problem))
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::string::{String, ToString};
    use std::vec::Vec;

    #[test]
    fn missing_empty_and_garbage_files() {
        let mut started: Vec<String> = Vec::new();
        let mut problems = 0;
        start_with(None, &["/bin/status", "/bin/webserver"], |path, _| {
            started.push(path.to_string());
            Some(1)
        }, |_| problems += 1);
        assert_eq!(started, ["/bin/status", "/bin/webserver"]);
        started.clear();
        start_with(Some(""), &["/bin/status"], |path, _| {
            started.push(path.to_string());
            Some(1)
        }, |_| problems += 1);
        assert!(started.is_empty());
        start_with(Some("programs: [bad]\n"), &["/bin/status"], |path, _| {
            started.push(path.to_string());
            Some(1)
        }, |problem| {
            problems += 1;
            assert!(matches!(problem, Problem::Invalid(Some(Error { line: 1 }))));
        });
        assert_eq!(started, ["/bin/status"]);
        assert_eq!(problems, 1);
    }

    #[test]
    fn arguments_and_a_missing_middle_program() {
        let mut started: Vec<(String, Vec<String>)> = Vec::new();
        let mut problems: Vec<String> = Vec::new();
        start_with(Some("programs:\n  - /bin/one arg two\n  - /bin/missing\n  - /bin/three x\n"), &[], |path, args| {
            started.push((path.to_string(), args.iter().map(|arg| arg.to_string()).collect()));
            (path != "/bin/missing").then_some(1)
        }, |problem| {
            if let Problem::Program(path) = problem {
                problems.push(path.to_string());
            }
        });
        assert_eq!(started.len(), 3);
        assert_eq!(started[0].1, ["arg", "two"]);
        assert_eq!(started[2].1, ["x"]);
        assert_eq!(problems, ["/bin/missing"]);
    }
}
