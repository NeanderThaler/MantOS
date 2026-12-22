//! Ethernet II transmit codecs shared by the E1000 and USB Ethernet paths.
use super::checksum;

#[derive(Clone, Copy)]
pub struct Endpoint {
    pub mac: [u8; 6],
    pub ip: u32,
    pub port: u16,
}

pub const UDP_PREFIX: usize = 14 + 20 + 8;
pub const MAX_UDP: usize = 1500 - 20 - 8;

pub fn encode_udp(
    buffer: &mut [u8],
    source: Endpoint,
    destination: Endpoint,
    id: u16,
    payload: &[u8],
) -> Option<usize> {
    if payload.len() > MAX_UDP || destination.ip == 0 || destination.port == 0 {
        return None;
    }
    let length = UDP_PREFIX + payload.len();
    let frame = buffer.get_mut(..length)?;
    frame[..6].copy_from_slice(&destination.mac);
    frame[6..12].copy_from_slice(&source.mac);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let (ip, udp) = frame[14..].split_at_mut(20);
    ip.fill(0);
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&((length - 14) as u16).to_be_bytes());
    ip[4..6].copy_from_slice(&id.to_be_bytes());
    ip[6] = 0x40; // Don't fragment.
    ip[8] = 64;
    ip[9] = 17;
    ip[12..16].copy_from_slice(&source.ip.to_be_bytes());
    ip[16..20].copy_from_slice(&destination.ip.to_be_bytes());
    let ip_sum = checksum::ipv4(ip);
    ip[10..12].copy_from_slice(&ip_sum.to_be_bytes());

    udp[..2].copy_from_slice(&source.port.to_be_bytes());
    udp[2..4].copy_from_slice(&destination.port.to_be_bytes());
    udp[4..6].copy_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    udp[6..8].fill(0);
    udp[8..].copy_from_slice(payload);
    let sum = checksum::udp(source.ip, destination.ip, udp);
    let wire_sum = if sum == 0 { 0xffff } else { sum };
    udp[6..8].copy_from_slice(&wire_sum.to_be_bytes());
    Some(length)
}

pub fn encode_arp(
    frame: &mut [u8; 42],
    source: [u8; 6],
    source_ip: u32,
    destination: [u8; 6],
    target: [u8; 6],
    target_ip: u32,
    operation: u16,
) {
    frame[..6].copy_from_slice(&destination);
    frame[6..12].copy_from_slice(&source);
    frame[12..20].copy_from_slice(&[0x08, 0x06, 0, 1, 0x08, 0, 6, 4]);
    frame[20..22].copy_from_slice(&operation.to_be_bytes());
    frame[22..28].copy_from_slice(&source);
    frame[28..32].copy_from_slice(&source_ip.to_be_bytes());
    frame[32..38].copy_from_slice(&target);
    frame[38..42].copy_from_slice(&target_ip.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: Endpoint = Endpoint {
        mac: [2, 0, 0, 0, 0, 1],
        ip: 0x0a00_020f,
        port: 5001,
    };
    const DESTINATION: Endpoint = Endpoint {
        mac: [2, 0, 0, 0, 0, 2],
        ip: 0x0a00_020a,
        port: 5004,
    };

    #[test]
    fn udp_frame_matches_fixed_wire_bytes() {
        let expected = [
            0x02, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x08, 0x00, 0x45, 0x00, 0x00, 0x1f, 0x12, 0x34, 0x40, 0x00, 0x40, 0x11,
            0x10, 0x82, 0x0a, 0x00, 0x02, 0x0f, 0x0a, 0x00, 0x02, 0x0a, 0x13, 0x89,
            0x13, 0x8c, 0x00, 0x0b, 0xfc, 0x47, 0x61, 0x62, 0x63,
        ];
        let mut buffer = [0; 64];
        let length = encode_udp(&mut buffer, SOURCE, DESTINATION, 0x1234, b"abc").unwrap();
        assert_eq!(length, expected.len());
        assert_eq!(&buffer[..length], &expected);
    }

    #[test]
    fn udp_encoder_rejects_every_short_buffer_without_writing() {
        for short in 0..UDP_PREFIX + 3 {
            let mut buffer = [0xa5; 64];
            assert_eq!(
                encode_udp(&mut buffer[..short], SOURCE, DESTINATION, 0x1234, b"abc"),
                None
            );
            assert!(buffer.iter().all(|&byte| byte == 0xa5));
        }
    }

    #[test]
    fn arp_reply_matches_fixed_wire_bytes() {
        let expected = [
            0x02, 0x00, 0x00, 0x00, 0x00, 0x02, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x08, 0x06, 0x00, 0x01, 0x08, 0x00, 0x06, 0x04, 0x00, 0x02, 0x02, 0x00,
            0x00, 0x00, 0x00, 0x01, 0x0a, 0x00, 0x02, 0x0f, 0x02, 0x00, 0x00, 0x00,
            0x00, 0x02, 0x0a, 0x00, 0x02, 0x0a,
        ];
        let mut reply = [0; 42];
        encode_arp(
            &mut reply,
            SOURCE.mac,
            SOURCE.ip,
            DESTINATION.mac,
            DESTINATION.mac,
            DESTINATION.ip,
            2,
        );
        assert_eq!(reply, expected);
    }
}
