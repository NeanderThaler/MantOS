//! Legacy 2.4 GHz open-system authentication and WPA2-PSK association frames.

use crate::beacon::parse_beacon;

// RSN v1, CCMP group and pairwise cipher, PSK AKM, no PMF capabilities.
pub const RSN: [u8; 22] = [
    48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0,
];
const RATES: [u8; 16] = [1, 8, 2, 4, 11, 22, 12, 18, 24, 36, 50, 4, 48, 72, 96, 108];

pub fn basic_response_rates(mut elements: &[u8]) -> u16 {
    let legacy = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];
    let mut mask = 1;
    while let [id, len, ..] = elements {
        let Some((element, rest)) = elements[2..].split_at_checked(usize::from(*len)) else {
            break;
        };
        if matches!(*id, 1 | 50) {
            for &rate in element.iter().filter(|rate| *rate & 0x80 != 0) {
                if let Some(index) = legacy.iter().position(|&value| value == rate & 0x7f) {
                    mask |= 1 << index;
                }
            }
        }
        elements = rest;
    }
    mask & 0x015f
}

fn header(frame: &mut [u8], subtype: u8, own: [u8; 6], ap: [u8; 6], seq: u16) {
    frame[..24].fill(0);
    frame[0] = subtype;
    frame[4..10].copy_from_slice(&ap);
    frame[10..16].copy_from_slice(&own);
    frame[16..22].copy_from_slice(&ap);
    frame[22..24].copy_from_slice(&(seq << 4).to_le_bytes());
}

pub fn candidate(frame: &[u8], ssid: &[u8], channel: u8) -> Option<[u8; 6]> {
    let beacon = parse_beacon(frame).ok()?;
    if beacon.ssid != ssid
        || !beacon.privacy
        || beacon.ds_channel.is_some_and(|c| c != channel)
        || beacon.bssid == [0; 6]
        || beacon.bssid[0] & 1 != 0
    {
        return None;
    }
    let mut elements = &frame[crate::beacon::BEACON_FIXED_LEN..];
    while let [id, length, ..] = elements {
        let end = 2 + usize::from(*length);
        let value = elements.get(2..end)?;
        if *id == 48 && supported_rsn(value) {
            return Some(beacon.bssid);
        }
        elements = &elements[end..];
    }
    None
}

fn supported_rsn(mut value: &[u8]) -> bool {
    if !value.starts_with(&RSN[2..8]) {
        return false;
    }
    value = &value[6..];
    for suite in [[0, 15, 172, 4], [0, 15, 172, 2]] {
        let Some((&[lo, hi], tail)) = value.split_first_chunk::<2>() else {
            return false;
        };
        let count = usize::from(u16::from_le_bytes([lo, hi]));
        let Some((list, remainder)) = tail.split_at_checked(count * 4) else {
            return false;
        };
        if !list.chunks_exact(4).any(|item| item == suite) {
            return false;
        }
        value = remainder;
    }
    // Management frame protection is not implemented in this diagnostic.
    value.first().is_none_or(|bits| bits & (1 << 6) == 0)
}

pub fn authentication(own: [u8; 6], ap: [u8; 6]) -> [u8; 30] {
    let mut frame = [0; 30];
    header(&mut frame, 0xb0, own, ap, 1);
    frame[26] = 1;
    frame
}

pub fn association(own: [u8; 6], ap: [u8; 6], ssid: &[u8], out: &mut [u8]) -> Option<usize> {
    if !(1..=32).contains(&ssid.len()) {
        return None;
    }
    let end = 30 + ssid.len() + RATES.len() + RSN.len();
    let out = out.get_mut(..end)?;
    header(out, 0, own, ap, 2);
    out[24..30].copy_from_slice(&[0x11, 0, 10, 0, 0, ssid.len() as u8]);
    let at = 30 + ssid.len();
    out[30..at].copy_from_slice(ssid);
    out[at..at + RATES.len()].copy_from_slice(&RATES);
    out[at + RATES.len()..].copy_from_slice(&RSN);
    Some(end)
}

pub fn response(frame: &[u8], own: [u8; 6], ap: [u8; 6], auth: bool) -> Option<u16> {
    if frame.len() < 30
        || frame[0] != if auth { 0xb0 } else { 0x10 }
        || frame[4..10] != own
        || frame[10..16] != ap
        || frame[16..22] != ap
        || (auth && frame[24..28] != [0, 0, 2, 0])
    {
        return None;
    }
    let offset = if auth { 28 } else { 26 };
    Some(u16::from_le_bytes([frame[offset], frame[offset + 1]]))
}

