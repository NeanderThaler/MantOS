use mantos_gui::{Key, TextBuffer};

pub const MAX_NETWORKS: usize = 32;
pub const VISIBLE_ROWS: usize = 8;
pub const PASSWORD_CAPACITY: usize = 64;
pub const MESSAGE_CAPACITY: usize = 128;

pub const SECURITY_OPEN: u32 = 0;
pub const SECURITY_WEP: u32 = 1;
pub const SECURITY_WPA_PSK: u32 = 2;
pub const SECURITY_WPA2_PSK: u32 = 4;
pub const SECURITY_WPA3_SAE: u32 = 8;
pub const SECURITY_ENTERPRISE: u32 = 16;
pub const SECURITY_OWE: u32 = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Network {
    pub ssid: [u8; 32],
    pub bssid: [u8; 6],
    pub ssid_length: u8,
    pub channel: u8,
    pub rssi: i16,
    pub security: u32,
}

const _: () = assert!(core::mem::size_of::<Network>() == 48);

impl Network {
    pub const fn new() -> Self {
        Self {
            ssid: [0; 32],
            bssid: [0; 6],
            ssid_length: 0,
            channel: 0,
            rssi: 0,
            security: SECURITY_OPEN,
        }
    }

    pub fn set_ssid(&mut self, ssid: &[u8]) -> bool {
        if ssid.len() > self.ssid.len() {
            return false;
        }
        self.ssid = [0; 32];
        self.ssid[..ssid.len()].copy_from_slice(ssid);
        self.ssid_length = ssid.len() as u8;
        true
    }

    pub fn ssid(&self) -> &[u8] {
        let length = core::cmp::min(self.ssid_length as usize, self.ssid.len());
        &self.ssid[..length]
    }

    pub fn is_hidden(&self) -> bool {
        self.ssid().is_empty()
    }

    fn same_identity(&self, other: &Self) -> bool {
        self.ssid() == other.ssid() && self.bssid == other.bssid
    }
}

impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectionState {
    Idle,
    Scanning,
    Connecting,
    Connected,
    Error,
    Unavailable,
}

impl ConnectionState {
    pub fn from_raw(state: u32) -> Self {
        match state {
            0 => Self::Idle,
            1 => Self::Scanning,
            2 => Self::Connecting,
            3 => Self::Connected,
            4 => Self::Error,
            5 => Self::Unavailable,
            _ => Self::Error,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectError {
    NoSelection,
    UnsupportedSecurity(u32),
    PasswordRequired,
    PasswordInvalid,
}

impl ConnectError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NoSelection => "Select a network first",
            Self::UnsupportedSecurity(_) => "Unsupported security: only WPA2-PSK is supported",
            Self::PasswordRequired => "Enter a password for this network",
            Self::PasswordInvalid => "WPA2 passwords need 8 to 63 bytes",
        }
    }
}

pub fn security_label(security: u32) -> Option<&'static str> {
    match security {
        SECURITY_OPEN => Some("Open"),
        SECURITY_WEP => Some("WEP"),
        SECURITY_WPA_PSK => Some("WPA-PSK"),
        SECURITY_WPA2_PSK => Some("WPA2-PSK"),
        SECURITY_WPA3_SAE => Some("WPA3-SAE"),
        SECURITY_ENTERPRISE => Some("802.1X"),
        SECURITY_OWE => Some("OWE"),
        _ => None,
    }
}

fn append(output: &mut [u8], length: &mut usize, bytes: &[u8]) -> bool {
    let end = match length.checked_add(bytes.len()) {
        Some(end) if end <= output.len() => end,
        _ => return false,
    };
    output[*length..end].copy_from_slice(bytes);
    *length = end;
    true
}

