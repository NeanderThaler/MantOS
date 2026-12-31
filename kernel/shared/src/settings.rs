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
/// Which module gets which USB device.
pub const DEVICES: &str = "/MantOS/conf/devices.yml";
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
}

impl Default for Usb {
    fn default() -> Self {
        Self { driver: true }
    }
}

/// Reads the text of [`USB`]; a value that is not in it keeps its default.
pub fn usb(text: &str) -> Option<Usb> {
    let mut usb = Usb::default();
    let mut found = false;
    yaml::read(text, &mut |path, value| {
        // Ignore the retired key so an old file cannot override `driver: off`.
        if path == ["write"] && matches!(value, Value::Text(_)) {
            found = true;
            return true;
        }
        let on = match value {
            Value::Text("on") => true,
            Value::Text("off") => false,
            _ => return false,
        };
        match path {
            ["driver"] => usb.driver = on,
            _ => return false,
        }
        found = true;
        true
    })
    .ok()?;
    found.then_some(usb)
}

/// The entry of [`DEVICES`]: a module and the USB device which belongs to it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceEntry<'a> {
    pub module: &'a str,
    pub vendor: u16,
    pub product: u16,
}

/// Four hexadecimal digits.
fn id(text: &str) -> Option<u16> {
    let digits = text.len() == 4 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    digits.then(|| u16::from_str_radix(text, 16).ok()).flatten()
}

/// One line like `wifi: usb 057c:8602`. An error is the number of the line, or
/// [`INCOMPLETE`] if there is none.
pub fn device_entry(text: &str) -> Result<DeviceEntry<'_>, usize> {
    let mut entry = None;
    yaml::read(text, &mut |path, value| {
        let (&[module], Value::Text(value)) = (path, value) else {
            return false;
        };
        let parsed = value
            .strip_prefix("usb ")
            .and_then(|ids| ids.split_once(':'))
            .and_then(|(vendor, product)| Some((id(vendor)?, id(product)?)));
        let Some((vendor, product)) = parsed else {
            return false;
        };
        // One device for now.
        if entry.is_some() || !crate::modules::is_name(module) {
            return false;
        }
        entry = Some(DeviceEntry { module, vendor, product });
        true
    })?;
    entry.ok_or(INCOMPLETE)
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

/// Reads and checks [`STARTUP`] without starting its programs.
///
/// Returns `None` if the file is missing or invalid. The text is valid only until the
/// next call to [`load`].
///
/// # Safety
/// The same as for [`load`].
pub unsafe fn read_programs<T: Target>(log: &mut dyn Write) -> Option<&'static str> {
    load::<T, _>(STARTUP, log, |text| check_programs(text).map(|()| text))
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
    let text = read_programs::<T>(log);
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
    fn a_device_is_given_to_one_module() {
        assert_eq!(
            device_entry("# the stick\nwifi: usb 057c:8602\n"),
            Ok(DeviceEntry { module: "wifi", vendor: 0x057c, product: 0x8602 })
        );
        assert_eq!(device_entry(""), Err(INCOMPLETE));
        for text in [
            "wifi: usb 57c:8602",
            "wifi: usb 057c",
            "wifi: 057c:8602",
            "wifi: usb +57c:8602",
            "Wifi: usb 057c:8602",
            "wifi:\n  device: usb 057c:8602",
        ] {
            assert!(device_entry(text).is_err(), "{text}");
        }
        assert_eq!(device_entry("a: usb 0001:0002\nb: usb 0001:0002"), Err(2));
    }

    #[test]
    fn usb_driver_toggle_survives_ignored_old_settings() {
        assert!(Usb::default().driver);
        let usb_of = |driver| Some(Usb { driver });
        assert_eq!(usb("driver: on\n"), usb_of(true));
        assert_eq!(usb("# no\ndriver: off"), usb_of(false));
        assert_eq!(usb("write: off"), usb_of(true));
        assert_eq!(usb("driver: off\nwrite: on"), usb_of(false));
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
