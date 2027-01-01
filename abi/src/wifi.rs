//! The fixed-width interface between wireless programs and the tablet driver.

pub const MAX_NETWORKS: usize = 64;
pub const SSID_CAPACITY: usize = 32;
pub const PASSWORD_CAPACITY: usize = 64;

pub const STATE_IDLE: u32 = 0;
pub const STATE_SCANNING: u32 = 1;
pub const STATE_CONNECTING: u32 = 2;
pub const STATE_CONNECTED: u32 = 3;
pub const STATE_ERROR: u32 = 4;
pub const STATE_UNAVAILABLE: u32 = 5;

/// Why the state is `STATE_ERROR`, in the error field of the status.
pub const ERROR_DEVICE: i32 = -3;
/// A time ran out, or the connection was lost.
pub const ERROR_LINK_LOST: i32 = -4;
pub const ERROR_NO_ANSWER: i32 = -5;
pub const ERROR_REFUSED: i32 = -6;
pub const ERROR_WRONG_PASSWORD: i32 = -7;
pub const ERROR_NO_NETWORK: i32 = -8;
pub const ERROR_UNSUPPORTED: i32 = -9;

pub const SECURITY_WEP: u32 = 1;
pub const SECURITY_WPA_PSK: u32 = 2;
pub const SECURITY_WPA2_PSK: u32 = 4;
pub const SECURITY_WPA3_SAE: u32 = 8;
pub const SECURITY_ENTERPRISE: u32 = 16;
pub const SECURITY_OWE: u32 = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiNetwork {
    pub ssid: [u8; SSID_CAPACITY],
    pub bssid: [u8; 6],
    pub ssid_length: u8,
    pub channel: u8,
    pub rssi: i16,
    pub security: u32,
}

impl WifiNetwork {
    pub const EMPTY: Self = Self {
        ssid: [0; SSID_CAPACITY],
        bssid: [0; 6],
        ssid_length: 0,
        channel: 0,
        rssi: 0,
        security: 0,
    };

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_length).min(SSID_CAPACITY)]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiCredentials {
    pub ssid: [u8; SSID_CAPACITY],
    pub ssid_length: u8,
    pub password: [u8; PASSWORD_CAPACITY],
    pub password_length: u8,
    pub security: u32,
}

impl WifiCredentials {
    pub const EMPTY: Self = Self {
        ssid: [0; SSID_CAPACITY],
        ssid_length: 0,
        password: [0; PASSWORD_CAPACITY],
        password_length: 0,
        security: 0,
    };

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_length).min(SSID_CAPACITY)]
    }

    pub fn password(&self) -> &[u8] {
        &self.password[..usize::from(self.password_length).min(PASSWORD_CAPACITY)]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiStatus {
    pub state: u32,
    pub error: i32,
    pub count: u32,
    /// Index of the connected network, or `u32::MAX` if it is not in the scan.
    pub active: u32,
}

impl WifiStatus {
    pub const EMPTY: Self = Self {
        state: STATE_UNAVAILABLE,
        error: 0,
        count: 0,
        active: u32::MAX,
    };
}

const _: () = {
    assert!(core::mem::size_of::<WifiNetwork>() == 48);
    assert!(core::mem::align_of::<WifiNetwork>() == 4);
    assert!(core::mem::size_of::<WifiCredentials>() == 104);
    assert!(core::mem::align_of::<WifiCredentials>() == 4);
    assert!(core::mem::size_of::<WifiStatus>() == 16);
    assert!(core::mem::align_of::<WifiStatus>() == 4);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wireless_records_have_fixed_offsets() {
        assert_eq!(core::mem::offset_of!(WifiNetwork, bssid), 32);
        assert_eq!(core::mem::offset_of!(WifiNetwork, rssi), 40);
        assert_eq!(core::mem::offset_of!(WifiNetwork, security), 44);
        assert_eq!(core::mem::offset_of!(WifiCredentials, password), 33);
        assert_eq!(core::mem::offset_of!(WifiCredentials, security), 100);
        assert_eq!(core::mem::offset_of!(WifiStatus, active), 12);
    }

    #[test]
    fn bounded_text_accessors_do_not_read_past_lengths() {
        let mut network = WifiNetwork::EMPTY;
        network.ssid[..3].copy_from_slice(b"abc");
        network.ssid_length = 3;
        assert_eq!(network.ssid(), b"abc");
        network.ssid_length = u8::MAX;
        assert_eq!(network.ssid().len(), SSID_CAPACITY);

        let mut credentials = WifiCredentials::EMPTY;
        credentials.password[..8].copy_from_slice(b"password");
        credentials.password_length = 8;
        assert_eq!(credentials.password(), b"password");
        credentials.password_length = u8::MAX;
        assert_eq!(credentials.password().len(), PASSWORD_CAPACITY);
    }
}
