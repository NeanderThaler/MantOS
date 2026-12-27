//! Fixed-width wireless records shared with the kernel ABI.

pub const WIFI_MAX_NETWORKS: usize = 64;
pub const WIFI_SSID_CAPACITY: usize = 32;
pub const WIFI_PASSWORD_CAPACITY: usize = 64;

pub const WIFI_STATE_IDLE: u32 = 0;
pub const WIFI_STATE_SCANNING: u32 = 1;
pub const WIFI_STATE_CONNECTING: u32 = 2;
pub const WIFI_STATE_CONNECTED: u32 = 3;
pub const WIFI_STATE_ERROR: u32 = 4;
pub const WIFI_STATE_UNAVAILABLE: u32 = 5;

/// Why the state is `WIFI_STATE_ERROR`, in the error field of the status.
pub const WIFI_ERROR_DEVICE: i32 = -3;
pub const WIFI_ERROR_LINK_LOST: i32 = -4;
pub const WIFI_ERROR_NO_ANSWER: i32 = -5;
pub const WIFI_ERROR_REFUSED: i32 = -6;
pub const WIFI_ERROR_WRONG_PASSWORD: i32 = -7;
pub const WIFI_ERROR_NO_NETWORK: i32 = -8;
pub const WIFI_ERROR_UNSUPPORTED: i32 = -9;

pub const WIFI_SECURITY_WEP: u32 = 1;
pub const WIFI_SECURITY_WPA_PSK: u32 = 2;
pub const WIFI_SECURITY_WPA2_PSK: u32 = 4;
pub const WIFI_SECURITY_WPA3_SAE: u32 = 8;
pub const WIFI_SECURITY_ENTERPRISE: u32 = 16;
pub const WIFI_SECURITY_OWE: u32 = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiNetwork {
    pub ssid: [u8; WIFI_SSID_CAPACITY],
    pub bssid: [u8; 6],
    pub ssid_length: u8,
    pub channel: u8,
    pub rssi: i16,
    pub security: u32,
}

impl WifiNetwork {
    pub const EMPTY: Self = Self {
        ssid: [0; WIFI_SSID_CAPACITY],
        bssid: [0; 6],
        ssid_length: 0,
        channel: 0,
        rssi: 0,
        security: 0,
    };

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_length).min(WIFI_SSID_CAPACITY)]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiCredentials {
    pub ssid: [u8; WIFI_SSID_CAPACITY],
    pub ssid_length: u8,
    pub password: [u8; WIFI_PASSWORD_CAPACITY],
    pub password_length: u8,
    pub security: u32,
}

impl WifiCredentials {
    pub const EMPTY: Self = Self {
        ssid: [0; WIFI_SSID_CAPACITY],
        ssid_length: 0,
        password: [0; WIFI_PASSWORD_CAPACITY],
        password_length: 0,
        security: 0,
    };

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_length).min(WIFI_SSID_CAPACITY)]
    }

    pub fn password(&self) -> &[u8] {
        &self.password[..usize::from(self.password_length).min(WIFI_PASSWORD_CAPACITY)]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiStatus {
    pub state: u32,
    pub error: i32,
    pub count: u32,
    pub active: u32,
}

impl WifiStatus {
    pub const EMPTY: Self = Self {
        state: WIFI_STATE_UNAVAILABLE,
        error: 0,
        count: 0,
        active: u32::MAX,
    };
}

const _: () = {
    assert!(core::mem::size_of::<WifiNetwork>() == 48);
    assert!(core::mem::size_of::<WifiCredentials>() == 104);
    assert!(core::mem::size_of::<WifiStatus>() == 16);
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
        assert_eq!(network.ssid().len(), WIFI_SSID_CAPACITY);

        let mut credentials = WifiCredentials::EMPTY;
        credentials.password[..8].copy_from_slice(b"password");
        credentials.password_length = 8;
        assert_eq!(credentials.password(), b"password");
        credentials.password_length = u8::MAX;
        assert_eq!(credentials.password().len(), WIFI_PASSWORD_CAPACITY);
    }
}
