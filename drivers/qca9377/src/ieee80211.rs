//! The 802.11 frames needed by the QCA9377 station.
//!
//! These are wire formats, not firmware commands. The HTT layer decides whether
//! a complete frame is sent as management or data traffic.

pub const DATA_HEADER: usize = 24;
pub const QOS_DATA_HEADER: usize = 26;
pub const LLC_SNAP_EAPOL: [u8; 8] = [0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e];
const LLC_SNAP: [u8; 6] = [0xaa, 0xaa, 0x03, 0, 0, 0];
const UNSUPPORTED_DATA_FLAGS: u8 = 0x04 | 0x40 | 0x80;
pub const ETHERNET_HEADER: usize = 14;
pub const MAX_ETHERNET_FRAME: usize = 1514;
pub const MAX_RSNE: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Truncated,
    Unsupported,
    BufferTooSmall,
    InvalidFrame,
    InvalidElement,
    AssociationRejected(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Element<'a> {
    pub id: u8,
    pub value: &'a [u8],
    /// The complete element, including its ID and length.
    pub raw: &'a [u8],
}

pub struct Elements<'a> {
    input: &'a [u8],
    error: bool,
}

impl<'a> Elements<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        Self { input, error: false }
    }

    pub fn is_valid(&self) -> bool {
        !self.error && self.input.is_empty()
    }
}

impl<'a> Iterator for Elements<'a> {
    type Item = Result<Element<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.input.is_empty() {
            return None;
        }
        if self.input.len() < 2 {
            self.error = true;
            self.input = &[];
            return Some(Err(Error::Truncated));
        }
        let length = usize::from(self.input[1]);
        let Some(raw) = self.input.get(..2 + length) else {
            self.error = true;
            self.input = &[];
            return Some(Err(Error::Truncated));
        };
        self.input = &self.input[2 + length..];
        Some(Ok(Element {
            id: raw[0],
            value: &raw[2..],
            raw,
        }))
    }
}

pub fn find_element(input: &[u8], id: u8) -> Result<Option<Element<'_>>, Error> {
    let mut elements = Elements::new(input);
    let mut found = None;
    for element in &mut elements {
        let element = element?;
        if element.id == id && found.is_none() {
            found = Some(element);
        }
    }
    if !elements.is_valid() {
        return Err(Error::Truncated);
    }
    Ok(found)
}

const CCMP: [u8; 4] = [0, 0x0f, 0xac, 4];
const PRE_SHARED_KEY: [u8; 4] = [0, 0x0f, 0xac, 2];
/// RSN capability: the network only takes protected management frames.
const PROTECTION_REQUIRED: u8 = 0x40;

/// Whether an RSN element offers WPA2 with a password and CCMP, as this station
/// can use it.
pub fn offers_wpa2_psk(rsne: &[u8]) -> bool {
    // Version, group cipher, then counted lists of ciphers and of key kinds.
    fn list<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let count = usize::from(u16::from_le_bytes([*rest.first()?, *rest.get(1)?]));
        let found = rest.get(2..2 + count.checked_mul(4)?)?;
        *rest = &rest[2 + found.len()..];
        Some(found)
    }
    let parse = || {
        let (48, 1, 0) = (*rsne.first()?, *rsne.get(2)?, *rsne.get(3)?) else {
            return None;
        };
        let group = rsne.get(4..8)?;
        let mut rest = rsne.get(8..)?;
        let pairwise = list(&mut rest)?;
        let keys = list(&mut rest)?;
        let protected = rest.first().is_some_and(|byte| byte & PROTECTION_REQUIRED != 0);
        Some(
            group == CCMP
                && pairwise.chunks_exact(4).any(|cipher| cipher == CCMP)
                && keys.chunks_exact(4).any(|kind| kind == PRE_SHARED_KEY)
                && !protected,
        )
    };
    parse().unwrap_or(false)
}

