//! Scanning for networks: the `escan` request and its results.
//!
//! The layouts are those of Linux's `brcmfmac` (`fwil_types.h`, `scan_param.c`):
//! Copyright (c) 2010 Broadcom Corporation
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
//! SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
//! OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
//! CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

use core::fmt;

pub const MAX_NETWORKS: usize = 64;
/// Offset of the first network in the data of a result event.
const FIRST: usize = 12;
/// The fixed part of a network's record, before its information elements.
const RECORD: usize = 126;
const PRIVACY: u16 = 1 << 4;

/// An active scan of all channels of all networks (`brcmf_escan_params_le`,
/// version 1).
pub fn request(sync_id: u16) -> [u8; 72] {
    let mut params = [0; 72];
    params[..4].copy_from_slice(&1u32.to_le_bytes()); // version
    params[4..6].copy_from_slice(&1u16.to_le_bytes()); // start
    params[6..8].copy_from_slice(&sync_id.to_le_bytes());
    // An empty SSID at 8..44, then every BSSID.
    params[44..50].fill(0xff);
    params[50] = 2; // any kind of network
    params[51] = 0; // active
                    // Probes per channel, dwell times: the firmware's defaults.
    params[52..68].fill(0xff);
    // All channels: no list.
    params
}

/// What a network asks for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Security(pub u8);

impl Security {
    pub const WEP: u8 = 1;
    pub const WPA_PSK: u8 = 2;
    pub const WPA2_PSK: u8 = 4;
    pub const WPA3_SAE: u8 = 8;
    /// 802.1X, of WPA or WPA2.
    pub const ENTERPRISE: u8 = 16;
    pub const OWE: u8 = 32;

    pub fn has(self, kind: u8) -> bool {
        self.0 & kind != 0
    }
}