fn append_u32(output: &mut [u8], length: &mut usize, value: u32) -> bool {
    let mut digits = [0u8; 10];
    let mut cursor = digits.len();
    let mut value = value;
    loop {
        cursor -= 1;
        digits[cursor] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    append(output, length, &digits[cursor..])
}

fn append_i32(output: &mut [u8], length: &mut usize, value: i32) -> bool {
    if value < 0 {
        if !append(output, length, b"-") {
            return false;
        }
        return append_u32(output, length, value.saturating_neg() as u32);
    }
    append_u32(output, length, value as u32)
}

fn append_hex(output: &mut [u8], length: &mut usize, value: u32) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut digits = [0u8; 8];
    for index in 0..8 {
        let shift = (7 - index) * 4;
        digits[index] = HEX[((value >> shift) & 0xf) as usize];
    }
    append(output, length, &digits)
}

/// Writes a known security name, or a generic hexadecimal flags value.
pub fn write_security(output: &mut [u8], security: u32) -> usize {
    if let Some(label) = security_label(security) {
        let length = core::cmp::min(label.len(), output.len());
        output[..length].copy_from_slice(&label.as_bytes()[..length]);
        return length;
    }
    let mut length = 0;
    if !append(output, &mut length, b"Flags 0x") || !append_hex(output, &mut length, security) {
        return 0;
    }
    length
}

pub fn format_details(network: &Network, output: &mut [u8]) -> usize {
    let mut length = 0;
    if !append_i32(output, &mut length, network.rssi as i32)
        || !append(output, &mut length, b" dBm  ch ")
        || !append_u32(output, &mut length, network.channel as u32)
        || !append(output, &mut length, b"  ")
    {
        return 0;
    }
    let mut security = [0u8; 32];
    let security_length = write_security(&mut security, network.security);
    if security_length == 0 || !append(output, &mut length, &security[..security_length]) {
        return 0;
    }
    length
}

pub struct UiState {
    networks: [Network; MAX_NETWORKS],
    network_count: usize,
    selected: Option<usize>,
    scroll: usize,
    visible_rows: usize,
    password: TextBuffer<PASSWORD_CAPACITY>,
    message: TextBuffer<MESSAGE_CAPACITY>,
    state: ConnectionState,
    error: i32,
    active: u32,
    observed_state: Option<ConnectionState>,
    observed_error: i32,
    observed_active: u32,
}

impl UiState {
    pub const fn new() -> Self {
        Self {
            networks: [Network::new(); MAX_NETWORKS],
            network_count: 0,
            selected: None,
            scroll: 0,
            visible_rows: VISIBLE_ROWS,
            password: TextBuffer::with_capacity(),
            message: TextBuffer::with_capacity(),
            state: ConnectionState::Idle,
            error: 0,
            active: 0,
            observed_state: None,
            observed_error: 0,
            observed_active: 0,
        }
    }

