//! A small, allocation-free settings catalog and YAML document editor.
//!
//! This slice contains the host-side core, command frontend, list editor,
//! desktop adapter, transaction core and PC filesystem adapter. UI wiring and
//! concrete disk lifecycle are later work.
#![no_std]

#[cfg(test)]
extern crate std;

pub mod command;
mod desktop;
mod document;
pub mod facade;
mod lists;
mod mount;
pub mod shell;
mod storage;
mod table;
mod transaction;

pub use lists::{validate_list, ListError, ListErrorKind, ListKind, MAX_MODULE_NAME};
pub use mount::{Mount, MountError, MountGuard};
pub use storage::PcStorage;
pub use transaction::{Recovery, Transaction, TransactionBackend, TransactionError};

use core::fmt;

pub use desktop::{load as load_desktop, save as save_desktop, DesktopError, ScreenSize};
pub use document::{Document, CAPACITY};
pub use table::{find, Applies, Kind, Setting, SETTINGS};

use mantos_core::settings::INCOMPLETE;
use mantos_core::yaml::Value;
use table::File;

/// Storage operations needed by the editor. Implementations decide where files
/// live and whether replacement is atomic; this crate does not provide a backend.
pub trait Files {
    /// `Ok(None)` if there is no such file. The returned length may be larger
    /// than `output`, allowing oversized input to be rejected.
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()>;
    /// Writes a complete document. Atomic replacement is a backend concern.
    fn write(&mut self, path: &str, content: &[u8]) -> bool;
    fn delete(&mut self, path: &str) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error<'a> {
    Unknown(&'a str),
    /// The value is not allowed, and why.
    Value(&'static Setting, &'static str),
    /// Secrets have their own programs and are not changed here.
    Secret(&'static Setting),
    /// Changes that belong together must be in one file, which is written once.
    DifferentFiles,
    /// The file has an error in this line already.
    Damaged(&'static str, usize),
    /// Each value is allowed, but not together with the others in the file.
    Conflict(&'static str),
    TooLong(&'static str),
    Read(&'static str),
    Write(&'static str),
}

impl fmt::Display for Error<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => write!(out, "there is no setting {name}"),
            Self::Value(setting, reason) => write!(out, "{}: {reason}", setting.name),
            Self::Secret(setting) => {
                write!(out, "{} is secret; {}", setting.name, setting.text)
            }
            Self::DifferentFiles => {
                write!(
                    out,
                    "settings of different files cannot be changed together"
                )
            }
            Self::Damaged(path, line) => write!(out, "{path} has an error in line {line}"),
            Self::Conflict(path) => {
                write!(
                    out,
                    "the value does not fit to the others in {path}; change them together"
                )
            }
            Self::TooLong(path) => write!(out, "{path} would exceed its size limit"),
            Self::Read(path) => write!(out, "cannot read {path}"),
            Self::Write(path) => write!(out, "cannot write {path}"),
        }
    }
}

/// A new scalar value, or `None` to restore the default/remove an optional value.
pub type Change<'a> = (&'a str, Option<&'a str>);

/// A complete list value, or a request to remove the list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListChange<'a> {
    Set(&'static str, &'a [&'a str]),
    Reset(&'static str),
}

impl<'a> ListChange<'a> {
    fn name(self) -> &'static str {
        match self {
            Self::Set(name, _) | Self::Reset(name) => name,
        }
    }
}

fn load<'a>(files: &mut dyn Files, file: &'static File) -> Result<Option<Document>, Error<'a>> {
    let path = file.path;
    let capacity = if file.capacity == 0 {
        CAPACITY
    } else {
        file.capacity
    };
    let mut document = Document::new();
    match files.read(path, document.space()) {
        Ok(None) => Ok(None),
        Ok(Some(length)) if length > capacity => Err(Error::TooLong(path)),
        Ok(Some(length)) if document.set_length(length) => Ok(Some(document)),
        _ => Err(Error::Read(path)),
    }
}

/// Reads one value. Secrets return only whether a nonempty value is present and
/// never write their contents to `output`.
pub fn read<'a>(
    files: &mut dyn Files,
    setting: &'static Setting,
    output: &mut dyn fmt::Write,
) -> Result<bool, Error<'a>> {
    let path = setting.file.path;
    if setting.kind == Kind::Secret {
        return files
            .read(path, &mut [0; 1])
            .map(|length| length.is_some_and(|length| length != 0))
            .map_err(|()| Error::Read(path));
    }
    let Some(document) = load(files, setting.file)? else {
        return Ok(false);
    };
    let mut value = Document::new();
    let found = if let Some(kind) = setting.kind.list_kind() {
        document
            .list(kind, &mut value)
            .map_err(|line| Error::Damaged(path, line))?
    } else {
        document
            .value(setting.path, &mut value)
            .map_err(|line| Error::Damaged(path, line))?
    };
    if found {
        output
            .write_str(value.text())
            .map_err(|_| Error::Write(path))?;
    }
    Ok(found)
}

fn check_capacity(file: &File, text: &str) -> Result<(), Error<'static>> {
    let capacity = if file.capacity == 0 {
        CAPACITY
    } else {
        file.capacity
    };
    (text.len() <= capacity)
        .then_some(())
        .ok_or(Error::TooLong(file.path))
}

