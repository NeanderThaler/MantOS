//! What calls 84 to 87 want from a station: scanning, joining a WPA2 network
//! and keeping the connection. The kernel's driver and the module use it.
//!
//! There is one session in an address space, as the nonce of the handshake has
//! one place.

use core::fmt::Write;

use mantos_core::net::wpa::{derive_pmk, wipe, Supplicant, WPA2_PSK_RSNE};
use mantos_core::wifi::{
    WifiCredentials, WifiNetwork, ERROR_DEVICE, ERROR_NO_ANSWER, ERROR_NO_NETWORK,
    ERROR_REFUSED, ERROR_UNSUPPORTED, ERROR_WRONG_PASSWORD, SECURITY_WPA2_PSK,
};

use crate::ieee80211::offers_wpa2_psk;
use crate::station::{may_transmit, Handshake, JoinError, Network, Networks, Station};
use crate::transport::Transport;

/// The capability bit of a network which wants a key.
const PRIVACY: u16 = 1 << 4;
/// Turns the signal to noise ratio of the firmware into a signal in dBm.
const NOISE_FLOOR: i16 = -95;

/// The nonce of the next handshake. Drawn before joining, as the supplicant
/// cannot be told that there is none.
static mut NONCE: [u8; 32] = [0; 32];

fn take_nonce(output: &mut [u8]) {
    // SAFETY: Only the one session draws and takes a nonce.
    let nonce = unsafe { &mut *core::ptr::addr_of_mut!(NONCE) };
    output.copy_from_slice(&nonce[..output.len()]);
    wipe(nonce);
}

pub struct Session<'a, T: Transport> {
    pub station: Station<'a, T>,
    pub networks: &'a mut Networks,
    /// The keys of the connection; dropping it wipes them.
    supplicant: Option<Supplicant>,
}

