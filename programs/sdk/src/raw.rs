//! Syscalls with caller-supplied addresses, for testing kernel pointer checks.
//!
//! Applications should use the safe wrappers in the crate root. Every function
//! returns the kernel's signed result unchanged.

use crate::target::{from_usize, mut_pointer, pointer, signed_result, syscall1, syscall2};
use crate::{SYS_FS_READ, SYS_RUN, SYS_WRITE_BYTES};

/// # Safety
///
/// `path` must address a NUL-terminated string or memory the kernel rejects.
pub unsafe fn run(path: *const u8) -> i64 {
    signed_result(syscall1(SYS_RUN, pointer(path)))
}

/// # Safety
///
/// `bytes` must be readable for `length` bytes or memory the kernel rejects.
pub unsafe fn write_bytes(bytes: *const u8, length: usize) -> i64 {
    signed_result(syscall2(SYS_WRITE_BYTES, pointer(bytes), from_usize(length)))
}

/// # Safety
///
/// `path` must address a NUL-terminated string. `output` must be exclusively
/// owned and writable for 65,536 bytes, or memory the kernel rejects.
pub unsafe fn read_file(path: *const u8, output: *mut u8) -> i64 {
    signed_result(syscall2(SYS_FS_READ, pointer(path), mut_pointer(output)))
}
