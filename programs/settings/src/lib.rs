//! All settings in `/MantOS/conf`, for every program that shows or changes them.
//!
//! [`SETTINGS`] describes each one. [`change`] checks new values first and then writes
//! the file once, so that a wrong value or a power loss leaves the old file.
#![no_std]

#[cfg(test)]
extern crate std;

mod document;
mod table;

use core::fmt;

pub use document::{Document, CAPACITY};
pub use table::{find, query, Applies, Kind, Setting, SETTINGS};

use mantos_core::settings::INCOMPLETE;
use mantos_sdk as sdk;
use table::File;

/// Where the files are. Tests use their own.
pub trait Files {
    /// `Ok(None)` if there is no such file. The length may be larger than what fits.
    fn read(&self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()>;
    /// Must leave the old or the new content after a power loss.
    fn write(&mut self, path: &str, content: &[u8]) -> bool;
    fn delete(&mut self, path: &str) -> bool;
}

/// The files of this machine.
pub struct System;

impl Files for System {
    fn read(&self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        if !sdk::file_exists(path) {
            return Ok(None);
        }
        sdk::read_file_range(path, 0, output).map(Some).ok_or(())
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        for folder in ["/MantOS", "/MantOS/conf"] {
            if !sdk::path_is_directory(folder) && !sdk::make_directory(folder) {
                return false;
            }
        }
        sdk::write_file(path, content)
    }

    fn delete(&mut self, path: &str) -> bool {
        sdk::delete_file(path)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error<'a> {
    Unknown(&'a str),
    /// The value is not allowed, and why.
    Value(&'static Setting, &'static str),
    /// Secrets have their own programs.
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
            Self::Secret(setting) => write!(out, "{} is secret; {}", setting.name, setting.text),
            Self::DifferentFiles => {
                write!(out, "settings of different files cannot be changed together")
            }
            Self::Damaged(path, line) => write!(out, "{path} has an error in line {line}"),
            Self::Conflict(path) => {
                write!(out, "the value does not fit to the others in {path}; change them together")
            }
            Self::TooLong(path) => write!(out, "{path} would be longer than {CAPACITY} bytes"),
            Self::Read(path) => write!(out, "cannot read {path}"),
            Self::Write(path) => write!(out, "cannot write {path}"),
        }
    }
}

/// A new value, or `None` for the default.
pub type Change<'a> = (&'a str, Option<&'a str>);

fn load<'a>(files: &dyn Files, path: &'static str) -> Result<Option<Document>, Error<'a>> {
    let mut document = Document::new();
    match files.read(path, document.space()) {
        Ok(None) => Ok(None),
        Ok(Some(length)) if length > CAPACITY => Err(Error::TooLong(path)),
        Ok(Some(length)) if document.set_length(length) => Ok(Some(document)),
        _ => Err(Error::Read(path)),
    }
}

/// Writes the value into `output`, a list with commas between its items. Returns
/// `false` if it is not set, so that the default applies. For a secret it only tells
/// whether there is one.
pub fn read<'a>(
    files: &dyn Files,
    setting: &'static Setting,
    output: &mut dyn fmt::Write,
) -> Result<bool, Error<'a>> {
    let path = setting.file.path;
    if setting.kind == Kind::Secret {
        return files
            .read(path, &mut [0])
            .map(|length| length.is_some())
            .map_err(|()| Error::Read(path));
    }
    match load(files, path)? {
        Some(document) => {
            document.value(setting.path, output).map_err(|line| Error::Damaged(path, line))
        }
        None => Ok(false),
    }
}

/// Every value on its own, as its program reads it.
fn check_values(file: &File, text: &str) -> Result<(), usize> {
    mantos_core::yaml::read(text, &mut |path, value| {
        use mantos_core::yaml::Value;
        let known = SETTINGS
            .iter()
            .find(|setting| setting.file.path == file.path && setting.path == path);
        match (known, value) {
            (None, _) => !file.strict,
            (Some(setting), Value::Text(text)) if setting.kind.is_list() => text.is_empty(),
            (Some(setting), Value::Text(text) | Value::Item(text)) => {
                setting.kind.is_list() == matches!(value, Value::Item(_))
                    && setting.kind.check(text).is_ok()
            }
        }
    })?;
    (file.check)(text)
}

/// Changes settings of one file together. Everything else in it stays, also comments.
/// If no value is left after going back to defaults, the file is deleted.
pub fn change<'a>(files: &mut dyn Files, changes: &[Change<'a>]) -> Result<(), Error<'a>> {
    let mut file: Option<&'static File> = None;
    for (name, value) in changes {
        let setting = find(name).ok_or(Error::Unknown(name))?;
        if setting.kind == Kind::Secret {
            return Err(Error::Secret(setting));
        }
        if let Some(value) = value {
            setting.check(value).map_err(|reason| Error::Value(setting, reason))?;
        }
        if file.replace(setting.file).is_some_and(|other| other.path != setting.file.path) {
            return Err(Error::DifferentFiles);
        }
    }
    let Some(file) = file else { return Ok(()) };
    let old = load(files, file.path)?;
    let mut document = old.clone().unwrap_or_default();
    let mut reset = false;
    for (setting, value) in SETTINGS.iter().filter(|setting| setting.file.path == file.path).filter_map(
        |setting| {
            // The last one wins if a name comes twice.
            let change = changes.iter().rev().find(|(name, _)| *name == setting.name)?;
            Some((setting, change.1))
        },
    ) {
        let value = value.or(setting.required.then_some(setting.default));
        reset |= value.is_none();
        document
            .set(setting.path, setting.kind.is_list(), value)
            .map_err(|error| error.at(file.path))?;
    }
    if !(reset && document.is_unused()) {
        // A new file needs these, too.
        for setting in SETTINGS.iter().filter(|setting| setting.required) {
            if setting.file.path == file.path && !document.contains(setting.path) {
                document
                    .set(setting.path, setting.kind.is_list(), Some(setting.default))
                    .map_err(|error| error.at(file.path))?;
            }
        }
        if check_values(file, document.text()).is_err() {
            // An error that was there before has a line the user can look at.
            let before = old.as_ref().map_or(Ok(()), |old| check_values(file, old.text()));
            return Err(match before {
                Err(line) if line != INCOMPLETE => Error::Damaged(file.path, line),
                _ => Error::Conflict(file.path),
            });
        }
    }
    let written = match &old {
        Some(old) if old.text() == document.text() => true,
        None if reset && document.is_unused() => true,
        Some(_) if reset && document.is_unused() => files.delete(file.path),
        _ => files.write(file.path, document.text().as_bytes()),
    };
    written.then_some(()).ok_or(Error::Write(file.path))
}

#[cfg(test)]
mod tests;
