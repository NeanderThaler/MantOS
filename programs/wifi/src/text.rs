//! The Wi-Fi program in a text shell: it lists the networks, asks for the name
//! and password of one and connects.

use core::fmt::{self, Write};

use mantos_sdk as sdk;

const MAX_NETWORKS: usize = 64;

struct Output;

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        sdk::write_str(text);
        Ok(())
    }
}

/// What is typed up to Enter, without showing it if it is a secret. `length`
/// is larger than the space if it does not fit.
struct Line {
    bytes: [u8; 64],
    length: usize,
}

impl Line {
    fn read(prompt: &str, show: bool) -> Self {
        sdk::write_str(prompt);
        let mut line = Self { bytes: [0; 64], length: 0 };
        let mut shift = false;
        loop {
            match sdk::read_char() {
                0 => {
                    sdk::wait_event(u32::MAX);
                }
                0x2a | 0x36 => shift = true,
                0xaa | 0xb6 => shift = false,
                0x0e => {
                    if line.erase() && show {
                        sdk::write_str("\x08 \x08");
                    }
                }
                0x1c => {
                    sdk::write_str("\n");
                    return line;
                }
                scancode => {
                    if let Some(character) = sdk::translate(scancode, shift) {
                        let mut encoded = [0; 4];
                        let text = character.encode_utf8(&mut encoded);
                        for &byte in text.as_bytes() {
                            if let Some(place) = line.bytes.get_mut(line.length) {
                                *place = byte;
                            }
                            line.length += 1;
                        }
                        if show {
                            sdk::write_str(text);
                        }
                    }
                }
            }
        }
    }

    /// Removes the last character.
    fn erase(&mut self) -> bool {
        let before = self.length;
        while self.length > 0 {
            self.length -= 1;
            if self.bytes.get(self.length).is_none_or(|byte| byte & 0xc0 != 0x80) {
                break;
            }
        }
        before != self.length
    }

    fn get(&self) -> Option<&[u8]> {
        self.bytes.get(..self.length)
    }

    fn clear(&mut self) {
        // Volatile, so that it is not left out before the program ends.
        for byte in &mut self.bytes {
            // SAFETY: The reference is valid for this write.
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        self.length = 0;
    }
}

fn status() -> sdk::WifiStatus {
    let mut status = sdk::WifiStatus::EMPTY;
    if sdk::wifi_status(&mut status) != 0 {
        status.state = sdk::WIFI_STATE_UNAVAILABLE;
    }
    status
}

/// Waits while the kernel works on a request.
fn wait() -> sdk::WifiStatus {
    loop {
        let status = status();
        if !matches!(status.state, sdk::WIFI_STATE_SCANNING | sdk::WIFI_STATE_CONNECTING) {
            return status;
        }
        sdk::wait_event(10);
    }
}

/// A network's name, without bytes which would steer the terminal.
fn print_name(network: &sdk::WifiNetwork) {
    match core::str::from_utf8(network.ssid()) {
        Ok(name) => {
            for character in name.chars() {
                let shown = if character.is_control() { '?' } else { character };
                let _ = Output.write_char(shown);
            }
        }
        Err(_) => sdk::write_str("?"),
    }
}

fn reason(error: i32) -> &'static str {
    match error {
        sdk::WIFI_ERROR_NO_NETWORK => "there is no network of this name",
        sdk::WIFI_ERROR_UNSUPPORTED => "the network does not offer WPA2 on a usable channel",
        sdk::WIFI_ERROR_LINK_LOST => "the connection was lost",
        sdk::WIFI_ERROR_NO_ANSWER => "the access point does not answer",
        sdk::WIFI_ERROR_REFUSED => "the access point refuses the connection",
        sdk::WIFI_ERROR_WRONG_PASSWORD => "wrong password",
        _ => "the Wi-Fi device failed",
    }
}

fn print_connection(status: &sdk::WifiStatus, networks: &[sdk::WifiNetwork]) {
    match status.state {
        sdk::WIFI_STATE_CONNECTED => {
            sdk::write_str("Connected");
            if let Some(network) = networks.get(status.active as usize) {
                sdk::write_str(" to ");
                print_name(network);
            }
            sdk::write_str(".\n");
        }
        sdk::WIFI_STATE_ERROR => {
            let _ = writeln!(Output, "Not connected: {}.", reason(status.error));
        }
        _ => sdk::write_str("Not connected.\n"),
    }
}

/// Returns the exit status of the program.
pub fn run() -> u64 {
    let before = wait();
    if before.state == sdk::WIFI_STATE_UNAVAILABLE {
        sdk::write_str("wifi: there is no usable Wi-Fi device.\n");
        return 1;
    }
    let mut networks = [sdk::WifiNetwork::EMPTY; MAX_NETWORKS];
    let count = sdk::wifi_networks(&mut networks).max(0) as usize;
    print_connection(&before, &networks[..count.min(MAX_NETWORKS)]);
    if before.state != sdk::WIFI_STATE_CONNECTED {
        sdk::write_str("Searching...\n");
        if sdk::wifi_scan() != 0 || wait().state == sdk::WIFI_STATE_ERROR {
            sdk::write_str("wifi: the search failed.\n");
            return 1;
        }
    }
    let count = (sdk::wifi_networks(&mut networks).max(0) as usize).min(MAX_NETWORKS);
    for network in &networks[..count] {
        if network.ssid_length == 0 {
            continue;
        }
        let protection = match network.security {
            sdk::WIFI_SECURITY_WPA2_PSK => "WPA2",
            0 => "open",
            _ => "other",
        };
        let _ = write!(Output, "{:4} dBm  channel {:3}  {protection:5}  ", network.rssi, network.channel);
        print_name(network);
        sdk::write_str("\n");
    }

    let name = Line::read("Network (Enter to leave): ", true);
    let Some(name) = name.get().filter(|name| !name.is_empty() && name.len() <= 32) else {
        return 0;
    };
    let mut password = Line::read("Password: ", false);
    let mut credentials = sdk::WifiCredentials::EMPTY;
    credentials.ssid[..name.len()].copy_from_slice(name);
    credentials.ssid_length = name.len() as u8;
    credentials.security = sdk::WIFI_SECURITY_WPA2_PSK;
    let result = match password.get() {
        Some(password) if (8..=63).contains(&password.len()) => {
            credentials.password[..password.len()].copy_from_slice(password);
            credentials.password_length = password.len() as u8;
            sdk::wifi_connect(&credentials)
        }
        _ => {
            sdk::write_str("wifi: a password has 8 to 63 characters.\n");
            password.clear();
            return 1;
        }
    };
    password.clear();
    for byte in &mut credentials.password {
        // SAFETY: The reference is valid for this write.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    if result != 0 {
        sdk::write_str("wifi: the request was refused.\n");
        return 1;
    }
    sdk::write_str("Connecting...\n");
    let after = wait();
    let count = (sdk::wifi_networks(&mut networks).max(0) as usize).min(MAX_NETWORKS);
    print_connection(&after, &networks[..count]);
    u64::from(after.state != sdk::WIFI_STATE_CONNECTED)
}
