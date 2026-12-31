//! Fixed-width wireless records shared with the kernel ABI.

use mantos_abi::wifi as abi;
pub use abi::{WifiCredentials, WifiNetwork, WifiStatus};

pub const WIFI_MAX_NETWORKS: usize = abi::MAX_NETWORKS;
pub const WIFI_SSID_CAPACITY: usize = abi::SSID_CAPACITY;
pub const WIFI_PASSWORD_CAPACITY: usize = abi::PASSWORD_CAPACITY;

pub const WIFI_STATE_IDLE: u32 = abi::STATE_IDLE;
pub const WIFI_STATE_SCANNING: u32 = abi::STATE_SCANNING;
pub const WIFI_STATE_CONNECTING: u32 = abi::STATE_CONNECTING;
pub const WIFI_STATE_CONNECTED: u32 = abi::STATE_CONNECTED;
pub const WIFI_STATE_ERROR: u32 = abi::STATE_ERROR;
pub const WIFI_STATE_UNAVAILABLE: u32 = abi::STATE_UNAVAILABLE;

/// Why the state is `WIFI_STATE_ERROR`, in the error field of the status.
pub const WIFI_ERROR_DEVICE: i32 = abi::ERROR_DEVICE;
pub const WIFI_ERROR_LINK_LOST: i32 = abi::ERROR_LINK_LOST;
pub const WIFI_ERROR_NO_ANSWER: i32 = abi::ERROR_NO_ANSWER;
pub const WIFI_ERROR_REFUSED: i32 = abi::ERROR_REFUSED;
pub const WIFI_ERROR_WRONG_PASSWORD: i32 = abi::ERROR_WRONG_PASSWORD;
pub const WIFI_ERROR_NO_NETWORK: i32 = abi::ERROR_NO_NETWORK;
pub const WIFI_ERROR_UNSUPPORTED: i32 = abi::ERROR_UNSUPPORTED;

pub const WIFI_SECURITY_WEP: u32 = abi::SECURITY_WEP;
pub const WIFI_SECURITY_WPA_PSK: u32 = abi::SECURITY_WPA_PSK;
pub const WIFI_SECURITY_WPA2_PSK: u32 = abi::SECURITY_WPA2_PSK;
pub const WIFI_SECURITY_WPA3_SAE: u32 = abi::SECURITY_WPA3_SAE;
pub const WIFI_SECURITY_ENTERPRISE: u32 = abi::SECURITY_ENTERPRISE;
pub const WIFI_SECURITY_OWE: u32 = abi::SECURITY_OWE;
