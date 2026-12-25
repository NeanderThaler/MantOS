//! Allocation-free validation for the list-valued settings files.
//!
//! Shared validation for the existing `Value::Item` list formats. Both lists
//! are represented in the catalog/editor. The validator returns no values and
//! never includes a value in an error.

use core::fmt;

use mantos_core::process::{ARGUMENT_BYTES, MAX_ARGUMENTS};
use mantos_core::yaml::{self, Value};

pub const MAX_MODULE_NAME: usize = 31;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListKind {
    Startup,
    Modules,
}

impl ListKind {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Startup => mantos_core::settings::STARTUP,
            Self::Modules => mantos_core::modules::CONFIG,
        }
    }

    pub(crate) const fn yaml_name(self) -> &'static str {
        match self {
            Self::Startup => "programs",
            Self::Modules => "modules",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListErrorKind {
    Syntax,
    Structure,
    StartupCommand,
    ModuleName,
    DuplicateModule,
    TooManyModules,
}

impl ListErrorKind {
    pub const fn text(self) -> &'static str {
        match self {
            Self::Syntax => "invalid YAML",
            Self::Structure => "expected the settings list",
            Self::StartupCommand => "invalid startup command",
            Self::ModuleName => "invalid module name",
            Self::DuplicateModule => "duplicate module",
            Self::TooManyModules => "too many modules",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListError {
    pub line: usize,
    pub kind: ListErrorKind,
}

impl fmt::Display for ListError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "line {}: {}", self.line, self.kind.text())
    }
}

pub(crate) fn valid_module_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_MODULE_NAME
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub(crate) fn check_module_names(values: &[&str]) -> Result<(), &'static str> {
    if values.len() > mantos_core::modules::MAX_MODULES {
        return Err("too many modules");
    }
    for (index, value) in values.iter().enumerate() {
        if !valid_module_name(value) {
            return Err("invalid module name");
        }
        if values[..index].contains(value) {
            return Err("duplicate module");
        }
    }
    Ok(())
}

pub(crate) fn valid_startup_command(text: &str) -> bool {
    if text.is_empty() || text.chars().any(char::is_control) {
        return false;
    }
    let mut words = text.split(' ').filter(|word| !word.is_empty());
    let Some(path) = words.next() else {
        return false;
    };
    if !path.starts_with('/') || path.len() == 1 {
        return false;
    }
    let mut count = 0usize;
    let mut bytes = 0usize;
    for argument in words {
        count += 1;
        if count > MAX_ARGUMENTS {
            return false;
        }
        let Some(next) = bytes
            .checked_add(argument.len())
            .and_then(|bytes| bytes.checked_add(1))
        else {
            return false;
        };
        bytes = next;
    }
    bytes <= ARGUMENT_BYTES
}

pub(crate) fn check_startup_commands(values: &[&str]) -> Result<(), &'static str> {
    for value in values {
        if !valid_startup_command(value) {
            return Err("invalid startup command");
        }
    }
    Ok(())
}

/// Validates one complete startup or module YAML document.
///
/// The input is borrowed and is never changed. Comments and other source text
/// therefore remain available to the document editor. Errors contain only a line and
/// a category, never a command, module name, or other potentially secret value.
pub fn validate_list(kind: ListKind, text: &str) -> Result<(), ListError> {
    let mut error_kind = ListErrorKind::Syntax;
    let mut names = [""; mantos_core::modules::MAX_MODULES];
    let mut count = 0usize;
    let result = yaml::read(text, &mut |path, value| match kind {
        ListKind::Startup => match (path, value) {
            (["programs"], Value::Text("")) => true,
            (["programs"], Value::Item(command)) => {
                if valid_startup_command(command) {
                    true
                } else {
                    error_kind = ListErrorKind::StartupCommand;
                    false
                }
            }
            _ => {
                error_kind = ListErrorKind::Structure;
                false
            }
        },
        ListKind::Modules => match (path, value) {
            (["modules"], Value::Text("")) => true,
            (["modules"], Value::Item(name)) => {
                if !valid_module_name(name) {
                    error_kind = ListErrorKind::ModuleName;
                    false
                } else if names[..count].contains(&name) {
                    error_kind = ListErrorKind::DuplicateModule;
                    false
                } else if count == mantos_core::modules::MAX_MODULES {
                    error_kind = ListErrorKind::TooManyModules;
                    false
                } else {
                    names[count] = name;
                    count += 1;
                    true
                }
            }
            _ => {
                error_kind = ListErrorKind::Structure;
                false
            }
        },
    });
    result.map_err(|line| ListError {
        line,
        kind: error_kind,
    })
}
