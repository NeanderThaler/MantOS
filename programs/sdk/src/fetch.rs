//! High-level fetch API for std-based programs.

pub use crate::https::{get, get_with_family, Error, Response, Result, Url};

/// The default maximum response body used by the fetch command.
pub const DEFAULT_LIMIT: usize = 16 * 1024 * 1024;