fn address(frame: &[u8], at: usize) -> Option<[u8; 6]> {
    Some(frame.get(at..at + 6)?.try_into().ok()?)
}

#[derive(Clone, Copy)]
enum DsDirection {
    ToDs,
    FromDs,
}

fn data_header(frame: &[u8]) -> Result<(usize, DsDirection), Error> {
    if frame.len() < DATA_HEADER {
        return Err(Error::Truncated);
    }
    let header = match frame[0] {
        0x08 => DATA_HEADER,
        0x88 => QOS_DATA_HEADER,
        _ => return Err(Error::Unsupported),
    };
    if frame.len() < header {
        return Err(Error::Truncated);
    }
    let direction = match frame[1] & 3 {
        1 => DsDirection::ToDs,
        2 => DsDirection::FromDs,
        _ => return Err(Error::Unsupported),
    };
    Ok((header, direction))
}

/// Returns the EAPOL payload of a non-QoS or QoS data frame between this
/// station and its access point. Other data frames are not handshake input.
pub fn eapol_payload<'a>(frame: &'a [u8], own: &[u8; 6], ap: &[u8; 6]) -> Option<&'a [u8]> {
    let Ok((header, direction)) = data_header(frame) else {
        return None;
    };
    if frame.len() < header + LLC_SNAP_EAPOL.len() {
        return None;
    }
    let valid = match direction {
        DsDirection::ToDs => address(frame, 4) == Some(*ap) && address(frame, 10) == Some(*own),
        DsDirection::FromDs => address(frame, 4) == Some(*own) && address(frame, 10) == Some(*ap),
    };
    if !valid || frame[header..header + 8] != LLC_SNAP_EAPOL {
        return None;
    }
    Some(&frame[header + 8..])
}

/// Writes an Ethernet frame as an unprotected infrastructure-station data
/// frame. The station is the Ethernet source; `qos` selects a QoS Data header
/// with a zero QoS control field.
pub fn write_ethernet_data(
    output: &mut [u8],
    ethernet: &[u8],
    own: &[u8; 6],
    ap: &[u8; 6],
    sequence: u16,
    qos: bool,
) -> Result<usize, Error> {
    if ethernet.len() < ETHERNET_HEADER {
        return Err(Error::Truncated);
    }
    if ethernet.len() > MAX_ETHERNET_FRAME
        || u16::from_be_bytes([ethernet[12], ethernet[13]]) < 0x0600
    {
        return Err(Error::Unsupported);
    }
    if ethernet[6..12] != *own {
        return Err(Error::InvalidFrame);
    }
    let header = if qos { QOS_DATA_HEADER } else { DATA_HEADER };
    let payload_length = ethernet.len() - ETHERNET_HEADER;
    let length = header
        .checked_add(LLC_SNAP.len() + 2)
        .and_then(|length| length.checked_add(payload_length))
        .ok_or(Error::Unsupported)?;
    let output = output.get_mut(..length).ok_or(Error::BufferTooSmall)?;
    output[..header].fill(0);
    output[0] = if qos { 0x88 } else { 0x08 };
    output[1] = 0x01; // To DS: station to the access point.
    output[4..10].copy_from_slice(ap);
    output[10..16].copy_from_slice(own);
    output[16..22].copy_from_slice(&ethernet[..6]);
    output[22..24].copy_from_slice(&((sequence & 0x0fff) << 4).to_le_bytes());
    output[header..header + LLC_SNAP.len()].copy_from_slice(&LLC_SNAP);
    output[header + LLC_SNAP.len()..header + LLC_SNAP.len() + 2].copy_from_slice(&ethernet[12..14]);
    output[header + LLC_SNAP.len() + 2..length].copy_from_slice(&ethernet[ETHERNET_HEADER..]);
    Ok(length)
}

