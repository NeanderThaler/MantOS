//! Nonblocking wireless requests shared by user programs and the Wi-Fi thread.

use mantos_core::runtime::Target;
use mantos_core::switching::Hardware;
use mantos_core::wifi::{
    WifiCredentials, WifiNetwork, WifiStatus, MAX_NETWORKS, STATE_CONNECTING, STATE_IDLE,
    STATE_SCANNING, STATE_UNAVAILABLE, SECURITY_WPA2_PSK,
};
#[cfg(wifi_firmware)]
use mantos_core::wifi::{STATE_CONNECTED, STATE_ERROR};

use crate::process::Pi;
use crate::sched;

#[derive(Clone, Copy)]
pub enum Command {
    None,
    Scan,
    Connect(WifiCredentials),
}

struct Control {
    status: WifiStatus,
    networks: [WifiNetwork; MAX_NETWORKS],
    command: Command,
}

impl Control {
    const fn new() -> Self {
        Self {
            status: WifiStatus {
                state: if cfg!(wifi_firmware) { STATE_IDLE } else { STATE_UNAVAILABLE },
                error: 0,
                count: 0,
                active: u32::MAX,
            },
            networks: [WifiNetwork::EMPTY; MAX_NETWORKS],
            command: Command::None,
        }
    }
}

static mut CONTROL: Control = Control::new();

fn locked<R>(operation: impl FnOnce(&mut Control) -> R) -> R {
    let saved = Pi::interrupt_save();
    let result = operation(unsafe { &mut *core::ptr::addr_of_mut!(CONTROL) });
    Pi::interrupt_restore(saved);
    result
}

/// Reports Wi-Fi as unavailable from now on: its firmware could not be read.
#[cfg(wifi_firmware_card)]
pub fn disable() {
    locked(|control| {
        control.status.state = STATE_UNAVAILABLE;
        control.command = Command::None;
    });
}

fn busy(control: &Control) -> bool {
    matches!(control.status.state, STATE_SCANNING | STATE_CONNECTING)
        || !matches!(control.command, Command::None)
}

/// Queues a scan without waiting for the firmware.
pub fn scan() -> u64 {
    let result = locked(|control| {
        if control.status.state == STATE_UNAVAILABLE {
            return -1i64;
        }
        if busy(control) {
            return -2i64;
        }
        control.status.state = STATE_SCANNING;
        control.status.error = 0;
        control.status.active = u32::MAX;
        control.command = Command::Scan;
        0
    });
    if result == 0 {
        sched::notify(mantos_core::sched::EVENT_OTHER);
    }
    result as u64
}

/// Copies the latest scan, up to the caller's capacity.
pub fn networks(address: u64, capacity: u64) -> u64 {
    let capacity = capacity.min(MAX_NETWORKS as u64) as usize;
    let result = locked(|control| {
        let count = control.status.count.min(MAX_NETWORKS as u32) as usize;
        let count = count.min(capacity);
        if count != 0 {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    control.networks.as_ptr().cast::<u8>(),
                    count * core::mem::size_of::<WifiNetwork>(),
                )
            };
            if !Pi::copy_to_user(address, bytes) {
                return -4i64;
            }
        }
        count as i64
    });
    result as u64
}

/// Queues a WPA2 connection after copying and validating the credentials.
pub fn connect(address: u64) -> u64 {
    let mut credentials = WifiCredentials::EMPTY;
    let copied = {
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                core::ptr::addr_of_mut!(credentials).cast::<u8>(),
                core::mem::size_of::<WifiCredentials>(),
            )
        };
        Pi::copy_from_user(address, bytes)
    };
    if !copied
        || credentials.ssid_length == 0
        || usize::from(credentials.ssid_length) > credentials.ssid.len()
        || !(8..=63).contains(&credentials.password_length)
        || credentials.security != SECURITY_WPA2_PSK
    {
        credentials.password.fill(0);
        return (-1i64) as u64;
    }
    let result = locked(|control| {
        if control.status.state == STATE_UNAVAILABLE {
            return -1i64;
        }
        if busy(control) {
            return -2i64;
        }
        control.status.state = STATE_CONNECTING;
        control.status.error = 0;
        control.status.active = u32::MAX;
        control.command = Command::Connect(credentials);
        0
    });
    credentials.password.fill(0);
    if result == 0 {
        sched::notify(mantos_core::sched::EVENT_OTHER);
    }
    result as u64
}