impl<'a, T: Transport> Session<'a, T>
where
    T::Error: core::fmt::Debug,
{
    pub fn new(station: Station<'a, T>, networks: &'a mut Networks) -> Self {
        Self { station, networks, supplicant: None }
    }

    /// Looks around, which ends a connection. Errors are reported and returned.
    pub fn look(&mut self, log: &mut impl Write) -> Result<(), i32> {
        self.station.leave(log);
        self.supplicant = None;
        self.networks.list.fill(None);
        self.station.scan(self.networks, log).map_err(|error| {
            let _ = writeln!(log, "wifi: {}", error.0);
            ERROR_DEVICE
        })
    }

    /// What has been heard, as programs see it. Returns how many entries of
    /// `output` were written.
    pub fn found(&self, output: &mut [WifiNetwork]) -> usize {
        let mut count = 0;
        for (network, entry) in self.networks.list.iter().flatten().zip(output) {
            *entry = describe(network);
            count += 1;
        }
        count
    }

    /// Connects with this password, which is wiped as soon as the key is
    /// derived. `random` fills the nonce from a hardware generator.
    pub fn join(
        &mut self,
        credentials: &mut WifiCredentials,
        random: impl FnOnce(&mut [u8]) -> bool,
        log: &mut impl Write,
    ) -> Result<[u8; 6], i32> {
        self.supplicant = None;
        let result = self.join_with(credentials, random, log);
        wipe(&mut credentials.password);
        result
    }

    fn join_with(
        &mut self,
        credentials: &mut WifiCredentials,
        random: impl FnOnce(&mut [u8]) -> bool,
        log: &mut impl Write,
    ) -> Result<[u8; 6], i32> {
        let name = credentials.ssid();
        let network = choose(self.networks, name)?;
        // Without random numbers the keys would not be secret.
        // SAFETY: As in `take_nonce`.
        if !random(unsafe { &mut *core::ptr::addr_of_mut!(NONCE) }) {
            let _ = writeln!(log, "wifi: not joined, the processor gives no random numbers");
            return Err(ERROR_DEVICE);
        }
        let mut key = derive_pmk(credentials.password(), name).ok_or(ERROR_DEVICE)?;
        wipe(&mut credentials.password);
        self.supplicant = Supplicant::new_with_expected(
            key,
            self.station.address,
            network.bssid,
            &WPA2_PSK_RSNE,
            &network.rsne[..network.rsne_length],
            take_nonce as fn(&mut [u8]),
        );
        wipe(&mut key);
        let supplicant = self.supplicant.as_mut().ok_or(ERROR_DEVICE)?;
        if let Err(error) = self.station.join(&network, &WPA2_PSK_RSNE, supplicant, log) {
            self.supplicant = None;
            let _ = writeln!(log, "wifi: not joined: {error:?}");
            return Err(match error {
                JoinError::NoAnswer => ERROR_NO_ANSWER,
                JoinError::Refused(_) => ERROR_REFUSED,
                JoinError::WrongPassword => ERROR_WRONG_PASSWORD,
                JoinError::Failed(_) => ERROR_DEVICE,
            });
        }
        Ok(network.bssid)
    }

    /// Reads what the stick sends between requests. `Ok(true)` if the
    /// connection was lost.
    pub fn listen(&mut self, log: &mut impl Write) -> Result<bool, ()> {
        self.poll_ethernet(log, |_| {})
    }

    /// Whether the connected station can submit one protected Ethernet frame.
    /// Check before each dequeue; false means leave frames queued and keep
    /// polling. This expires stale TX accounting but does not read USB events.
    pub fn ethernet_tx_ready(&mut self) -> bool {
        self.supplicant.is_some() && self.station.ethernet_tx_ready()
    }

    /// Submits one protected frame via USB; success is not an over-the-air ACK.
    /// After a readiness check, call this without another session operation in
    /// between. Bad frames and USB errors (including short writes) still fail.
    pub fn send_ethernet(&mut self, frame: &[u8]) -> Result<(), ()> {
        if self.supplicant.is_none() {
            return Err(());
        }
        self.station.send_ethernet(frame).map_err(|_| ())
    }

    /// Receives protected data, services rekeys and reports link loss.
    pub fn poll_ethernet(
        &mut self,
        log: &mut impl Write,
        mut receive: impl FnMut(&[u8]),
    ) -> Result<bool, ()> {
        let active = self.supplicant.is_some();
        let handshake = self.supplicant.as_mut().map(|keys| keys as &mut dyn Handshake);
        match self.station.poll_ethernet(handshake, log, |frame| {
            if active {
                receive(frame);
            }
        }) {
            Ok(Some(lost)) => {
                self.supplicant = None;
                let _ = writeln!(log, "wifi: connection lost: {lost:?}");
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(error) => {
                let _ = writeln!(log, "wifi: {}", error.0);
                Err(())
            }
        }
    }
}

/// What a scan has heard, as programs see it.
fn describe(network: &Network) -> WifiNetwork {
    let mut ssid = [0; 32];
    ssid[..network.ssid_length].copy_from_slice(&network.ssid[..network.ssid_length]);
    let channel = if network.frequency < 3000 {
        network.frequency.saturating_sub(2407) / 5
    } else {
        network.frequency.saturating_sub(5000) / 5
    };
    // Kinds of protection which the driver cannot use are not told apart.
    let security = if offers_wpa2_psk(&network.rsne[..network.rsne_length]) {
        SECURITY_WPA2_PSK
    } else if network.capabilities & PRIVACY != 0 {
        u32::MAX
    } else {
        0
    };
    WifiNetwork {
        ssid,
        bssid: network.bssid,
        ssid_length: network.ssid_length as u8,
        channel: channel as u8,
        rssi: network.snr.min(120) as i16 + NOISE_FLOOR,
        security,
    }
}

/// The access point of this name to use: 2.4 GHz first, then the strongest.
fn choose(networks: &Networks, name: &[u8]) -> Result<Network, i32> {
    let named = || {
        networks
            .list
            .iter()
            .flatten()
            .filter(|network| &network.ssid[..network.ssid_length] == name)
    };
    named()
        .filter(|network| {
            may_transmit(network.frequency)
                && offers_wpa2_psk(&network.rsne[..network.rsne_length])
        })
        .max_by_key(|network| (network.frequency < 3000, network.snr))
        .copied()
        .ok_or(if named().next().is_none() { ERROR_NO_NETWORK } else { ERROR_UNSUPPORTED })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(name: &[u8], frequency: u16, snr: u32, protected: bool) -> Network {
        let mut ssid = [0; 32];
        ssid[..name.len()].copy_from_slice(name);
        let mut rsne = [0; crate::ieee80211::MAX_RSNE];
        let mut rsne_length = 0;
        if protected {
            rsne_length = WPA2_PSK_RSNE.len();
            rsne[..rsne_length].copy_from_slice(&WPA2_PSK_RSNE);
        }
        Network {
            ssid,
            ssid_length: name.len(),
            bssid: [snr as u8; 6],
            frequency,
            snr,
            capabilities: 0,
            rsne,
            rsne_length,
        }
    }

    #[test]
    fn chooses_2_ghz_then_the_strongest() {
        let mut networks = Networks::new();
        networks.list[0] = Some(network(b"home", 5180, 60, true));
        networks.list[1] = Some(network(b"home", 2437, 20, true));
        networks.list[2] = Some(network(b"home", 2412, 30, true));
        assert_eq!(choose(&networks, b"home").map(|found| found.snr), Ok(30));
        assert_eq!(choose(&networks, b"other").map(|found| found.snr), Err(ERROR_NO_NETWORK));
        networks.list = [None; crate::station::MAX_NETWORKS];
        networks.list[0] = Some(network(b"home", 2412, 30, false));
        assert_eq!(choose(&networks, b"home").map(|found| found.snr), Err(ERROR_UNSUPPORTED));
    }

    #[test]
    fn describes_channel_signal_and_protection() {
        let described = describe(&network(b"home", 5180, 40, true));
        assert_eq!((described.channel, described.rssi), (36, -55));
        assert_eq!(described.security, SECURITY_WPA2_PSK);
        assert_eq!(describe(&network(b"a", 2412, 300, false)).rssi, 25);
    }
}
