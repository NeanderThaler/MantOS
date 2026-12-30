//! The test module as a driver of calls 84 to 87 without a stick, if it runs as
//! module `wifi`, and a program which makes those calls.

use core::fmt::Write;

use mantos_sdk as sdk;
use sdk::service::{Error, Service};
use sdk::wifi_driver::*;
use sdk::{WifiCredentials, WifiNetwork, WifiStatus};

use crate::usb::Line;

const AP: [u8; 6] = [2, 0, 0, 0, 0, 1];
/// The password which the tests give; no real one.
const PASSWORD: &[u8] = b"test-password";

fn request(operation: u32) -> WifiDriverRequest {
    WifiDriverRequest { version: WIFI_DRIVER_VERSION, operation, ..Default::default() }
}

fn status(serial: u32, state: u32, error: i32, active: Option<[u8; 6]>) {
    let mut record = request(WIFI_DRIVER_STATUS);
    record.serial = serial;
    record.state = state;
    record.error = error;
    record.connected = active.is_some() as u8;
    record.bssid = active.unwrap_or_default();
    wifi_driver(&record);
}

/// Answers what the network's name asks for.
pub fn serve(service: Service) -> u64 {
    if wifi_driver(&request(WIFI_DRIVER_ATTACH)) != 0 {
        return 1;
    }
    let mut network = WifiNetwork::EMPTY;
    network.ssid[..4].copy_from_slice(b"fake");
    network.ssid_length = 4;
    network.bssid = AP;
    let mut record = request(WIFI_DRIVER_NETWORKS);
    record.length = 1;
    record.buffer = &network as *const WifiNetwork as u64;
    wifi_driver(&record);
    status(0, sdk::WIFI_STATE_IDLE, 0, None);
    let mut buffer = [0u8; 64];
    loop {
        match service.receive(&mut buffer, 10) {
            Ok(request) => {
                let _ = request.reply(b"");
            }
            Err(Error::Timeout) => {}
            Err(Error::Ended) => return 0,
            Err(_) => return 1,
        }
        if service.alive().is_err() {
            return 1;
        }
        let mut credentials = WifiCredentials::EMPTY;
        let mut record = request(WIFI_DRIVER_TAKE);
        record.buffer = &mut credentials as *mut WifiCredentials as u64;
        let taken = wifi_driver(&record).max(0);
        let serial = (taken >> 8) as u32;
        match (taken & 0xff) as u32 {
            WIFI_COMMAND_SCAN => status(serial, sdk::WIFI_STATE_IDLE, 0, None),
            WIFI_COMMAND_CONNECT => match credentials.ssid() {
                b"crash" => sdk::exit(139),
                b"hang" => loop {
                    core::hint::spin_loop()
                },
                // Stays alive and never answers.
                b"mute" => {}
                _ if credentials.password() == PASSWORD => {
                    status(serial, sdk::WIFI_STATE_CONNECTED, 0, Some(AP))
                }
                _ => status(serial, sdk::WIFI_STATE_ERROR, sdk::WIFI_ERROR_WRONG_PASSWORD, None),
            },
            _ => {}
        }
    }
}

/// `wifi-probe status|scan|driver` or `wifi-probe join <name> <password>`, as
/// any program may call.
pub fn probe(what: &[u8]) -> u64 {
    let mut line = Line::new();
    match what {
        b"scan" => {
            let _ = write!(line, "wifi scan {}", sdk::wifi_scan());
        }
        b"join" => {
            let mut credentials = WifiCredentials::EMPTY;
            let mut password = [0; 64];
            let name = sdk::argument(2, &mut credentials.ssid).unwrap_or(0);
            let length = sdk::argument(3, &mut password).unwrap_or(0);
            credentials.ssid_length = name as u8;
            credentials.password = password;
            credentials.password_length = length as u8;
            credentials.security = sdk::WIFI_SECURITY_WPA2_PSK;
            let _ = write!(line, "wifi join {}", sdk::wifi_connect(&credentials));
        }
        b"driver" => {
            let result = wifi_driver(&request(WIFI_DRIVER_ATTACH));
            let _ = write!(line, "wifi driver {result}");
        }
        _ => {
            let mut status = WifiStatus::EMPTY;
            sdk::wifi_status(&mut status);
            let _ = write!(
                line,
                "wifi state {} error {} count {} active {}",
                status.state, status.error, status.count, status.active as i32
            );
        }
    }
    let _ = line.write_str("\n");
    sdk::write_str(core::str::from_utf8(line.bytes()).unwrap_or(""));
    0
}