/// Copies the current state without touching the wireless hardware.
pub fn status(address: u64) -> u64 {
    let result = locked(|control| {
        let bytes = unsafe {
            core::slice::from_raw_parts(
                core::ptr::addr_of!(control.status).cast::<u8>(),
                core::mem::size_of::<WifiStatus>(),
            )
        };
        if Pi::copy_to_user(address, bytes) { 0 } else { -4 }
    });
    result as u64
}

pub fn command_pending() -> bool {
    locked(|control| !matches!(control.command, Command::None))
}

pub fn find_network(ssid: &[u8]) -> Option<usize> {
    locked(|control| {
        let count = control.status.count.min(MAX_NETWORKS as u32) as usize;
        control.networks[..count]
            .iter()
            .position(|network| network.ssid() == ssid)
    })
}

#[cfg(wifi_firmware)]
pub fn connect_started() {
    locked(|control| {
        control.status.state = STATE_CONNECTING;
        control.status.error = 0;
        control.status.active = u32::MAX;
    });
    sched::notify(mantos_core::sched::EVENT_OTHER);
}

pub fn take_command() -> Command {
    locked(|control| {
        let command = control.command;
        if let Command::Connect(ref mut credentials) = control.command {
            credentials.password.fill(0);
        }
        control.command = Command::None;
        command
    })
}

#[cfg(wifi_firmware)]
pub fn scan_finished(found: &[crate::tab::wifi::Network], error: i32) {
    locked(|control| {
        control.status.count = found.len().min(MAX_NETWORKS) as u32;
        for (output, network) in control.networks.iter_mut().zip(found) {
            *output = WifiNetwork {
                ssid: {
                    let mut bytes = [0; 32];
                    let ssid = network.ssid();
                    bytes[..ssid.len().min(32)].copy_from_slice(&ssid[..ssid.len().min(32)]);
                    bytes
                },
                bssid: network.bssid,
                ssid_length: network.ssid().len().min(32) as u8,
                channel: network.channel,
                rssi: network.rssi,
                security: u32::from(network.security.0),
            };
        }
        control.status.state = if error == 0 { STATE_IDLE } else { STATE_ERROR };
        control.status.error = error;
    });
    sched::notify(mantos_core::sched::EVENT_OTHER);
}

#[cfg(wifi_firmware)]
pub fn connect_finished(result: Result<(), i32>, active: Option<usize>) {
    locked(|control| {
        control.status.state = if result.is_ok() { STATE_CONNECTED } else { STATE_ERROR };
        control.status.error = result.err().unwrap_or(0);
        control.status.active = active.map_or(u32::MAX, |index| index as u32);
    });
    sched::notify(mantos_core::sched::EVENT_OTHER);
}

#[cfg(wifi_firmware)]
pub fn link_lost() {
    locked(|control| {
        if control.status.state == STATE_CONNECTED && matches!(control.command, Command::None) {
            control.status.state = STATE_IDLE;
            control.status.error = -4;
            control.status.active = u32::MAX;
        }
    });
    sched::notify(mantos_core::sched::EVENT_OTHER);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_sizes_are_fixed() {
        assert_eq!(core::mem::size_of::<WifiNetwork>(), 48);
        assert_eq!(core::mem::size_of::<WifiCredentials>(), 104);
        assert_eq!(core::mem::size_of::<WifiStatus>(), 16);
    }
}
