//! Syscalls with caller-supplied addresses, for testing kernel pointer checks.
//!
//! Applications should use the safe wrappers in the crate root. Every function
//! returns the kernel's signed result unchanged.

use crate::target::{
    from_u32, from_usize, mut_pointer, pointer, signed_result, syscall1, syscall2, syscall3,
};
use crate::{
    SYS_FILE_CLOSE, SYS_FILE_OPEN, SYS_FILE_READ, SYS_FILE_WRITE, SYS_FS_READ, SYS_RUN,
    SYS_WRITE_BYTES,
};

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

#[repr(C)]
pub struct FileRequest {
    pub position: u64,
    pub length: u64,
}

/// Opens a file and returns its handle.
pub unsafe fn open_file(path: *const u8, flags: u64) -> i64 {
    signed_result(syscall2(SYS_FILE_OPEN, pointer(path), from_usize(flags as usize)))
}

/// Reads through an open file handle.
pub unsafe fn read_file_handle(handle: u32, output: *mut u8, request: *const FileRequest) -> i64 {
    signed_result(syscall3(
        SYS_FILE_READ,
        from_u32(handle),
        mut_pointer(output),
        pointer(request),
    ))
}

/// Writes through an open file handle.
pub unsafe fn write_file_handle(handle: u32, input: *const u8, request: *const FileRequest) -> i64 {
    signed_result(syscall3(
        SYS_FILE_WRITE,
        from_u32(handle),
        pointer(input),
        pointer(request),
    ))
}

/// Closes an open file handle.
pub unsafe fn close_file(handle: u32) -> i64 {
    signed_result(syscall1(SYS_FILE_CLOSE, from_u32(handle)))
}