/// Checks every value and the complete file with the kernel's rules.
fn check_values(file: &File, text: &str, allow_legacy_u32: bool) -> Result<(), usize> {
    let mut incomplete = false;
    mantos_core::yaml::read(text, &mut |path, value| {
        let known = SETTINGS
            .iter()
            .find(|setting| setting.file.path == file.path && setting.path == path);
        match (known, value) {
            (None, _) => !file.strict,
            (Some(setting), Value::Text("")) if setting.kind.list_kind().is_some() => true,
            (Some(_), Value::Text("")) => {
                incomplete = true;
                true
            }
            (Some(setting), Value::Text(text))
                if allow_legacy_u32
                    && file.path == "/MantOS/conf/desktop.yml"
                    && matches!(
                        setting.name,
                        "desktop.screen.width" | "desktop.screen.height"
                    )
                    && text.parse::<u32>().is_ok() =>
            {
                // The desktop reader accepts every u32. Its paired save replaces
                // both values, and the resulting document is checked strictly.
                true
            }
            (Some(setting), Value::Text(text)) => setting.kind.check(text).is_ok(),
            (Some(setting), Value::Item(name)) if setting.kind.list_kind().is_some() => {
                setting.kind.check(name).is_ok()
            }
            (Some(_), Value::Item(_)) => false,
        }
    })?;
    if incomplete {
        return Err(INCOMPLETE);
    }
    (file.check)(text)
}

