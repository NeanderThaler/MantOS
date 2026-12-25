//! Host-testable command logic for the settings catalog.
//!
//! The shell only needs to split its input into arguments, call [`run`], and
//! provide a storage backend and a text output. No concrete backend is included.

use core::fmt;

use super::{
    change, change_list, find, read, Document, Error, Files, Kind, ListChange, Setting, SETTINGS,
};

/// The complete command syntax, also printed for invalid invocations.
pub const USAGE: &str =
    "usage: settings list | info NAME | get NAME | set NAME VALUE... | reset NAME";

enum CommandError<'a> {
    Usage,
    Output,
    Settings(Error<'a>),
}

impl<'a> From<fmt::Error> for CommandError<'a> {
    fn from(_: fmt::Error) -> Self {
        Self::Output
    }
}

impl<'a> From<Error<'a>> for CommandError<'a> {
    fn from(error: Error<'a>) -> Self {
        Self::Settings(error)
    }
}

fn setting<'a>(name: &'a str) -> Result<&'static Setting, CommandError<'a>> {
    find(name).ok_or(CommandError::Settings(Error::Unknown(name)))
}

fn write_kind(output: &mut dyn fmt::Write, kind: Kind) -> fmt::Result {
    match kind {
        Kind::Choice(values) => {
            output.write_str("one of: ")?;
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.write_str(", ")?;
                }
                output.write_str(value)?;
            }
            Ok(())
        }
        Kind::Number { min, max } => write!(output, "number from {min} to {max}"),
        Kind::Address => output.write_str("IPv4 address"),
        Kind::Network => output.write_str("IPv4 network"),
        Kind::NetworkOrDhcp => output.write_str("dhcp or IPv4 network"),
        Kind::TimeServer => output.write_str("time server name, address, or none"),
        Kind::Text => output.write_str("nonempty text"),
        Kind::HostKey => output.write_str("ssh-ed25519 host key"),
        Kind::Secret => output.write_str("secret"),
        Kind::ModuleList => output.write_str("comma-separated module names (maximum eight)"),
        Kind::StartupList => output.write_str("startup commands; repeat VALUE for more programs"),
    }
}

fn list(output: &mut dyn fmt::Write) -> Result<(), CommandError<'static>> {
    for setting in SETTINGS.iter() {
        writeln!(output, "{}  {}", setting.name, setting.text)?;
    }
    Ok(())
}

fn info<'a>(name: &'a str, output: &mut dyn fmt::Write) -> Result<(), CommandError<'a>> {
    let setting = setting(name)?;
    writeln!(output, "Name: {}", setting.name)?;
    writeln!(output, "Description: {}", setting.text)?;
    output.write_str("Type: ")?;
    write_kind(output, setting.kind)?;
    output.write_str("\n")?;
    if setting.default.is_empty() {
        writeln!(output, "Default: (none)")?;
    } else {
        writeln!(output, "Default: {}", setting.default)?;
    }
    writeln!(output, "Applies: {}", setting.applies.text())?;
    writeln!(output, "File: {}", setting.file_path())?;
    let path = setting.yaml_path();
    if path.is_empty() {
        writeln!(output, "YAML path: (whole file)")?;
    } else {
        output.write_str("YAML path: ")?;
        for (index, part) in path.iter().enumerate() {
            if index != 0 {
                output.write_str(".")?;
            }
            output.write_str(part)?;
        }
        output.write_str("\n")?;
    }
    Ok(())
}

fn get<'a>(
    files: &mut dyn Files,
    name: &'a str,
    output: &mut dyn fmt::Write,
) -> Result<(), CommandError<'a>> {
    let setting = setting(name)?;
    if setting.kind == Kind::Secret {
        // `read` does not write to `output` for secrets, and this avoids a
        // document-sized stack buffer just to report their presence.
        let present = read(files, setting, output)?;
        writeln!(output, "{}", if present { "set" } else { "unset" })?;
        return Ok(());
    }
    let mut value = Document::new();
    let present = read(files, setting, &mut value)?;
    if present {
        writeln!(output, "{}", value.text())?;
    } else if setting.default.is_empty() {
        writeln!(output, "(unset)")?;
    } else {
        writeln!(output, "{}", setting.default)?;
    }
    Ok(())
}

fn module_names(value: &str) -> Result<([&str; 8], usize), &'static str> {
    let mut names = [""; 8];
    let mut count = 0;
    if value.is_empty() {
        return Ok((names, 0));
    }
    for name in value.split(',') {
        if count == names.len() {
            return Err("too many modules");
        }
        let name = name.trim();
        if name.is_empty() {
            return Err("invalid module name");
        }
        names[count] = name;
        count += 1;
    }
    Ok((names, count))
}

fn set<'a>(
    files: &mut dyn Files,
    name: &'a str,
    values: &[&'a str],
) -> Result<(), CommandError<'a>> {
    let setting = setting(name)?;
    if values.is_empty() {
        return Err(CommandError::Usage);
    }
    match setting.kind.list_kind() {
        Some(crate::lists::ListKind::Modules) => {
            let value = values.first().copied().unwrap_or("");
            if values.len() != 1 {
                return Err(CommandError::Usage);
            }
            let (names, count) =
                module_names(value).map_err(|reason| Error::Value(setting, reason))?;
            change_list(files, ListChange::Set(setting.name, &names[..count]))?;
        }
        Some(crate::lists::ListKind::Startup) => {
            let values = if values.len() == 1 && values[0].is_empty() {
                &[][..]
            } else {
                values
            };
            change_list(files, ListChange::Set(setting.name, values))?;
        }
        None => {
            if values.len() != 1 {
                return Err(CommandError::Usage);
            }
            change(files, &[(name, Some(values[0]))])?;
        }
    }
    Ok(())
}

fn reset<'a>(files: &mut dyn Files, name: &'a str) -> Result<(), CommandError<'a>> {
    let setting = setting(name)?;
    if setting.kind.list_kind().is_some() {
        change_list(files, ListChange::Reset(setting.name))?;
    } else {
        change(files, &[(name, None)])?;
    }
    Ok(())
}

fn execute<'a>(
    files: &mut dyn Files,
    args: &[&'a str],
    output: &mut dyn fmt::Write,
) -> Result<(), CommandError<'a>> {
    match args {
        [command] if *command == "list" => list(output),
        [command, name] if *command == "info" => info(name, output),
        [command, name] if *command == "get" => get(files, name, output),
        [command, name, values @ ..] if *command == "set" => set(files, name, values),
        [command, name] if *command == "reset" => reset(files, name),
        _ => Err(CommandError::Usage),
    }
}

/// Runs one command without the program name in `args`.
///
/// Successful commands return `true`. Invalid invocations, unknown settings,
/// validation errors, and backend failures return `false` after writing a
/// human-readable error to `output` when possible.
pub fn run<'a>(files: &mut dyn Files, args: &[&'a str], output: &mut dyn fmt::Write) -> bool {
    match execute(files, args, output) {
        Ok(()) => true,
        Err(CommandError::Usage) => {
            let _ = writeln!(output, "{USAGE}");
            false
        }
        Err(CommandError::Output) => false,
        Err(CommandError::Settings(error)) => {
            let _ = writeln!(output, "settings: {error}");
            false
        }
    }
}
