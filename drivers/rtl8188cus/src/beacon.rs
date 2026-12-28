//! Passive decoding of the metadata in an 802.11 beacon frame.
//!
//! The input is the frame after the receive descriptor and any FCS have been
//! removed. SSID bytes are borrowed unchanged; this module does not allocate,
//! decode text, or log network names.

/// The 24-byte management header and 12-byte beacon fixed parameters.
pub const BEACON_FIXED_LEN: usize = 36;

const CAPABILITY_PRIVACY: u16 = 0x0010;

/// Metadata needed by a passive scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Beacon<'a> {
    pub bssid: [u8; 6],
    /// Raw SSID bytes, including an empty hidden SSID.
    pub ssid: &'a [u8],
    /// The DS Parameter Set channel, when that element is present.
    pub ds_channel: Option<u8>,
    /// The capability information privacy bit.
    pub privacy: bool,
}

/// A malformed or unsupported beacon frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BeaconError {
    Truncated,
    NotBeacon,
    MissingSsid,
    InvalidSsid,
    InvalidDsChannel,
}

/// Decodes one beacon without its FCS.
///
/// The DS channel is restricted to the 2.4 GHz channels 1 through 13.
/// Unknown elements are skipped after their complete length has been checked.
pub fn parse_beacon(frame: &[u8]) -> Result<Beacon<'_>, BeaconError> {
    parse_management(frame, 0x80)
}

pub(crate) fn parse_management(frame: &[u8], subtype: u8) -> Result<Beacon<'_>, BeaconError> {
    if frame.len() < BEACON_FIXED_LEN {
        return Err(BeaconError::Truncated);
    }
    if frame[0] != subtype {
        return Err(BeaconError::NotBeacon);
    }

    let mut bssid = [0; 6];
    bssid.copy_from_slice(&frame[16..22]);
    let capabilities = u16::from_le_bytes([frame[34], frame[35]]);
    let mut ssid = None;
    let mut ds_channel = None;
    let mut elements = &frame[BEACON_FIXED_LEN..];

    while !elements.is_empty() {
        if elements.len() < 2 {
            return Err(BeaconError::Truncated);
        }
        let length = usize::from(elements[1]);
        let value = elements.get(2..2 + length).ok_or(BeaconError::Truncated)?;
        match elements[0] {
            0 => {
                if value.len() > 32 || ssid.is_some() {
                    return Err(BeaconError::InvalidSsid);
                }
                ssid = Some(value);
            }
            3 => {
                if value.len() != 1 || ds_channel.is_some() || !(1..=13).contains(&value[0]) {
                    return Err(BeaconError::InvalidDsChannel);
                }
                ds_channel = Some(value[0]);
            }
            _ => {}
        }
        elements = &elements[2 + length..];
    }

    Ok(Beacon {
        bssid,
        ssid: ssid.ok_or(BeaconError::MissingSsid)?,
        ds_channel,
        privacy: capabilities & CAPABILITY_PRIVACY != 0,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    const BSSID: [u8; 6] = [2, 0, 0, 0, 0, 1];

    fn frame(elements: &[u8]) -> Vec<u8> {
        let mut frame = vec![0; BEACON_FIXED_LEN];
        frame[0] = 0x80;
        frame[16..22].copy_from_slice(&BSSID);
        frame[34..36].copy_from_slice(&CAPABILITY_PRIVACY.to_le_bytes());
        frame.extend_from_slice(elements);
        frame
    }

    #[test]
    fn decodes_bssid_ssid_channel_and_privacy() {
        let frame = frame(&[0, 4, b't', b'e', b's', b't', 3, 1, 6, 1, 1, 0x82]);
        let beacon = parse_beacon(&frame).unwrap();
        assert_eq!(beacon.bssid, BSSID);
        assert_eq!(beacon.ssid, b"test");
        assert_eq!(beacon.ds_channel, Some(6));
        assert!(beacon.privacy);
    }

    #[test]
    fn accepts_hidden_and_raw_32_byte_ssids() {
        let hidden = frame(&[0, 0]);
        assert_eq!(parse_beacon(&hidden).unwrap().ssid, b"");

        let mut elements = vec![0, 32];
        elements.extend_from_slice(&[0xa5; 32]);
        let raw = frame(&elements);
        assert_eq!(parse_beacon(&raw).unwrap().ssid, &[0xa5; 32]);
    }

    #[test]
    fn rejects_wrong_frame_type_and_short_fixed_header() {
        assert_eq!(parse_beacon(&[]), Err(BeaconError::Truncated));
        let mut probe = frame(&[0, 0]);
        probe[0] = 0x50;
        assert_eq!(parse_beacon(&probe), Err(BeaconError::NotBeacon));
        probe[0] = 0x81;
        assert_eq!(parse_beacon(&probe), Err(BeaconError::NotBeacon));
        assert_eq!(
            parse_beacon(&frame(&[0, 0])[..BEACON_FIXED_LEN - 1]),
            Err(BeaconError::Truncated)
        );
    }

    #[test]
    fn reports_truncated_information_elements() {
        for elements in [&[0][..], &[0, 4, b'a'][..], &[0, 0, 3][..], &[0, 0, 1][..]] {
            assert_eq!(parse_beacon(&frame(elements)), Err(BeaconError::Truncated));
        }
    }

    #[test]
    fn rejects_missing_or_malformed_required_elements() {
        assert_eq!(
            parse_beacon(&frame(&[3, 1, 6])),
            Err(BeaconError::MissingSsid)
        );

        let mut long_ssid = vec![0, 33];
        long_ssid.extend_from_slice(&[0; 33]);
        assert_eq!(
            parse_beacon(&frame(&long_ssid)),
            Err(BeaconError::InvalidSsid)
        );

        for elements in [
            &[0, 0, 3, 0][..],
            &[0, 0, 3, 1, 0][..],
            &[0, 0, 3, 1, 14][..],
            &[0, 0, 3, 2, 6, 6][..],
        ] {
            assert_eq!(
                parse_beacon(&frame(elements)),
                Err(BeaconError::InvalidDsChannel)
            );
        }
    }
}
