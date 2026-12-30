//! The call with which the module of the Wi-Fi stick answers calls 84 to 87.

pub use crate::wifi_driver_abi::*;
use crate::target::{pointer, signed_result, syscall1};
use crate::SYS_WIFI_DRIVER;

/// The request names memory of the caller as [`WifiDriverRequest`] describes;
/// the kernel checks it.
pub fn wifi_driver(request: &WifiDriverRequest) -> i64 {
    signed_result(syscall1(SYS_WIFI_DRIVER, pointer(request)))
}