/// Reads an unprotected, unfragmented infrastructure-station Data or QoS Data
/// frame and writes its Ethernet representation. Both DS directions are
/// accepted, including group destinations from the access point. Retry, Power
/// Management and More Data do not change the layout; WDS, IBSS, More Fragments,
/// protected, Order and A-MSDU layouts are not supported.
pub fn read_ethernet_data(
    output: &mut [u8],
    frame: &[u8],
    own: &[u8; 6],
    ap: &[u8; 6],
) -> Result<usize, Error> {
    let (header, direction) = data_header(frame)?;
    if frame[1] & UNSUPPORTED_DATA_FLAGS != 0 || frame[22] & 0x0f != 0 {
        return Err(Error::Unsupported);
    }
    if header == QOS_DATA_HEADER && frame[24] & 0x80 != 0 {
        return Err(Error::Unsupported);
    }
    let valid = match direction {
        DsDirection::ToDs => address(frame, 4) == Some(*ap) && address(frame, 10) == Some(*own),
        DsDirection::FromDs => address(frame, 4).is_some_and(|destination| {
            let group = destination[0] & 1 != 0;
            (group || destination == *own) && address(frame, 10) == Some(*ap)
        })
    };
    if !valid {
        return Err(Error::InvalidFrame);
    }
    if frame.len() < header + LLC_SNAP.len() + 2 {
        return Err(Error::Truncated);
    }
    let snap = &frame[header..header + LLC_SNAP.len() + 2];
    if snap[..LLC_SNAP.len()] != LLC_SNAP {
        return Err(Error::Unsupported);
    }
    if u16::from_be_bytes([snap[6], snap[7]]) < 0x0600 {
        return Err(Error::Unsupported);
    }
    let payload = &frame[header + LLC_SNAP.len() + 2..];
    let length = ETHERNET_HEADER
        .checked_add(payload.len())
        .ok_or(Error::Unsupported)?;
    if length > MAX_ETHERNET_FRAME {
        return Err(Error::Unsupported);
    }
    let output = output.get_mut(..length).ok_or(Error::BufferTooSmall)?;
    match direction {
        DsDirection::ToDs => {
            output[..6].copy_from_slice(&frame[16..22]);
            output[6..12].copy_from_slice(&frame[10..16]);
        }
        DsDirection::FromDs => {
            output[..6].copy_from_slice(&frame[4..10]);
            output[6..12].copy_from_slice(&frame[16..22]);
        }
    }
    output[12..14].copy_from_slice(&snap[LLC_SNAP.len()..]);
    output[ETHERNET_HEADER..].copy_from_slice(payload);
    Ok(length)
}

/// Writes a station-to-access-point data frame with an EAPOL LLC/SNAP payload.
pub fn write_eapol_data(
    output: &mut [u8],
    own: &[u8; 6],
    ap: &[u8; 6],
    sequence: u16,
    eapol: &[u8],
) -> Result<usize, Error> {
    let length = DATA_HEADER + LLC_SNAP_EAPOL.len() + eapol.len();
    if output.len() < length {
        return Err(Error::BufferTooSmall);
    }
    output[..length].fill(0);
    output[0] = 0x08;
    output[1] = 0x01; // To DS: station to the access point.
    output[4..10].copy_from_slice(ap);
    output[10..16].copy_from_slice(own);
    output[16..22].copy_from_slice(ap);
    output[22..24].copy_from_slice(&((sequence & 0x0fff) << 4).to_le_bytes());
    output[DATA_HEADER..DATA_HEADER + 8].copy_from_slice(&LLC_SNAP_EAPOL);
    output[DATA_HEADER + 8..length].copy_from_slice(eapol);
    Ok(length)
}

pub struct AssociationRequest<'a> {
    pub ssid: &'a [u8],
    /// Supported-rate values, without the information-element header.
    pub rates: &'a [u8],
    /// A complete RSN element, including ID 48 and its length.
    pub rsne: &'a [u8],
    pub capabilities: u16,
    pub listen_interval: u16,
    /// Additional complete elements, such as HT or VHT capabilities.
    pub extra: &'a [u8],
}

