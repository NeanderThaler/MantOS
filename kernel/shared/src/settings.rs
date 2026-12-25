//! The settings in `/MantOS/conf` that the kernel uses.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use crate::files::FileSystem;
use crate::keyboard_layout::Layout;
use crate::process::MAX_ARGUMENTS;
use crate::runtime::{self, Target};
use crate::yaml::{self, Value};

pub const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
pub const NETWORK: &str = "/MantOS/conf/network.yml";
pub const STARTUP: &str = "/MantOS/conf/startup.yml";
pub const USB: &str = "/MantOS/conf/usb.yml";
const CAPACITY: usize = 4096;

/// Returned instead of a line if a value is missing, or does not fit to another one.
pub const INCOMPLETE: usize = 0;

/// Reads a file while the system starts. Returns `None` if there is no such file, or
/// if it has an error, which is written to `log`.
///
/// # Safety
/// Only one thread may use this, and the text of the file only until the next call.
pub unsafe fn load<T: Target, R>(
    path: &str,
    log: &mut dyn Write,
    parse: impl FnOnce(&'static str) -> Result<R, usize>,
) -> Option<R> {
    static mut BYTES: [u8; CAPACITY] = [0; CAPACITY];
    let bytes = &mut *addr_of_mut!(BYTES);
    if !T::files(|files| files.is_file(path))? {
        return None;
    }
    let text = T::files(|files| files.read(path, bytes))?
        .and_then(|length| core::str::from_utf8(&bytes[..length]).ok());
    let Some(text) = text else {
        let _ = writeln!(log, "{path}: this is no text of at most {CAPACITY} bytes; using defaults");
        return None;
    };
    match parse(text) {
        Ok(result) => Some(result),
        Err(INCOMPLETE) => {
            let _ = writeln!(log, "{path}: values are missing or do not fit; using defaults");
            None
        }
        Err(line) => {
            let _ = writeln!(log, "{path}: error in line {line}; using defaults");
            None
        }
    }
}

pub fn keyboard_layout(text: &str) -> Option<Layout> {
    let mut layout = None;
    yaml::read(text, &mut |path, value| {
        layout = match (path, value) {
            (["layout"], Value::Text("de")) => Some(Layout::German),
            (["layout"], Value::Text("en")) => Some(Layout::English),
            _ => return false,
        };
        true
    })
    .ok()?;
    layout
}

/// What the PC does with USB.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Usb {
    /// Whether it drives its USB 3 controller itself.
    pub driver: bool,
    /// Whether a USB stick may be written to.
    pub write: bool,
}

impl Default for Usb {
    fn default() -> Self {
        Self { driver: true, write: false }
    }
}

/// Reads the text of [`USB`]; a value that is not in it keeps its default.
pub fn usb(text: &str) -> Option<Usb> {
    let mut usb = Usb::default();
    let mut found = false;
    yaml::read(text, &mut |path, value| {
        let on = match value {
            Value::Text("on") => true,
            Value::Text("off") => false,
            _ => return false,
        };
        match path {
            ["driver"] => usb.driver = on,
            ["write"] => usb.write = on,
            _ => return false,
        }
        found = true;
        true
    })
    .ok()?;
    found.then_some(usb)
}

/// Reports each command below `programs`.
fn each_program<'a>(text: &'a str, command: &mut dyn FnMut(&'a str)) -> Result<(), usize> {
    yaml::read(text, &mut |path, value| match (path, value) {
        (["programs"], Value::Item(text)) if text.bytes().any(|byte| byte != b' ') => {
            command(text);
            true
        }
        (["programs"], Value::Text("")) => true,
        _ => false,
    })
}

/// Checks the text of [`STARTUP`]. An error is the number of the line.
pub fn check_programs(text: &str) -> Result<(), usize> {
    each_program(text, &mut |_| {})
}

/// A command is a path and its arguments, separated by spaces.
fn start_program<T: Target>(command: &'static str) -> Option<u32> {
    let mut words = command.split(' ').filter(|word| !word.is_empty());
    let path = words.next()?;
    let mut arguments = [""; MAX_ARGUMENTS];
    let mut count = 0;
    for word in words {
        *arguments.get_mut(count)? = word;
        count += 1;
    }
    runtime::start_startup::<T>(command, path, &arguments[..count]).ok()
}

/// Starts the programs of the startup list, or of `defaults`, which has the same
/// format. Reports each command that was started and its process ID. A program that
/// cannot be started does not stop the others.
///
/// # Safety
/// The same as for [`load`].
pub unsafe fn start_programs<T: Target>(
    defaults: &'static str,
    log: &mut dyn Write,
    started: &mut dyn FnMut(&str, u32),
) {
    let text = load::<T, _>(STARTUP, log, |text| {
        // Nothing is started if there is an error further below.
        check_programs(text).map(|()| text)
    });
    let _ = each_program(text.unwrap_or(defaults), &mut |command| {
        match start_program::<T>(command) {
            Some(process) => started(command, process),
            None => {
                let _ = writeln!(log, "{STARTUP}: cannot start {command}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    #[test]
    fn layouts() {
        assert_eq!(keyboard_layout("# comment\nlayout: en\n"), Some(Layout::English));
        assert_eq!(keyboard_layout("layout: 'de'"), Some(Layout::German));
        for text in ["", "layout:", "layout: fr", "layout: de\nother: 1", "layout=de"] {
            assert_eq!(keyboard_layout(text), None, "{text}");
        }
    }

    #[test]
    fn usb_is_driven_and_not_written_to_by_default() {
        let usb_of = |driver, write| Some(Usb { driver, write });
        assert_eq!(usb("driver: on\n"), usb_of(true, false));
        assert_eq!(usb("# no\ndriver: off"), usb_of(false, false));
        assert_eq!(usb("write: on"), usb_of(true, true));
        assert_eq!(usb("driver: off\nwrite: on"), usb_of(false, true));
        for text in ["", "driver:", "driver: yes", "driver: on\nother: on"] {
            assert_eq!(usb(text), None, "{text}");
        }
    }

    #[test]
    fn startup_list() {
        let read = |text| {
            let mut commands = Vec::new();
            each_program(text, &mut |command| commands.push(command)).map(|()| commands)
        };
        assert_eq!(
            read("programs:\n  - /bin/webserver\n  - /bin/top 5\n"),
            Ok(std::vec!["/bin/webserver", "/bin/top 5"])
        );
        assert_eq!(read(""), Ok(Vec::new()));
        assert_eq!(read("programs:\n"), Ok(Vec::new()));
        assert_eq!(read("programs: /bin/top\n"), Err(1));
        assert_eq!(read("programs:\n  - ' '\n"), Err(2));
        assert_eq!(read("programs:\n  - /bin/top\nprogram:\n  - /bin/ps\n"), Err(4));
    }
}
