//! Isolated MCP/control-panel facade for the shared settings frontend.
//!
//! The caller supplies storage and an output sink. This module does not implement
//! a transport, a UI, a mount, or a disk backend.

use core::fmt;

use super::{command, Files};

/// Maximum number of values accepted by one structured `set` request. This is
/// the same argument limit as the shell adapter and the kernel process API.
pub const MAX_VALUES: usize = 128;

/// A settings operation without command-line parsing.
#[derive(Clone, Copy)]
pub enum Request<'a> {
    List,
    Info(&'a str),
    Get(&'a str),
    Set(&'a str, &'a [&'a str]),
    Reset(&'a str),
}

fn safe_name(name: &str) -> bool {
    !name.chars().any(char::is_control)
}

/// Runs one operation through the same catalog, editor and command frontend as
/// the shell. The returned boolean and output have exactly the frontend's
/// semantics, including secret-presence-only reads and sanitized errors.
pub fn dispatch(files: &mut dyn Files, request: Request<'_>, output: &mut dyn fmt::Write) -> bool {
    let mut args = [""; MAX_VALUES + 2];
    let len = match request {
        Request::List => {
            args[0] = "list";
            1
        }
        Request::Info(name) | Request::Get(name) | Request::Reset(name) => {
            if !safe_name(name) {
                return command::run(files, &[], output);
            }
            args[0] = match request {
                Request::Info(_) => "info",
                Request::Get(_) => "get",
                Request::Reset(_) => "reset",
                _ => unreachable!(),
            };
            args[1] = name;
            2
        }
        Request::Set(name, values) => {
            if !safe_name(name) || values.len() > MAX_VALUES {
                return command::run(files, &[], output);
            }
            args[0] = "set";
            args[1] = name;
            for (index, value) in values.iter().enumerate() {
                args[index + 2] = value;
            }
            values.len() + 2
        }
    };
    command::run(files, &args[..len], output)
}
