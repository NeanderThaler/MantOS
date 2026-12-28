//! Standard wildcard probe request for validating management-frame transmit.

const BROADCAST: [u8; 6] = [0xff; 6];

pub fn request(station: [u8; 6]) -> [u8; 32] {
    let mut frame = [0; 32];
    frame[0] = 0x40;
    frame[4..10].copy_from_slice(&BROADCAST);
    frame[10..16].copy_from_slice(&station);
    frame[16..22].copy_from_slice(&BROADCAST);
    frame[24..].copy_from_slice(&[0, 0, 1, 4, 0x82, 0x84, 0x8b, 0x96]);
    frame
}

pub fn is_response(frame: &[u8], station: [u8; 6]) -> bool {
    frame.get(4..10) == Some(&station[..]) && crate::beacon::parse_management(frame, 0x50).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_wildcard_ssid_and_uses_the_station_source() {
        let station = [2, 1, 2, 3, 4, 5];
        let frame = request(station);
        assert_eq!(
            &frame[4..22],
            &[255, 255, 255, 255, 255, 255, 2, 1, 2, 3, 4, 5, 255, 255, 255, 255, 255, 255]
        );
        assert_eq!(&frame[24..28], &[0, 0, 1, 4]);
    }

    #[test]
    fn only_counts_a_valid_response_addressed_to_the_station() {
        let station = [2, 1, 2, 3, 4, 5];
        let mut frame = [0; 39];
        frame[0] = 0x50;
        frame[4..10].copy_from_slice(&station);
        frame[36..].copy_from_slice(&[0, 1, b'x']);
        assert!(is_response(&frame, station));
        assert!(!is_response(&frame, [4; 6]));
        assert!(!is_response(&frame[..38], station));
        frame[0] = 0x80;
        assert!(!is_response(&frame, station));
    }
}