impl fmt::Display for Security {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = ["WEP", "WPA-PSK", "WPA2-PSK", "WPA3-SAE", "802.1X", "OWE"];
        let mut between = "";
        for (bit, name) in names.iter().enumerate() {
            if self.0 & 1 << bit != 0 {
                write!(f, "{between}{name}")?;
                between = "+";
            }
        }
        if self.0 == 0 {
            f.write_str("open")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Network {
    pub bssid: [u8; 6],
    ssid: [u8; 32],
    ssid_length: u8,
    pub channel: u8,
    /// In dBm.
    pub rssi: i16,
    pub security: Security,
}

impl Network {
    const NONE: Self = Self {
        bssid: [0; 6],
        ssid: [0; 32],
        ssid_length: 0,
        channel: 0,
        rssi: 0,
        security: Security(0),
    };

    /// Empty for a hidden network.
    pub fn ssid(&self) -> &[u8] {
        let ssid = &self.ssid[..usize::from(self.ssid_length)];
        if ssid.iter().all(|&byte| byte == 0) {
            &[]
        } else {
            ssid
        }
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ssid().is_empty() {
            f.write_str("<hidden>")?;
        } else {
            f.write_str("\"")?;
            for byte in self
                .ssid()
                .iter()
                .flat_map(|&byte| core::ascii::escape_default(byte))
            {
                fmt::Write::write_char(f, char::from(byte))?;
            }
            f.write_str("\"")?;
        }
        let [a, b, c, d, e, g] = self.bssid;
        write!(
            f,
            " ch {} {} dBm {} {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}",
            self.channel, self.rssi, self.security
        )
    }
}

/// The networks of one scan, one entry per BSSID.
pub struct Networks {
    list: [Network; MAX_NETWORKS],
    count: usize,
}

impl Networks {
    pub const fn new() -> Self {
        Self {
            list: [Network::NONE; MAX_NETWORKS],
            count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.count = 0;
    }

    pub fn list(&self) -> &[Network] {
        &self.list[..self.count]
    }

    /// Takes the data of a partial result event. Broken records are ignored.
    pub fn add(&mut self, result: &[u8]) {
        let Some(found) = result.get(FIRST..).and_then(parse) else {
            return;
        };
        let count = self.count;
        if let Some(known) = self.list[..count]
            .iter_mut()
            .find(|known| known.bssid == found.bssid)
        {
            known.rssi = known.rssi.max(found.rssi);
            if known.ssid().is_empty() {
                known.ssid = found.ssid;
                known.ssid_length = found.ssid_length;
            }
        } else if let Some(free) = self.list.get_mut(count) {
            *free = found;
            self.count += 1;
        }
    }
}

fn parse(record: &[u8]) -> Option<Network> {
    let half = |at: usize| Some(u16::from_le_bytes(record.get(at..at + 2)?.try_into().ok()?));
    let word = |at: usize| Some(u32::from_le_bytes(record.get(at..at + 4)?.try_into().ok()?));
    let length = usize::try_from(word(4)?).ok()?;
    let record = record.get(..length).filter(|_| length >= RECORD)?;
    let ssid_length = record[18].min(32);
    let elements_at = usize::from(half(116)?);
    let elements_length = usize::try_from(word(120)?).ok()?;
    let elements = record.get(elements_at..)?.get(..elements_length)?;
    // The channel of 802.11n, else the one of the channel specification.
    let channel = match record[88] {
        0 => record[72],
        channel => channel,
    };
    let mut ssid = [0; 32];
    ssid.copy_from_slice(&record[19..51]);
    Some(Network {
        bssid: record[8..14].try_into().ok()?,
        ssid,
        ssid_length,
        channel,
        rssi: half(78)? as i16,
        security: security(half(16)?, elements),
    })
}

/// From the capability field and the RSN and WPA information elements.
fn security(capability: u16, mut elements: &[u8]) -> Security {
    let mut found = 0;
    while let [id, length, rest @ ..] = elements {
        let Some(body) = rest.get(..usize::from(*length)) else {
            break;
        };
        elements = &rest[usize::from(*length)..];
        match (*id, body) {
            (48, body) => found |= key_management(body, [0x00, 0x0f, 0xac], false),
            (221, [0x00, 0x50, 0xf2, 1, body @ ..]) => {
                found |= key_management(body, [0x00, 0x50, 0xf2], true)
            }
            _ => {}
        }
    }
    if found == 0 && capability & PRIVACY != 0 {
        found = Security::WEP;
    }
    Security(found)
}

/// The key management suites of an RSN or WPA element's body.
fn key_management(body: &[u8], oui: [u8; 3], wpa: bool) -> u8 {
    // Version, group cipher, then the count and list of pairwise ciphers.
    let Some(pairwise) = body.get(6..8) else {
        return 0;
    };
    let mut at = 8 + 4 * usize::from(u16::from_le_bytes([pairwise[0], pairwise[1]]));
    let Some(count) = body.get(at..at + 2) else {
        return 0;
    };
    let count = usize::from(u16::from_le_bytes([count[0], count[1]]));
    at += 2;
    let mut found = 0;
    for suite in body[at..].chunks_exact(4).take(count) {
        if suite[..3] != oui {
            continue;
        }
        found |= match suite[3] {
            1 | 3 | 5 => Security::ENTERPRISE,
            2 | 4 | 6 if wpa => Security::WPA_PSK,
            2 | 4 | 6 => Security::WPA2_PSK,
            8 | 9 => Security::WPA3_SAE,
            18 => Security::OWE,
            _ => 0,
        };
    }
    found
}

#[cfg(test)]
pub(super) mod tests {
    extern crate std;

    use std::string::ToString;
    use std::vec::Vec;

    use super::*;

    /// The data of a result event for one network.
    pub fn result(bssid: u8, ssid: &[u8], channel: u8, rssi: i16, elements: &[u8]) -> Vec<u8> {
        let mut record = std::vec![0; 128];
        let length = 128 + elements.len();
        record[4..8].copy_from_slice(&(length as u32).to_le_bytes());
        record[8..14].fill(bssid);
        record[16..18].copy_from_slice(&PRIVACY.to_le_bytes());
        record[18] = ssid.len() as u8;
        record[19..19 + ssid.len()].copy_from_slice(ssid);
        record[72] = channel;
        record[78..80].copy_from_slice(&rssi.to_le_bytes());
        record[116..118].copy_from_slice(&128u16.to_le_bytes());
        record[120..124].copy_from_slice(&(elements.len() as u32).to_le_bytes());
        record.extend_from_slice(elements);
        let mut data = std::vec![0; FIRST];
        data.extend(record);
        data
    }

    pub const RSN_PSK: &[u8] = &[
        48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
    ];

    #[test]
    fn lists_each_network_once_with_its_strongest_signal() {
        let mut networks = Networks::new();
        networks.add(&result(1, b"", 36, -70, RSN_PSK));
        networks.add(&result(1, b"home", 36, -50, RSN_PSK));
        networks.add(&result(2, b"caf\xc3\xa9", 6, -80, &[]));
        let list = networks.list();
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0].to_string(),
            "\"home\" ch 36 -50 dBm WPA2-PSK 01:01:01:01:01:01"
        );
        assert_eq!(
            list[1].to_string(),
            "\"caf\\xc3\\xa9\" ch 6 -80 dBm WEP 02:02:02:02:02:02"
        );
    }

    #[test]
    fn reads_the_security_of_mixed_networks() {
        let wpa = [
            221, 22, 0, 0x50, 0xf2, 1, 1, 0, 0, 0x50, 0xf2, 2, 1, 0, 0, 0x50, 0xf2, 2, 1, 0, 0,
            0x50, 0xf2, 2,
        ];
        let sae = [
            48, 24, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 2, 0, 0, 0x0f, 0xac, 2, 0,
            0x0f, 0xac, 8, 0, 0,
        ];
        assert_eq!(security(PRIVACY, &wpa).to_string(), "WPA-PSK");
        assert_eq!(security(PRIVACY, &sae).to_string(), "WPA2-PSK+WPA3-SAE");
        assert_eq!(security(0, &[]).to_string(), "open");
        // Truncated elements are not read past their end.
        assert_eq!(security(0, &sae[..12]).to_string(), "open");
        assert_eq!(
            security(0, &[48, 8, 1, 0, 0, 0x0f, 0xac, 4, 9, 0]).to_string(),
            "open"
        );
    }

    #[test]
    fn ignores_records_which_point_outside_themselves() {
        let mut networks = Networks::new();
        let good = result(1, b"a", 1, -40, RSN_PSK);
        let mut long = good.clone();
        long[FIRST + 4..FIRST + 8].copy_from_slice(&1000u32.to_le_bytes());
        let mut elements = good.clone();
        elements[FIRST + 120] = 200;
        for broken in [&long[..], &elements, &good[..FIRST + 100], &[]] {
            networks.add(broken);
        }
        assert!(networks.list().is_empty());
    }
}
