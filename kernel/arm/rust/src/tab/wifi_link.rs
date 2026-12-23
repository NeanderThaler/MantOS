//! A joined WPA2 network as an Ethernet adapter. The firmware has no supplicant,
//! so the handshake runs here, at joining and whenever the access point renews
//! the group key.

use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use mantos_core::net::wpa::{Supplicant, MAX_REPLY};
use mantos_core::{Ethernet, EthernetError};

use super::wifi::{Device, Error};
use super::{mct, Mmio};
use crate::usb;

/// What the station offers: WPA2 with a password, and AES for all frames.
const SECURITY: [u8; 22] = [
    0x30, 0x14, 0x01, 0x00, 0x00, 0x0f, 0xac, 0x04, 0x01, 0x00, 0x00, 0x0f, 0xac, 0x04, 0x01,
    0x00, 0x00, 0x0f, 0xac, 0x02, 0x00, 0x00,
];
const WPA2_PSK: u32 = 0x80;
const AES: u32 = 4;
const EAPOL: [u8; 2] = [0x88, 0x8e];
const JOIN_MICROS: u32 = 10_000_000;

pub struct Link<'a> {
    device: Device<'a>,
    pmk: [u8; 32],
    supplicant: Option<Supplicant>,
    /// Whether the access point has given the keys.
    secured: bool,
}

fn now() -> u32 {
    // SAFETY: The timer's registers are mapped at their physical address.
    mct::Mct::new(unsafe { Mmio::new(mct::BASE) }).micros() as u32
}

/// Bytes for the handshake's nonce. They must not repeat; they are not secret,
/// so the timer, which runs since power-on, is enough.
fn nonce(buffer: &mut [u8]) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let mut state = now() ^ COUNT.fetch_add(1, Relaxed).wrapping_mul(0x9e37_79b9) | 1;
    for byte in buffer {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = (state ^ now()) as u8;
    }
}

impl<'a> Link<'a> {
    /// Joins the network and logs in with `pmk`, the key derived from its
    /// password. `tick` is called while waiting.
    pub fn join(
        log: &mut impl Write,
        mut device: Device<'a>,
        ssid: &[u8],
        pmk: [u8; 32],
        tick: fn(),
    ) -> Result<Self, Error> {
        // The firmware must not move to another access point by itself: its
        // handshake would be lost. A lost link joins again instead.
        device.set_int("roam_off", 1)?;
        device.set_int("wpa_auth", WPA2_PSK)?;
        device.set_int("wsec", AES)?;
        device.set_int("auth", 0)?;
        device.set("wpaie", &SECURITY)?;
        device.join(ssid)?;
        let _ = writeln!(log, "Wi-Fi: joining");
        let mut link = Self {
            device,
            pmk,
            supplicant: None,
            secured: false,
        };
        let start = now();
        let mut frame = [0; 1600];
        let mut associated = false;
        while !link.secured {
            tick();
            match link.device.receive(&mut frame) {
                Ok(Some(length)) => link.handshake(log, &frame[..length]),
                Ok(None) => {}
                Err(_) => return Err(Error::Invalid("receiving failed while joining")),
            }
            if link.device.connected() && !associated {
                associated = true;
                let _ = writeln!(log, "Wi-Fi: associated, waiting for the handshake");
            }
            if now().wrapping_sub(start) > JOIN_MICROS {
                return Err(Error::Timeout(if associated {
                    "no WPA2 handshake; is the password right?"
                } else {
                    "the network did not accept the join"
                }));
            }
        }
        let _ = writeln!(log, "Wi-Fi: logged in");
        Ok(link)
    }

    /// Answers an EAPOL frame from the access point. Others are ignored.
    fn handshake(&mut self, log: &mut impl Write, frame: &[u8]) {
        if frame.len() < 18 || frame[12..14] != EAPOL {
            return;
        }
        let mut access_point = [0; 6];
        access_point.copy_from_slice(&frame[6..12]);
        let own = self.device.mac();
        if self.supplicant.is_none() {
            self.supplicant = Supplicant::new(self.pmk, own, access_point, &SECURITY, nonce);
        }
        let Some(supplicant) = self.supplicant.as_mut() else {
            return;
        };
        let mut reply = [0; 14 + MAX_REPLY];
        let response = match supplicant.receive(&frame[14..], &mut reply[14..]) {
            Ok(response) => response,
            Err(error) => {
                let _ = writeln!(log, "Wi-Fi: handshake message ignored: {error:?}");
                return;
            }
        };
        reply[..6].copy_from_slice(&access_point);
        reply[6..12].copy_from_slice(&own);
        reply[12..14].copy_from_slice(&EAPOL);
        if self
            .device
            .transmit_frame(&reply[..14 + response.reply_length])
            .is_err()
        {
            let _ = writeln!(log, "Wi-Fi: handshake reply not sent");
        }
        let mut installed = Ok(());
        if let Some(key) = response.pairwise {
            installed = self.device.install_key(0, &key, Some(access_point), 0);
        }
        if let Some(group) = response.group {
            installed = installed.and_then(|()| {
                self.device
                    .install_key(group.index, &group.key, None, group.rsc)
            });
            self.secured = installed.is_ok();
        }
        if let Err(error) = installed {
            let _ = writeln!(log, "Wi-Fi: keys refused: {error:?}");
        }
    }
}

impl Ethernet for Link<'_> {
    type Error = usb::Error;

    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<usb::Error>> {
        match self.device.receive(buffer)? {
            Some(length) if buffer[..length].get(12..14) == Some(&EAPOL[..]) => {
                self.handshake(&mut crate::console::Console, &buffer[..length]);
                Ok(None)
            }
            received => Ok(received),
        }
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<usb::Error>> {
        self.device.transmit_frame(frame)
    }
}

impl crate::network::Adapter for Link<'_> {
    fn link(&mut self) -> Result<bool, usb::Error> {
        Ok(self.device.connected())
    }
}