    pub fn network_count(&self) -> usize {
        self.network_count
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn selected_network(&self) -> Option<&Network> {
        self.selected.and_then(|index| self.networks.get(index))
    }

    pub fn network(&self, index: usize) -> Option<&Network> {
        if index < self.network_count {
            self.networks.get(index)
        } else {
            None
        }
    }

    pub fn scroll(&self) -> usize {
        self.scroll
    }

    pub fn visible_rows(&self) -> usize {
        self.visible_rows
    }

    pub fn set_visible_rows(&mut self, rows: usize) -> bool {
        let rows = core::cmp::min(rows, VISIBLE_ROWS);
        if rows == self.visible_rows {
            return false;
        }
        self.visible_rows = rows;
        self.ensure_visible();
        true
    }

    fn ensure_visible(&mut self) {
        let Some(selected) = self.selected else {
            self.scroll = 0;
            return;
        };
        if self.visible_rows == 0 {
            self.scroll = 0;
            return;
        }
        if selected < self.scroll {
            self.scroll = selected;
        } else if selected >= self.scroll + self.visible_rows {
            self.scroll = selected + 1 - self.visible_rows;
        }
        let maximum = self.network_count.saturating_sub(self.visible_rows);
        self.scroll = core::cmp::min(self.scroll, maximum);
    }

    /// Replaces the bounded scan result while retaining the selected BSSID/SSID.
    pub fn replace_networks(&mut self, networks: &[Network]) -> bool {
        let count = core::cmp::min(networks.len(), MAX_NETWORKS);
        let old_selection = self
            .selected
            .and_then(|index| self.networks.get(index).copied());
        let mut changed = count != self.network_count;
        for index in 0..count {
            if self.networks[index] != networks[index] {
                changed = true;
            }
            self.networks[index] = networks[index];
        }
        self.network_count = count;
        let selected = match old_selection {
            Some(old) => networks[..count]
                .iter()
                .position(|network| network.same_identity(&old))
                .or(if count > 0 { Some(0) } else { None }),
            None if count > 0 => Some(0),
            None => None,
        };
        if selected != self.selected {
            changed = true;
        }
        self.selected = selected;
        let old_scroll = self.scroll;
        self.ensure_visible();
        changed || old_scroll != self.scroll
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.network_count {
            return false;
        }
        let changed = self.selected != Some(index);
        self.selected = Some(index);
        self.ensure_visible();
        changed
    }

    pub fn move_selection(&mut self, delta: i32) -> bool {
        if self.network_count == 0 || delta == 0 {
            return false;
        }
        let amount = delta.saturating_abs() as usize;
        let next = match self.selected {
            Some(current) if delta < 0 => current.saturating_sub(amount),
            Some(current) => core::cmp::min(current.saturating_add(amount), self.network_count - 1),
            None if delta < 0 => self.network_count - 1,
            None => 0,
        };
        self.select(next)
    }

    pub fn password(&self) -> &TextBuffer<PASSWORD_CAPACITY> {
        &self.password
    }

    pub fn clear_password(&mut self) {
        self.password.clear();
    }

    pub fn edit_password(&mut self, key: Key) -> bool {
        match key {
            Key::Char(character) if !character.is_control() => {
                let mut encoded = [0u8; 4];
                let _ = self.password.insert(character.encode_utf8(&mut encoded));
                true
            }
            Key::Backspace => {
                self.password.backspace();
                true
            }
            Key::Delete => {
                self.password.delete();
                true
            }
            Key::Left => {
                self.password.move_left();
                true
            }
            Key::Right => {
                self.password.move_right();
                true
            }
            Key::Home => {
                self.password.home();
                true
            }
            Key::End => {
                self.password.end();
                true
            }
            _ => false,
        }
    }

    pub fn validate_connection(&self) -> Result<(), ConnectError> {
        let network = self.selected_network().ok_or(ConnectError::NoSelection)?;
        if network.security != SECURITY_WPA2_PSK {
            return Err(ConnectError::UnsupportedSecurity(network.security));
        }
        if self.password.is_empty() {
            return Err(ConnectError::PasswordRequired);
        }
        if !(8..=63).contains(&self.password.len()) {
            return Err(ConnectError::PasswordInvalid);
        }
        Ok(())
    }

    pub fn set_message(&mut self, message: &str) {
        self.message.clear();
        let _ = self.message.insert(message);
    }

    pub fn message(&self) -> &str {
        self.message.as_str()
    }

    pub fn apply_status(&mut self, state: u32, error: i32, active: u32) -> bool {
        let state = ConnectionState::from_raw(state);
        let changed = self.observed_state != Some(state)
            || self.observed_error != error
            || self.observed_active != active;
        self.state = state;
        self.error = error;
        self.active = active;
        self.observed_state = Some(state);
        self.observed_error = error;
        self.observed_active = active;
        changed
    }

    pub fn state(&self) -> ConnectionState {
        self.state
    }

    pub fn error(&self) -> i32 {
        self.error
    }

    pub fn active(&self) -> u32 {
        self.active
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(ssid: &[u8], security: u32) -> Network {
        let mut network = Network::new();
        assert!(network.set_ssid(ssid));
        network.channel = 6;
        network.rssi = -47;
        network.security = security;
        network
    }

    #[test]
    fn security_values_match_the_kernel_contract() {
        assert_eq!(security_label(SECURITY_OPEN), Some("Open"));
        assert_eq!(security_label(SECURITY_WEP), Some("WEP"));
        assert_eq!(security_label(SECURITY_WPA_PSK), Some("WPA-PSK"));
        assert_eq!(security_label(SECURITY_WPA2_PSK), Some("WPA2-PSK"));
        assert_eq!(security_label(SECURITY_WPA3_SAE), Some("WPA3-SAE"));
        assert_eq!(security_label(SECURITY_ENTERPRISE), Some("802.1X"));
        assert_eq!(security_label(SECURITY_OWE), Some("OWE"));
        let mut output = [0u8; 32];
        let length = write_security(&mut output, 0x40);
        assert_eq!(&output[..length], b"Flags 0x00000040");
    }

    #[test]
    fn details_include_rssi_channel_and_security() {
        let network = network(b"lab", SECURITY_WPA2_PSK);
        let mut output = [0u8; 128];
        let length = format_details(&network, &mut output);
        assert_eq!(&output[..length], b"-47 dBm  ch 6  WPA2-PSK");
    }

    #[test]
    fn selection_survives_a_rescan_and_scrolling_is_bounded() {
        let mut state = UiState::new();
        let networks = [
            network(b"one", SECURITY_WPA2_PSK),
            network(b"two", SECURITY_WPA2_PSK),
            network(b"three", SECURITY_WPA2_PSK),
        ];
        assert!(state.replace_networks(&networks));
        assert!(state.select(2));
        assert!(!state.replace_networks(&networks));
        assert_eq!(state.selected(), Some(2));
        state.set_visible_rows(2);
        assert!(state.move_selection(-1));
        assert_eq!(state.selected(), Some(1));
        assert_eq!(state.scroll(), 1);
        assert!(state.move_selection(1));
        assert_eq!(state.selected(), Some(2));
        assert_eq!(state.scroll(), 1);
        assert!(!state.select(99));
    }

    #[test]
    fn password_editing_handles_cursor_and_capacity() {
        let mut state = UiState::new();
        for character in ["a", "b", "c"].iter() {
            state.edit_password(Key::Char(character.chars().next().unwrap()));
        }
        state.edit_password(Key::Left);
        state.edit_password(Key::Backspace);
        assert_eq!(state.password().as_str(), "ac");
        state.edit_password(Key::Char('d'));
        assert_eq!(state.password().as_str(), "adc");
        state.edit_password(Key::Home);
        state.edit_password(Key::Delete);
        assert_eq!(state.password().as_str(), "dc");
        state.clear_password();
        for _ in 0..PASSWORD_CAPACITY {
            state.edit_password(Key::Char('x'));
        }
        assert_eq!(state.password().len(), PASSWORD_CAPACITY);
        state.edit_password(Key::Char('y'));
        assert_eq!(state.password().len(), PASSWORD_CAPACITY);
    }

    #[test]
    fn password_capacity_is_measured_in_utf8_bytes() {
        let mut state = UiState::new();
        state.edit_password(Key::Char('€'));
        assert_eq!(state.password().len(), 3);
        assert_eq!(state.password().as_str(), "€");
        state.edit_password(Key::Backspace);
        assert!(state.password().is_empty());
    }

    #[test]
    fn only_wpa2_connections_are_accepted() {
        let mut state = UiState::new();
        assert_eq!(state.validate_connection(), Err(ConnectError::NoSelection));
        state.replace_networks(&[network(b"open", SECURITY_OPEN)]);
        assert_eq!(
            state.validate_connection(),
            Err(ConnectError::UnsupportedSecurity(SECURITY_OPEN))
        );
        state.replace_networks(&[network(b"wpa2", SECURITY_WPA2_PSK)]);
        assert_eq!(
            state.validate_connection(),
            Err(ConnectError::PasswordRequired)
        );
        state.edit_password(Key::Char('x'));
        assert_eq!(state.validate_connection(), Err(ConnectError::PasswordInvalid));
        for _ in 0..7 {
            state.edit_password(Key::Char('x'));
        }
        assert_eq!(state.validate_connection(), Ok(()));
    }

    #[test]
    fn status_changes_are_reported_once() {
        let mut state = UiState::new();
        assert!(state.apply_status(1, 0, 0));
        assert!(!state.apply_status(1, 0, 0));
        assert!(state.apply_status(4, -5, 0));
        assert_eq!(state.state(), ConnectionState::Error);
        assert_eq!(state.error(), -5);
    }
}
