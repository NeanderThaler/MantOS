//! Host-testable adapter for the desktop's paired screen-size settings.
//!
//! This module does not access the desktop UI or a concrete filesystem. The
//! caller supplies `Files`; saving uses the shared editor once for both values.

use core::fmt;

use crate::{change, find, Document, Error, Files, Setting, CAPACITY};

pub const PATH: &str = "/MantOS/conf/desktop.yml";
const OLD_PATHS: [&str; 2] = ["/DESKTOP.CFG", "/desktop.cfg"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScreenSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopError {
    Settings(Error<'static>),
    /// The two values are absent, malformed, or outside the catalog ranges.
    InvalidPair,
}

impl fmt::Display for DesktopError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Settings(error) => error.fmt(out),
            Self::InvalidPair => out.write_str("desktop width and height are not a valid pair"),
        }
    }
}

fn static_error(error: Error<'_>) -> Error<'static> {
    match error {
        Error::Unknown(name) => Error::Unknown(match name {
            "desktop.screen.width" => "desktop.screen.width",
            "desktop.screen.height" => "desktop.screen.height",
            _ => "desktop.screen",
        }),
        Error::Value(setting, reason) => Error::Value(setting, reason),
        Error::Secret(setting) => Error::Secret(setting),
        Error::DifferentFiles => Error::DifferentFiles,
        Error::Damaged(path, line) => Error::Damaged(path, line),
        Error::Conflict(path) => Error::Conflict(path),
        Error::TooLong(path) => Error::TooLong(path),
        Error::Read(path) => Error::Read(path),
        Error::Write(path) => Error::Write(path),
    }
}

fn setting(name: &'static str) -> &'static Setting {
    find(name).expect("desktop settings are present in the catalog")
}

fn number(text: &str) -> Option<u32> {
    text.parse().ok()
}

fn parse_legacy(text: &str) -> Option<ScreenSize> {
    let resolution = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "resolution").then_some(value)
    })?;
    let (width, height) = resolution.split_once('x')?;
    let width = number(width.trim())?;
    let height = number(height.trim())?;
    Some(ScreenSize { width, height })
}

fn load_legacy<'a>(files: &mut dyn Files) -> Result<Option<ScreenSize>, DesktopError> {
    for path in OLD_PATHS {
        let mut bytes = [0; CAPACITY];
        let length = match files.read(path, &mut bytes) {
            Ok(Some(length)) => length,
            Ok(None) => continue,
            Err(()) => return Err(DesktopError::Settings(Error::Read(path))),
        };
        if length > CAPACITY {
            return Err(DesktopError::Settings(Error::TooLong(path)));
        }
        let Ok(text) = core::str::from_utf8(&bytes[..length]) else {
            continue;
        };
        if let Some(size) = parse_legacy(text) {
            return Ok(Some(size));
        }
    }
    Ok(None)
}

/// Reads width and height together from one desktop document.
///
/// A missing modern file falls back to the legacy desktop files, as the
/// existing desktop reader does. A present but invalid modern file is an error,
/// never a reason to silently use different settings.
pub fn load(files: &mut dyn Files) -> Result<Option<ScreenSize>, DesktopError> {
    match load_modern(files)? {
        Some(size) => Ok(Some(size)),
        None => load_legacy(files),
    }
}

fn load_modern(files: &mut dyn Files) -> Result<Option<ScreenSize>, DesktopError> {
    let width_setting = setting("desktop.screen.width");
    let Some(document) = crate::load(files, width_setting.file)
        .map_err(|error| DesktopError::Settings(static_error(error)))?
    else {
        return Ok(None);
    };

    let mut width = Document::new();
    let mut height = Document::new();
    let found_width = document
        .value(&["screen", "width"], &mut width)
        .map_err(|line| DesktopError::Settings(Error::Damaged(PATH, line)))?;
    let found_height = document
        .value(&["screen", "height"], &mut height)
        .map_err(|line| DesktopError::Settings(Error::Damaged(PATH, line)))?;
    if !found_width || !found_height {
        return Err(DesktopError::InvalidPair);
    }
    let (Some(width), Some(height)) = (number(width.text()), number(height.text())) else {
        return Err(DesktopError::InvalidPair);
    };
    Ok(Some(ScreenSize { width, height }))
}

fn decimal(value: u32, buffer: &mut [u8; 10]) -> &str {
    let mut at = buffer.len();
    let mut value = value;
    while value >= 10 {
        at -= 1;
        buffer[at] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    at -= 1;
    buffer[at] = b'0' + value as u8;
    core::str::from_utf8(&buffer[at..]).unwrap_or("")
}

/// Saves both dimensions through one shared-editor file operation.
///
/// No atomic replacement is claimed here. A backend that needs power-loss
/// safety must adapt this operation to the transaction API explicitly.
pub fn save(files: &mut dyn Files, size: ScreenSize) -> Result<(), DesktopError> {
    let width_setting = setting("desktop.screen.width");
    let height_setting = setting("desktop.screen.height");
    let mut width_buffer = [0; 10];
    let mut height_buffer = [0; 10];
    let width = decimal(size.width, &mut width_buffer);
    let height = decimal(size.height, &mut height_buffer);
    width_setting
        .check(width)
        .map_err(|reason| DesktopError::Settings(Error::Value(width_setting, reason)))?;
    height_setting
        .check(height)
        .map_err(|reason| DesktopError::Settings(Error::Value(height_setting, reason)))?;
    // The existing desktop refuses to save an incomplete or malformed modern
    // pair. A missing modern file may still be created alongside legacy files.
    let _ = load_modern(files)?;
    change(
        files,
        &[
            ("desktop.screen.width", Some(width)),
            ("desktop.screen.height", Some(height)),
        ],
    )
    .map_err(|error| DesktopError::Settings(static_error(error)))
}
