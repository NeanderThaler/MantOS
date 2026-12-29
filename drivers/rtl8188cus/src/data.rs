//! Ethernet encapsulation for the non-QoS CCMP trial.

const SNAP: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];
const MAX_PN: u64 = (1 << 48) - 1;

pub fn transmit(
    out: &mut [u8],
    ethernet: &[u8],
    own: [u8; 6],
    ap: [u8; 6],
    seq: u16,
    pn: u64,
) -> Option<usize> {
    if !(14..=1514).contains(&ethernet.len())
        || ethernet[6..12] != own
        || !(1..=MAX_PN).contains(&pn)
    {
        return None;
    }
    let length = ethernet.len() + 26;
    let frame = out.get_mut(..length)?;
    frame[..40].fill(0);
    frame[..2].copy_from_slice(&[8, 0x41]);
    frame[4..10].copy_from_slice(&ap);
    frame[10..16].copy_from_slice(&own);
    frame[16..22].copy_from_slice(&ethernet[..6]);
    frame[22..24].copy_from_slice(&((seq & 0x0fff) << 4).to_le_bytes());
    let p = pn.to_le_bytes();
    frame[24..32].copy_from_slice(&[p[0], p[1], 0, 0x20, p[2], p[3], p[4], p[5]]);
    frame[32..38].copy_from_slice(&SNAP);
    frame[38..].copy_from_slice(&ethernet[12..]);
    Some(length)
}

/// Decode hardware-decrypted data and enforce monotonically increasing CCMP
/// packet numbers. The caller checks descriptor integrity and decryption first.
/// The RTL8188CUS hardware-decrypted receive path retains the IV but strips the MIC.
pub fn receive(
    out: &mut [u8],
    frame: &[u8],
    own: [u8; 6],
    ap: [u8; 6],
    group: Option<u8>,
    replay: &mut [[u64; 17]; 2],
) -> Option<usize> {
    let (header, lane) = match frame.first()? {
        8 => (24, 16),
        0x88 => (26, usize::from(*frame.get(24)? & 15)),
        _ => return None,
    };
    if frame.len() < header + 8 + 8
        || frame[1] & 0xc7 != 0x42
        || frame[22] & 15 != 0
        || frame[10..16] != ap
        || (header == 26 && frame[24] & 0x80 != 0)
    {
        return None;
    }
    let group_frame = frame[4] & 1 != 0;
    let iv = &frame[header..header + 8];
    if iv[2] != 0 || iv[3] & 0x3f != 0x20 {
        return None;
    }
    if group_frame {
        if group != Some(iv[3] >> 6) {
            return None;
        }
    } else if frame[4..10] != own || iv[3] >> 6 != 0 {
        return None;
    }
    let pn = u64::from_le_bytes([iv[0], iv[1], iv[4], iv[5], iv[6], iv[7], 0, 0]);
    let previous = &mut replay[usize::from(group_frame)][lane];
    if pn <= *previous || frame[header + 8..header + 14] != SNAP {
        return None;
    }
    let payload = &frame[header + 14..];
    let length = 12 + payload.len();
    if length > 1514 {
        return None;
    }
    let out = out.get_mut(..length)?;
    out[..6].copy_from_slice(&frame[4..10]);
    out[6..12].copy_from_slice(&frame[16..22]);
    out[12..].copy_from_slice(payload);
    *previous = pn;
    Some(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ethernet_broadcast_as_unicast_to_ap_and_rejects_bad_pn() {
        let mut out = [0; 64];
        let eth = [255, 255, 255, 255, 255, 255, 2, 2, 2, 2, 2, 2, 8, 0];
        assert_eq!(transmit(&mut out, &eth, [2; 6], [4; 6], 3, 0), None);
        assert_eq!(
            transmit(&mut out, &eth, [2; 6], [4; 6], 3, 0x0102_0304_0506),
            Some(40)
        );
        assert_eq!(&out[4..10], &[4; 6]);
        assert_eq!(&out[16..22], &[255; 6]);
        assert_eq!(&out[24..32], &[6, 5, 0, 0x20, 4, 3, 2, 1]);
    }

    #[test]
    fn checks_monotonic_numbers_and_recovers_ethernet_payload() {
        let mut frame = [0; 44];
        frame[..2].copy_from_slice(&[8, 0x42]);
        frame[4..10].fill(2);
        frame[10..16].fill(4);
        frame[16..22].fill(6);
        frame[24] = 9;
        frame[27] = 0x20;
        frame[32..38].copy_from_slice(&SNAP);
        frame[38..44].copy_from_slice(&[8, 0, 1, 2, 3, 4]);
        let mut out = [0; 32];
        let mut replay = [[0; 17]; 2];
        assert_eq!(
            receive(&mut out, &frame, [2; 6], [4; 6], None, &mut replay),
            Some(18)
        );
        assert_eq!(&out[6..18], &[6, 6, 6, 6, 6, 6, 8, 0, 1, 2, 3, 4]);
        assert_eq!(
            receive(&mut out, &frame, [2; 6], [4; 6], None, &mut replay),
            None
        );
    }
}
