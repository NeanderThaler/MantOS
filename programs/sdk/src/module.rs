//! Module-manager calls and their fixed-width records.

use crate::target::{
    from_u64, from_usize, mut_pointer, pointer, signed_result, syscall2, syscall3, ZERO,
};
use crate::{SYS_MODULE_CONTROL, SYS_MODULE_LIST, SYS_MODULE_STATUS};

pub use crate::message_abi::ModuleInfo as Record;

pub const ALIVE: u64 = 0;
pub const READY: u64 = 1;
pub const REGISTER: u64 = 2;
pub const START: u64 = 1;
pub const STOP: u64 = 2;
pub const REPLACE: u64 = 3;
pub const RELOAD: u64 = 4;

pub(crate) fn status(operation: u64, name: &[u8; 32]) -> i64 {
    let operation = from_u64(operation).unwrap_or(ZERO);
    signed_result(syscall2(SYS_MODULE_STATUS, operation, pointer(name)))
}

/// Starts, stops, replaces, or reloads modules. Paths are NUL-terminated UTF-8.
pub fn control(operation: u64, name: &str, path: &str) -> i64 {
    let mut name_buffer = [0u8; 512];
    let mut path_buffer = [0u8; 512];
    let name_bytes = name.as_bytes();
    let path_bytes = path.as_bytes();
    if (operation != RELOAD && name_bytes.is_empty())
        || name_bytes.len() >= name_buffer.len()
        || path_bytes.len() >= path_buffer.len()
    {
        return -1;
    }
    name_buffer[..name_bytes.len()].copy_from_slice(name_bytes);
    path_buffer[..path_bytes.len()].copy_from_slice(path_bytes);
    signed_result(syscall3(
        SYS_MODULE_CONTROL,
        from_u64(operation).unwrap_or(ZERO),
        pointer(name_buffer.as_ptr()),
        pointer(path_buffer.as_ptr()),
    ))
}

/// Reloads the module configuration through syscall 82.
pub fn reload() -> i64 {
    control(RELOAD, "", "/MantOS/conf/modules.yml")
}

/// Copies up to `output.len()` records after a configuration slot index.
pub fn list(after: u64, output: &mut [Record]) -> usize {
    let count = output.len().min(8);
    let after = from_u64(after).unwrap_or(ZERO);
    let result = syscall3(
        SYS_MODULE_LIST,
        after,
        mut_pointer(output.as_mut_ptr()),
        from_usize(count),
    );
    let result = signed_result(result);
    if result < 0 {
        0
    } else {
        (result as usize).min(count)
    }
}

/// The heartbeat operation used by [`crate::service::Service::alive`].
pub fn heartbeat(name: &[u8; 32]) -> i64 {
    status(ALIVE, name)
}

/// Registers and activates a module service.
pub fn register(name: &[u8; 32]) -> i64 {
    let registered = status(REGISTER, name);
    if registered < 0 {
        registered
    } else {
        status(READY, name)
    }
}
