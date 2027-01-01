//! The versioned call with which the module of the Wi-Fi stick answers calls 84
//! to 87.
//!
//! The kernel keeps what programs see and one waiting command. Only the module
//! `wifi`, if `/MantOS/conf/devices.yml` gives it the stick, may make this call.

pub const WIFI_DRIVER_VERSION: u32 = 1;
/// Becomes the driver.
pub const WIFI_DRIVER_ATTACH: u32 = 1;
/// Takes the waiting command: returns [`wifi_driver_command`] or 0. The buffer
/// gets the credentials of a connection, which the kernel then forgets.
pub const WIFI_DRIVER_TAKE: u32 = 2;
/// Publishes `length` networks from the buffer.
pub const WIFI_DRIVER_NETWORKS: u32 = 3;
/// Sets state, error and connected network: the answer to the command of this
/// serial number, or, with serial 0, news of its own.
pub const WIFI_DRIVER_STATUS: u32 = 4;

pub const WIFI_COMMAND_SCAN: u32 = 1;
pub const WIFI_COMMAND_CONNECT: u32 = 2;

pub const WIFI_DRIVER_INVALID: i64 = -1;
pub const WIFI_DRIVER_NOT_YOURS: i64 = -2;
/// Another process is the driver.
pub const WIFI_DRIVER_BUSY: i64 = -3;
/// This system has no such access.
pub const WIFI_DRIVER_UNAVAILABLE: i64 = -9;

/// The result of [`WIFI_DRIVER_TAKE`] with a command.
pub const fn wifi_driver_command(command: u32, serial: u32) -> i64 {
    (serial as i64) << 8 | command as i64
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WifiDriverRequest {
    pub version: u32,
    pub operation: u32,
    pub serial: u32,
    pub state: u32,
    pub error: i32,
    pub length: u32,
    /// The connected access point, if `connected` is 1.
    pub bssid: [u8; 6],
    pub connected: u8,
    pub reserved: u8,
    /// Memory of the caller.
    pub buffer: u64,
}

const _: () = assert!(core::mem::size_of::<WifiDriverRequest>() == 40);