fn validate_rsne(rsne: &[u8]) -> Result<(), Error> {
    if rsne.is_empty() {
        return Ok(());
    }
    if rsne.len() > MAX_RSNE || rsne.len() < 2 || rsne[0] != 48
        || usize::from(rsne[1]) + 2 != rsne.len()
    {
        return Err(Error::InvalidElement);
    }
    Ok(())
}

fn validate_extra(extra: &[u8]) -> Result<(), Error> {
    let mut elements = Elements::new(extra);
    for element in &mut elements {
        element?;
    }
    if elements.is_valid() {
        Ok(())
    } else {
        Err(Error::InvalidElement)
    }
}

/// Writes an association request with SSID, supported rates and RSN information.
pub fn write_association_request(
    output: &mut [u8],
    own: &[u8; 6],
    ap: &[u8; 6],
    sequence: u16,
    request: AssociationRequest<'_>,
) -> Result<usize, Error> {
    if request.ssid.len() > 32 || request.rates.len() > 255 {
        return Err(Error::InvalidElement);
    }
    validate_rsne(request.rsne)?;
    validate_extra(request.extra)?;
    let length = DATA_HEADER
        + 4
        + 2
        + request.ssid.len()
        + 2
        + request.rates.len()
        + request.rsne.len()
        + request.extra.len();
    if output.len() < length {
        return Err(Error::BufferTooSmall);
    }
    output[..length].fill(0);
    output[0] = 0x00; // Association request.
    output[4..10].copy_from_slice(ap);
    output[10..16].copy_from_slice(own);
    output[16..22].copy_from_slice(ap);
    output[22..24].copy_from_slice(&((sequence & 0x0fff) << 4).to_le_bytes());
    output[24..26].copy_from_slice(&request.capabilities.to_le_bytes());
    output[26..28].copy_from_slice(&request.listen_interval.to_le_bytes());
    let mut at = 28;
    let mut element = |id: u8, value: &[u8]| {
        output[at] = id;
        output[at + 1] = value.len() as u8;
        output[at + 2..at + 2 + value.len()].copy_from_slice(value);
        at += 2 + value.len();
    };
    element(0, request.ssid);
    element(1, request.rates);
    if !request.rsne.is_empty() {
        output[at..at + request.rsne.len()].copy_from_slice(request.rsne);
        at += request.rsne.len();
    }
    output[at..at + request.extra.len()].copy_from_slice(request.extra);
    Ok(length)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AssociationResponse {
    pub capabilities: u16,
    pub aid: u16,
}

pub fn parse_association_response(frame: &[u8]) -> Result<AssociationResponse, Error> {
    if frame.len() < 30 || frame[0] != 0x10 {
        return Err(Error::Truncated);
    }
    let status = u16::from_le_bytes([frame[26], frame[27]]);
    if status != 0 {
        return Err(Error::AssociationRejected(status));
    }
    Ok(AssociationResponse {
        capabilities: u16::from_le_bytes([frame[24], frame[25]]),
        aid: u16::from_le_bytes([frame[28], frame[29]]) & 0x3fff,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    const OWN: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const AP: [u8; 6] = [2, 0, 0, 0, 0, 2];
    const PEER: [u8; 6] = [2, 0, 0, 0, 0, 3];
    const RSNE: [u8; 22] = [
        48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
    ];

    fn data_frame(from_ap: bool, qos: bool) -> Vec<u8> {
        let header = if qos { QOS_DATA_HEADER } else { DATA_HEADER };
        let mut frame = vec![0; header + 8 + 4];
        frame[0] = if qos { 0x88 } else { 0x08 };
        frame[1] = if from_ap { 0x02 } else { 0x01 };
        if from_ap {
            frame[4..10].copy_from_slice(&OWN);
            frame[10..16].copy_from_slice(&AP);
            frame[16..22].copy_from_slice(&AP);
        } else {
            frame[4..10].copy_from_slice(&AP);
            frame[10..16].copy_from_slice(&OWN);
            frame[16..22].copy_from_slice(&AP);
        }
        frame[header..header + 8].copy_from_slice(&LLC_SNAP_EAPOL);
        frame[header + 8..].copy_from_slice(&[1, 3, 0, 95]);
        frame
    }

    fn ethernet_frame() -> Vec<u8> {
        let mut frame = vec![0; 20];
        frame[..6].copy_from_slice(&PEER);
        frame[6..12].copy_from_slice(&OWN);
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14..].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        frame
    }

    #[test]
    fn only_wpa2_with_a_password_and_ccmp_is_offered() {
        assert!(offers_wpa2_psk(&RSNE));
        // TKIP for the group, another kind of key, protected frames required,
        // truncated and no element.
        for (at, value) in [(7, 2), (19, 8), (20, 0x40), (8, 9), (0, 221)] {
            let mut other = RSNE;
            other[at] = value;
            assert!(!offers_wpa2_psk(&other), "{at}");
        }
        assert!(!offers_wpa2_psk(&RSNE[..12]));
        assert!(!offers_wpa2_psk(&[]));
    }

    #[test]
    fn eapol_payload_accepts_both_directions_and_qos() {
        for from_ap in [false, true] {
            for qos in [false, true] {
                let frame = data_frame(from_ap, qos);
                assert_eq!(eapol_payload(&frame, &OWN, &AP), Some(&[1, 3, 0, 95][..]));
            }
        }
        let mut other = data_frame(false, false);
        other[10] = 9;
        assert_eq!(eapol_payload(&other, &OWN, &AP), None);
        let mut wrong_llc = data_frame(false, false);
        wrong_llc[DATA_HEADER] = 0;
        assert_eq!(eapol_payload(&wrong_llc, &OWN, &AP), None);
    }

    #[test]
    fn eapol_data_has_the_wire_header_and_sequence() {
        let mut output = [0; 128];
        let length = write_eapol_data(&mut output, &OWN, &AP, 0x1234, &[1, 3, 0, 95]).unwrap();
        assert_eq!(length, 36);
        assert_eq!(&output[..2], &[0x08, 0x01]);
        assert_eq!(&output[4..10], &AP);
        assert_eq!(&output[10..16], &OWN);
        assert_eq!(&output[16..22], &AP);
        assert_eq!(&output[22..24], &[0x40, 0x23]);
        assert_eq!(&output[24..32], &LLC_SNAP_EAPOL);
        assert_eq!(&output[32..length], &[1, 3, 0, 95]);
        assert_eq!(eapol_payload(&output[..length], &OWN, &AP), Some(&[1, 3, 0, 95][..]));
        assert_eq!(
            write_eapol_data(&mut output[..35], &OWN, &AP, 0, &[1, 3, 0, 95]),
            Err(Error::BufferTooSmall)
        );
    }

    #[test]
    fn ethernet_data_round_trips_both_directions_and_qos() {
        for qos in [false, true] {
            let ethernet = ethernet_frame();
            let mut wire = [0; 128];
            let length = write_ethernet_data(&mut wire, &ethernet, &OWN, &AP, 0x1234, qos).unwrap();
            let header = if qos { QOS_DATA_HEADER } else { DATA_HEADER };
            assert_eq!(length, ethernet.len() + header - 6);
            assert_eq!(&wire[..2], &[if qos { 0x88 } else { 0x08 }, 1]);
            assert_eq!(&wire[4..10], &AP);
            assert_eq!(&wire[10..16], &OWN);
            assert_eq!(&wire[16..22], &PEER);
            assert_eq!(&wire[22..24], &[0x40, 0x23]);
            assert_eq!(&wire[header..header + 6], &LLC_SNAP);
            assert_eq!(&wire[header + 6..header + 8], &[8, 0]);
            assert_eq!(&wire[header + 8..length], &ethernet[14..]);

            let mut decoded = [0; 128];
            let decoded_length =
                read_ethernet_data(&mut decoded, &wire[..length], &OWN, &AP).unwrap();
            assert_eq!(&decoded[..decoded_length], &ethernet);

            let mut incoming = ethernet;
            incoming[..6].copy_from_slice(&OWN);
            incoming[6..12].copy_from_slice(&PEER);
            let mut from_ap = wire;
            from_ap[1] = 2;
            from_ap[4..10].copy_from_slice(&OWN);
            from_ap[10..16].copy_from_slice(&AP);
            from_ap[16..22].copy_from_slice(&PEER);
            let decoded_length =
                read_ethernet_data(&mut decoded, &from_ap[..length], &OWN, &AP).unwrap();
            assert_eq!(&decoded[..decoded_length], &incoming);
        }
    }

    #[test]
    fn from_ap_accepts_broadcast_and_ipv6_multicast() {
        for (destination, ether_type) in [
            ([0xff; 6], 0x0806u16),
            ([0x33, 0x33, 0, 0, 0, 1], 0x86ddu16),
        ] {
            let mut expected = ethernet_frame();
            expected[..6].copy_from_slice(&destination);
            expected[6..12].copy_from_slice(&PEER);
            expected[12..14].copy_from_slice(&ether_type.to_be_bytes());

            let mut wire = [0; 128];
            let length = write_ethernet_data(
                &mut wire,
                &ethernet_frame(),
                &OWN,
                &AP,
                0,
                false,
            )
            .unwrap();
            wire[1] = 2;
            wire[4..10].copy_from_slice(&destination);
            wire[10..16].copy_from_slice(&AP);
            wire[16..22].copy_from_slice(&PEER);
            wire[DATA_HEADER + 6..DATA_HEADER + 8].copy_from_slice(&ether_type.to_be_bytes());

            let mut output = [0; 128];
            assert_eq!(
                read_ethernet_data(&mut output, &wire[..length], &OWN, &AP),
                Ok(expected.len())
            );
            assert_eq!(&output[..expected.len()], &expected);

            let mut unrelated = wire;
            unrelated[4..10].copy_from_slice(&PEER);
            assert_eq!(
                read_ethernet_data(&mut output, &unrelated[..length], &OWN, &AP),
                Err(Error::InvalidFrame)
            );
        }
    }

    #[test]
    fn from_ap_ignores_layout_neutral_flags() {
        let mut wire = [0; 128];
        let length = write_ethernet_data(
            &mut wire,
            &ethernet_frame(),
            &OWN,
            &AP,
            0,
            false,
        )
        .unwrap();
        wire[1] = 2;
        wire[4..10].copy_from_slice(&OWN);
        wire[10..16].copy_from_slice(&AP);
        wire[16..22].copy_from_slice(&PEER);
        let mut output = [0; 128];

        for flags in [0x08, 0x10, 0x20, 0x38] {
            let mut flagged = wire;
            flagged[1] |= flags;
            assert!(
                read_ethernet_data(&mut output, &flagged[..length], &OWN, &AP).is_ok(),
                "flags {flags}"
            );
        }
        for flags in [0x04, 0x40, 0x80] {
            let mut flagged = wire;
            flagged[1] |= flags;
            assert_eq!(
                read_ethernet_data(&mut output, &flagged[..length], &OWN, &AP),
                Err(Error::Unsupported),
                "flags {flags}"
            );
        }
    }

    #[test]
    fn ethernet_conversion_rejects_malformed_and_unsupported_frames() {
        let ethernet = ethernet_frame();
        let mut wire = [0; 128];
        let length = write_ethernet_data(&mut wire, &ethernet, &OWN, &AP, 0, false).unwrap();
        let mut output = [0; 128];

        assert_eq!(
            read_ethernet_data(&mut output, &wire[..31], &OWN, &AP),
            Err(Error::Truncated)
        );
        let mut wrong_llc = wire;
        wrong_llc[DATA_HEADER] = 0;
        assert_eq!(
            read_ethernet_data(&mut output, &wrong_llc[..length], &OWN, &AP),
            Err(Error::Unsupported)
        );
        let mut wrong_address = wire;
        wrong_address[10] = 9;
        assert_eq!(
            read_ethernet_data(&mut output, &wrong_address[..length], &OWN, &AP),
            Err(Error::InvalidFrame)
        );
        for flags in [0, 3, 0x41, 0x04, 0x80] {
            let mut unsupported = wire;
            unsupported[1] = flags;
            assert_eq!(
                read_ethernet_data(&mut output, &unsupported[..length], &OWN, &AP),
                Err(Error::Unsupported),
                "flags {flags}"
            );
        }
        let mut fragmented = wire;
        fragmented[22] = 1;
        assert_eq!(
            read_ethernet_data(&mut output, &fragmented[..length], &OWN, &AP),
            Err(Error::Unsupported)
        );
        let mut qos_wire = [0; 128];
        let qos_length = write_ethernet_data(&mut qos_wire, &ethernet, &OWN, &AP, 0, true).unwrap();
        qos_wire[24] |= 0x80;
        assert_eq!(
            read_ethernet_data(&mut output, &qos_wire[..qos_length], &OWN, &AP),
            Err(Error::Unsupported)
        );

        let mut length_instead_of_ethertype = wire;
        length_instead_of_ethertype[DATA_HEADER + 6..DATA_HEADER + 8]
            .copy_from_slice(&1500u16.to_be_bytes());
        assert_eq!(
            read_ethernet_data(
                &mut output,
                &length_instead_of_ethertype[..length],
                &OWN,
                &AP
            ),
            Err(Error::Unsupported)
        );

        assert_eq!(
            write_ethernet_data(&mut output, &ethernet[..13], &OWN, &AP, 0, false),
            Err(Error::Truncated)
        );
        let mut wrong_source = ethernet.clone();
        wrong_source[6] = 9;
        assert_eq!(
            write_ethernet_data(&mut output, &wrong_source, &OWN, &AP, 0, false),
            Err(Error::InvalidFrame)
        );
        let mut length_field = ethernet;
        length_field[12..14].copy_from_slice(&1500u16.to_be_bytes());
        assert_eq!(
            write_ethernet_data(&mut output, &length_field, &OWN, &AP, 0, false),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn ethernet_conversion_enforces_frame_and_output_limits() {
        let ethernet = ethernet_frame();
        let mut wire = [0; 128];
        let length = write_ethernet_data(&mut wire, &ethernet, &OWN, &AP, 0, false).unwrap();
        let mut output = [0; 2048];
        assert_eq!(
            write_ethernet_data(&mut wire[..length - 1], &ethernet, &OWN, &AP, 0, false),
            Err(Error::BufferTooSmall)
        );
        assert_eq!(
            read_ethernet_data(&mut output[..19], &wire[..length], &OWN, &AP),
            Err(Error::BufferTooSmall)
        );

        let mut oversized = vec![0; MAX_ETHERNET_FRAME + 1];
        oversized[..6].copy_from_slice(&PEER);
        oversized[6..12].copy_from_slice(&OWN);
        oversized[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        assert_eq!(
            write_ethernet_data(&mut output, &oversized, &OWN, &AP, 0, false),
            Err(Error::Unsupported)
        );

        let mut oversized_wire = vec![0; DATA_HEADER + 8 + 1501];
        oversized_wire[..length].copy_from_slice(&wire[..length]);
        assert_eq!(
            read_ethernet_data(&mut output, &oversized_wire, &OWN, &AP),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn ethernet_broadcast_and_maximum_frame_are_supported() {
        let mut ethernet = vec![0; MAX_ETHERNET_FRAME];
        ethernet[..6].fill(0xff);
        ethernet[6..12].copy_from_slice(&OWN);
        ethernet[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        for qos in [false, true] {
            let mut wire = vec![0; MAX_ETHERNET_FRAME + 32];
            let length = write_ethernet_data(&mut wire, &ethernet, &OWN, &AP, 0, qos).unwrap();
            assert_eq!(length, MAX_ETHERNET_FRAME + if qos { 20 } else { 18 });
            assert_eq!(&wire[16..22], &[0xff; 6]);
            let mut decoded = vec![0; MAX_ETHERNET_FRAME];
            assert_eq!(
                read_ethernet_data(&mut decoded, &wire[..length], &OWN, &AP),
                Ok(MAX_ETHERNET_FRAME)
            );
            assert_eq!(decoded, ethernet);
        }
    }

    #[test]
    fn information_elements_reject_truncation() {
        let input = [0, 4, b'h', b'o', b'm', b'e', 48, 20, 1];
        let mut elements = Elements::new(&input);
        let first = elements.next().unwrap().unwrap();
        assert_eq!(first.id, 0);
        assert_eq!(first.value, b"home");
        assert_eq!(first.raw, &[0, 4, b'h', b'o', b'm', b'e']);
        assert!(elements.next().unwrap().is_err());
        assert!(!elements.is_valid());
        assert_eq!(find_element(&input, 0), Err(Error::Truncated));
        assert_eq!(find_element(&[48, 0], 48).unwrap().unwrap().raw, &[48, 0]);
    }

    #[test]
    fn association_request_contains_fixed_parameters_and_elements() {
        let mut output = [0; 256];
        let length = write_association_request(
            &mut output,
            &OWN,
            &AP,
            7,
            AssociationRequest {
                ssid: b"home",
                rates: &[0x82, 0x84, 0x8b, 0x96],
                rsne: &RSNE,
                capabilities: 0x431,
                listen_interval: 10,
                extra: &[45, 2, 0x34, 0x12],
            },
        )
        .unwrap();
        assert_eq!(&output[..2], &[0, 0]);
        assert_eq!(&output[4..10], &AP);
        assert_eq!(&output[10..16], &OWN);
        assert_eq!(&output[24..26], &0x431u16.to_le_bytes());
        assert_eq!(&output[26..28], &10u16.to_le_bytes());
        assert_eq!(&output[28..34], &[0, 4, b'h', b'o', b'm', b'e']);
        assert_eq!(&output[34..40], &[1, 4, 0x82, 0x84, 0x8b, 0x96]);
        assert_eq!(&output[40..62], &RSNE);
        assert_eq!(&output[62..66], &[45, 2, 0x34, 0x12]);
        assert_eq!(length, 66);
        assert_eq!(
            write_association_request(
                &mut output,
                &OWN,
                &AP,
                0,
                AssociationRequest {
                    ssid: b"home",
                    rates: &[],
                    rsne: &[48, 20, 1],
                    capabilities: 0,
                    listen_interval: 0,
                    extra: &[],
                },
            ),
            Err(Error::InvalidElement)
        );
    }

    #[test]
    fn association_response_checks_status_and_aid() {
        let mut frame = [0; 30];
        frame[0] = 0x10;
        frame[24..26].copy_from_slice(&0x431u16.to_le_bytes());
        frame[28..30].copy_from_slice(&0xc007u16.to_le_bytes());
        assert_eq!(
            parse_association_response(&frame).unwrap(),
            AssociationResponse { capabilities: 0x431, aid: 7 }
        );
        frame[26..28].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(parse_association_response(&frame), Err(Error::AssociationRejected(1)));
        assert_eq!(parse_association_response(&frame[..29]), Err(Error::Truncated));
    }
}