const EAPOL_SNAP: [u8; 8] = [0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e];

/// A repeat of the accepted association response, not a new exchange.
pub fn retried_association(frame: &[u8], own: [u8; 6], ap: [u8; 6], sequence: [u8; 2]) -> bool {
    response(frame, own, ap, false) == Some(0)
        && frame[1] & 0x08 != 0
        && frame[22..24] == sequence
}

/// Extract a plaintext EAPOL payload from the associated AP only.
pub fn eapol_payload(frame: &[u8], own: [u8; 6], ap: [u8; 6]) -> Option<&[u8]> {
    let header = match frame.first() {
        Some(0x08) => 24,
        Some(0x88) => 26,
        _ => return None,
    };
    // Address 2 is the AP. Address 3 is the Ethernet source, which can be
    // a separate authenticator behind the AP.
    if frame.len() < header + 8
        || frame[1] & 0xc7 != 2
        || frame[22] & 15 != 0
        || frame[4..10] != own
        || frame[10..16] != ap
        || frame[header..header + 8] != EAPOL_SNAP
    {
        return None;
    }
    Some(&frame[header + 8..])
}

/// Encode an unprotected station-to-AP EAPOL data frame.
pub fn write_eapol(
    out: &mut [u8],
    own: [u8; 6],
    ap: [u8; 6],
    seq: u16,
    payload: &[u8],
) -> Option<usize> {
    let end = 32usize.checked_add(payload.len())?;
    let out = out.get_mut(..end)?;
    header(out, 0x08, own, ap, seq & 0x0fff);
    out[1] = 1; // To DS.
    out[24..32].copy_from_slice(&EAPOL_SNAP);
    out[32..].copy_from_slice(payload);
    Some(end)
}

/// Recognize an unprotected EAPOL-Key message 1 from the associated AP.
pub fn starts_four_way_handshake(frame: &[u8], own: [u8; 6], ap: [u8; 6]) -> bool {
    let Some(key) = eapol_payload(frame, own, ap).filter(|key| key.len() >= 99) else {
        return false;
    };
    let length = usize::from(u16::from_be_bytes([key[2], key[3]]));
    let info = u16::from_be_bytes([key[5], key[6]]);
    let data_length = usize::from(u16::from_be_bytes([key[97], key[98]]));
    matches!(key[0], 1 | 2 | 3)
        && key[1] == 3
        && key[4] == 2
        && info == 0x008a
        && length == 95 + data_length
        && key.len() >= 4 + length
        && key[17..49].iter().any(|byte| *byte != 0)
}

/// Identify a protected infrastructure data MPDU with a CCMP header.
pub fn protected_data(frame: &[u8], own: [u8; 6], ap: [u8; 6]) -> bool {
    let header = match frame.first() {
        Some(0x08) => 24,
        Some(0x88) => 26,
        _ => return false,
    };
    frame.len() > header + 16
        && frame[1] & 0xc7 == 0x42
        && (frame[4..10] == own || frame[4] & 1 != 0)
        && frame[10..16] == ap
        && frame[header + 2] == 0
        && frame[header + 3] & 0x3f == 0x20
        && frame.get(header + 8..header + 14) == Some(&[0xaa, 0xaa, 3, 0, 0, 0][..])
}

#[cfg(test)]
mod tests {
    use super::*;
    const OWN: [u8; 6] = [2; 6];
    const AP: [u8; 6] = [4; 6];

    #[test]
    fn response_rates_use_supported_basic_rates_from_both_elements() {
        assert_eq!(basic_response_rates(&[1, 4, 0x84, 11, 0x92, 0xff, 50, 2, 0x98, 0xb0]), 0x143);
        assert_eq!(basic_response_rates(&[1, 3, 0x84]), 1);
    }

