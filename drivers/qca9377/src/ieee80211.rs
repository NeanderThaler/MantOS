//! The 802.11 frames needed by the QCA9377 station.
//!
//! These are wire formats, not firmware commands. The HTT layer decides whether
//! a complete frame is sent as management or data traffic.

pub const DATA_HEADER: usize = 24;
pub const QOS_DATA_HEADER: usize = 26;
pub const LLC_SNAP_EAPOL: [u8; 8] = [0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e];
pub const MAX_RSNE: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Truncated,
    Unsupported,
    BufferTooSmall,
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

/// Returns the EAPOL payload of a non-QoS or QoS data frame between this
/// station and its access point. Other data frames are not handshake input.
pub fn eapol_payload<'a>(frame: &'a [u8], own: &[u8; 6], ap: &[u8; 6]) -> Option<&'a [u8]> {
    if frame.len() < DATA_HEADER || !matches!(frame[0], 0x08 | 0x88) {
        return None;
    }
    let header = if frame[0] == 0x88 { QOS_DATA_HEADER } else { DATA_HEADER };
    if frame.len() < header + LLC_SNAP_EAPOL.len() {
        return None;
    }
    let to_ds = frame[1] & 1 != 0;
    let from_ds = frame[1] & 2 != 0;
    let valid = match (to_ds, from_ds) {
        (true, false) => address(frame, 4) == Some(*ap) && address(frame, 10) == Some(*own),
        (false, true) => address(frame, 4) == Some(*own) && address(frame, 10) == Some(*ap),
        _ => false,
    };
    if !valid || frame[header..header + 8] != LLC_SNAP_EAPOL {
        return None;
    }
    Some(&frame[header + 8..])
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
