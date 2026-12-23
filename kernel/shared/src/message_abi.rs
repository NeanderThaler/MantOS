//! Fixed-width message ABI shared by the kernel and the SDK.

#[repr(i64)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidArgument = -1,
    NoService = -2,
    NameTaken = -3,
    Ended = -4,
    Timeout = -5,
    TooLong = -6,
    Busy = -7,
    InvalidHandle = -8,
    NoMemory = -9,
}

pub const MAX_PAYLOAD: usize = 4096;
pub const MAX_NAME: usize = 31;
pub const MAX_SHARED: u64 = 16 * 1024 * 1024;
pub const MAX_PENDING: usize = 32;

/// Decodes a syscall result without duplicating the error numbers in the SDK.
pub fn result(value: i64) -> Result<i64, Error> {
    let error = match value {
        value if value == Error::InvalidArgument as i64 => Error::InvalidArgument,
        value if value == Error::NoService as i64 => Error::NoService,
        value if value == Error::NameTaken as i64 => Error::NameTaken,
        value if value == Error::Ended as i64 => Error::Ended,
        value if value == Error::Timeout as i64 => Error::Timeout,
        value if value == Error::TooLong as i64 => Error::TooLong,
        value if value == Error::Busy as i64 => Error::Busy,
        value if value == Error::InvalidHandle as i64 => Error::InvalidHandle,
        value if value == Error::NoMemory as i64 => Error::NoMemory,
        _ => return Ok(value),
    };
    Err(error)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Call {
    pub name: [u8; 32],
    pub input: u64,
    pub output: u64,
    pub capacity: u64,
    pub length: u64,
    pub timeout: u64,
    pub info: u64,
    pub share: u64,
    pub share_write: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Receive {
    pub name: [u8; 32],
    pub output: u64,
    pub capacity: u64,
    pub timeout: u64,
    pub info: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Reply {
    pub name: [u8; 32],
    pub request: u64,
    pub input: u64,
    pub length: u64,
    pub share: u64,
    pub share_write: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MessageInfo {
    pub number: u64,
    pub length: u64,
    pub caller: u64,
    pub share: u64,
    pub share_write: u64,
    pub shared_length: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Share {
    pub handle: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SharedInfo {
    pub handle: u64,
    pub address: u64,
    pub length: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ModuleInfo {
    pub name: [u8; 32],
    pub state: u64,
    pub version: u64,
    pub process: u64,
    pub failures: u64,
    pub elapsed: u64,
}