    #[test]
    fn association_retry_requires_same_peer_sequence_and_retry_bit() {
        let mut frame = [0; 30];
        frame[0] = 0x10;
        frame[4..10].copy_from_slice(&OWN);
        frame[10..16].copy_from_slice(&AP);
        frame[16..22].copy_from_slice(&AP);
        frame[22..24].copy_from_slice(&[0x20, 1]);
        assert!(!retried_association(&frame, OWN, AP, [0x20, 1]));
        frame[1] = 8;
        assert!(retried_association(&frame, OWN, AP, [0x20, 1]));
        assert!(!retried_association(&frame, OWN, AP, [0x10, 1]));
        assert!(!retried_association(&frame, OWN, [6; 6], [0x20, 1]));
    }

    #[test]
    fn protected_data_requires_matching_transmitter_and_decrypted_payload() {
        let mut frame = [0; 48];
        frame[..2].copy_from_slice(&[8, 0x42]);
        frame[4..10].copy_from_slice(&OWN);
        frame[10..16].copy_from_slice(&AP);
        frame[27] = 0x20;
        frame[32..38].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
        assert!(protected_data(&frame, OWN, AP));
        assert!(!protected_data(&frame, OWN, [6; 6]));
        frame[32] = 0x19;
        assert!(!protected_data(&frame, OWN, AP));
    }

    #[test]
    fn eapol_tx_uses_to_ds_and_refuses_small_buffers() {
        let mut bytes = [0; 36];
        assert_eq!(write_eapol(&mut bytes[..34], OWN, AP, 3, b"key"), None);
        assert_eq!(write_eapol(&mut bytes, OWN, AP, 3, b"key"), Some(35));
        assert_eq!(&bytes[..2], &[8, 1]);
        assert_eq!(&bytes[4..10], &AP);
        assert_eq!(&bytes[10..16], &OWN);
        assert_eq!(&bytes[22..24], &[48, 0]);
        assert_eq!(
            &bytes[24..35],
            &[170, 170, 3, 0, 0, 0, 136, 142, b'k', b'e', b'y']
        );
        assert_eq!(eapol_payload(&bytes[..35], OWN, AP), None);
    }

    #[test]
    fn only_recognizes_wpa2_message_one_from_the_associated_peer() {
        let mut frame = [0; 24 + 8 + 103];
        frame[0] = 0x08;
        frame[1] = 2;
        frame[4..10].copy_from_slice(&OWN);
        frame[10..16].copy_from_slice(&AP);
        frame[16..22].copy_from_slice(&AP);
        frame[24..32].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e]);
        frame[32..39].copy_from_slice(&[2, 3, 0, 99, 2, 0, 0x8a]);
        frame[32 + 17] = 1;
        frame[32 + 98] = 4;
        assert!(starts_four_way_handshake(&frame, OWN, AP));
        frame[16..22].copy_from_slice(&[6; 6]);
        assert!(starts_four_way_handshake(&frame, OWN, AP));
        assert!(!starts_four_way_handshake(
            &frame[..frame.len() - 1],
            OWN,
            AP
        ));
        assert!(!starts_four_way_handshake(&frame, OWN, [6; 6]));
        frame[37] = 1; // MIC present: not message 1.
        assert!(!starts_four_way_handshake(&frame, OWN, AP));
    }

    #[test]
    fn requires_ccmp_psk_without_required_management_protection() {
        assert!(supported_rsn(&RSN[2..]));
        assert!(!supported_rsn(&RSN[2..17]));
        let mut rsn = RSN;
        rsn[20] = 0x40;
        assert!(!supported_rsn(&rsn[2..]));
        rsn[20] = 0;
        rsn[19] = 8;
        assert!(!supported_rsn(&rsn[2..]));
    }

    #[test]
    fn authenticates_only_matching_peer_and_transaction() {
        let mut frame = authentication(AP, OWN);
        frame[16..22].copy_from_slice(&AP);
        assert_eq!(response(&frame, OWN, AP, true), None);
        frame[26] = 2;
        frame[28] = 13;
        assert_eq!(response(&frame, OWN, AP, true), Some(13));
        assert_eq!(response(&frame, [6; 6], AP, true), None);
    }

    #[test]
    fn association_uses_bounded_output_and_emits_the_wpa2_element() {
        let mut out = [0; 100];
        assert_eq!(association(OWN, AP, b"test", &mut out[..40]), None);
        let size = association(OWN, AP, b"test", &mut out).unwrap();
        assert_eq!(&out[28..34], b"\0\x04test");
        assert_eq!(&out[size - RSN.len()..size], &RSN);
    }
}