/// Changes scalar settings of one file together. Comments and unrelated content
/// stay in the document. Validation finishes before any storage operation.
pub fn change<'a>(files: &mut dyn Files, changes: &[Change<'a>]) -> Result<(), Error<'a>> {
    let mut file: Option<&'static File> = None;
    for (name, value) in changes {
        let setting = find(name).ok_or(Error::Unknown(name))?;
        if setting.kind == Kind::Secret {
            return Err(Error::Secret(setting));
        }
        if setting.kind.list_kind().is_some() {
            return Err(Error::Value(setting, "use the list API"));
        }
        if let Some(value) = value {
            setting
                .check(value)
                .map_err(|reason| Error::Value(setting, reason))?;
        }
        if file
            .replace(setting.file)
            .is_some_and(|other| other.path != setting.file.path)
        {
            return Err(Error::DifferentFiles);
        }
    }
    let Some(file) = file else { return Ok(()) };
    let old = load(files, file)?;
    if let Some(old) = &old {
        if let Err(line) = check_values(file, old.text(), true) {
            if line != INCOMPLETE {
                return Err(Error::Damaged(file.path, line));
            }
        }
    }
    let mut document = old.clone().unwrap_or_default();
    for setting in SETTINGS
        .iter()
        .filter(|setting| setting.file.path == file.path)
    {
        let Some((_, requested)) = changes.iter().rev().find(|(name, _)| *name == setting.name)
        else {
            continue;
        };
        let value = requested.or(setting.required.then_some(setting.default));
        document
            .set(setting.path, value)
            .map_err(|error| error.at(file.path))?;
    }
    // Resetting an absent value must not create a new file. If an existing
    // document becomes empty, removing it is safe; comments keep it nonempty.
    if document.is_empty() {
        let required_without_default = SETTINGS.iter().any(|setting| {
            setting.file.path == file.path && setting.required && setting.default.is_empty()
        });
        if required_without_default {
            return match &old {
                Some(_) => Err(Error::Conflict(file.path)),
                None => Ok(()),
            };
        }
        return match &old {
            Some(_) => files
                .delete(file.path)
                .then_some(())
                .ok_or(Error::Write(file.path)),
            None => Ok(()),
        };
    }

    // A new file needs the values its reader requires. An existing file with
    // only comments or empty names is never mistaken for an empty document.
    for setting in SETTINGS
        .iter()
        .filter(|setting| setting.required && setting.file.path == file.path)
    {
        if !document.contains(setting.path) && !setting.default.is_empty() {
            document
                .set(setting.path, Some(setting.default))
                .map_err(|error| error.at(file.path))?;
        }
    }
    check_capacity(file, document.text())?;
    if check_values(file, document.text(), false).is_err() {
        return Err(Error::Conflict(file.path));
    }
    let written = match &old {
        Some(old) if old.text() == document.text() => true,
        _ => files.write(file.path, document.text().as_bytes()),
    };
    written.then_some(()).ok_or(Error::Write(file.path))
}

/// Changes one list setting. The complete new document is validated before a
/// storage write; list values never appear in error messages.
pub fn change_list<'a>(
    files: &mut dyn Files,
    requested: ListChange<'a>,
) -> Result<(), Error<'static>> {
    let name = requested.name();
    let setting = find(name).ok_or(Error::Unknown(name))?;
    let Some(list_kind) = setting.kind.list_kind() else {
        return Err(Error::Value(setting, "not a list setting"));
    };
    if let ListChange::Set(_, values) = requested {
        setting
            .check_list(values)
            .map_err(|reason| Error::Value(setting, reason))?;
    }
    let file = setting.file;
    let old = load(files, file)?;
    if let Some(old) = &old {
        if let Err(line) = check_values(file, old.text(), true) {
            if line != INCOMPLETE {
                return Err(Error::Damaged(file.path, line));
            }
        }
    }
    let mut document = old.clone().unwrap_or_default();
    let values = match requested {
        ListChange::Set(_, values) => Some(values),
        ListChange::Reset(_) => None,
    };
    document
        .set_list(list_kind, values)
        .map_err(|error| error.at(file.path))?;
    check_capacity(file, document.text())?;
    if document.is_empty() {
        return match &old {
            Some(_) => files
                .delete(file.path)
                .then_some(())
                .ok_or(Error::Write(file.path)),
            None => Ok(()),
        };
    }
    if check_values(file, document.text(), false).is_err() {
        return Err(Error::Conflict(file.path));
    }
    let written = match &old {
        Some(old) if old.text() == document.text() => true,
        _ => files.write(file.path, document.text().as_bytes()),
    };
    written.then_some(()).ok_or(Error::Write(file.path))
}

#[cfg(test)]
mod command_tests;
#[cfg(test)]
mod desktop_tests;
#[cfg(test)]
mod facade_tests;
#[cfg(test)]
mod lists_tests;
#[cfg(test)]
mod mount_tests;
#[cfg(test)]
mod shell_tests;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transaction_tests;
