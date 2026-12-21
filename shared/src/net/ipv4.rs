pub const HEADER_LEN: usize = 8;
pub const MAX_PAYLOAD: usize = super::frame::MAX_UDP;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ipv4Packet<'a> {
    pub source_ip: u32,
    pub destination_ip: u32,
    pub protocol: u8,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Datagram<'a> {
    pub source_ip: u32,
    pub destination_ip: u32,
    pub source_port: u16,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

fn read16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn read32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

pub fn parse_ipv4(packet: &[u8]) -> Option<Ipv4Packet<'_>> {
    if packet.len() < 20 || packet[0] >> 4 != 4 {
        return None;
    }
    let header_length = usize::from(packet[0] & 0x0f) * 4;
    let total_length = usize::from(read16(packet, 2));
    if header_length < 20
        || header_length > packet.len()
        || total_length < header_length
        || total_length > packet.len()
        || read16(packet, 6) & 0xbfff != 0
        || packet[8] == 0
        || super::checksum::ipv4(&packet[..header_length]) != 0
    {
        return None;
    }
    Some(Ipv4Packet {
        source_ip: read32(packet, 12),
        destination_ip: read32(packet, 16),
        protocol: packet[9],
        payload: &packet[header_length..total_length],
    })
}

pub fn parse_udp<'a>(
    source_ip: u32,
    destination_ip: u32,
    segment: &'a [u8],
) -> Option<Datagram<'a>> {
    if segment.len() < HEADER_LEN {
        return None;
    }
    let length = usize::from(read16(segment, 4));
    if length < HEADER_LEN
        || length != segment.len()
        || length > MAX_PAYLOAD + HEADER_LEN
        || read16(segment, 2) == 0
    {
        return None;
    }
    let checksum = read16(segment, 6);
    if checksum != 0 && super::checksum::udp(source_ip, destination_ip, segment) != 0 {
        return None;
    }
    Some(Datagram {
        source_ip,
        destination_ip,
        source_port: read16(segment, 0),
        destination_port: read16(segment, 2),
        payload: &segment[HEADER_LEN..],
    })
}

pub fn parse(packet: &[u8]) -> Option<Datagram<'_>> {
    let ip = parse_ipv4(packet)?;
    if ip.protocol != 17 {
        return None;
    }
    parse_udp(ip.source_ip, ip.destination_ip, ip.payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::checksum;

    const SOURCE: u32 = 0x0a00_0202;
    const DESTINATION: u32 = 0x0a00_020f;

    fn make_packet(payload: &[u8]) -> [u8; 64] {
        let mut packet = [0u8; 64];
        let total_length = 20 + HEADER_LEN + payload.len();
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(total_length as u16).to_be_bytes());
        packet[8] = 64;
        packet[9] = 17;
        packet[12..16].copy_from_slice(&SOURCE.to_be_bytes());
        packet[16..20].copy_from_slice(&DESTINATION.to_be_bytes());
        let ip_checksum = checksum::ipv4(&packet[..20]);
        packet[10..12].copy_from_slice(&ip_checksum.to_be_bytes());
        packet[20..22].copy_from_slice(&1234u16.to_be_bytes());
        packet[22..24].copy_from_slice(&53u16.to_be_bytes());
        packet[24..26]
            .copy_from_slice(&((HEADER_LEN + payload.len()) as u16).to_be_bytes());
        packet[28..total_length].copy_from_slice(payload);
        let udp_checksum = checksum::udp(SOURCE, DESTINATION, &packet[20..total_length]);
        packet[26..28].copy_from_slice(&udp_checksum.to_be_bytes());
        packet
    }

    #[test]
    fn parses_a_valid_udp_datagram() {
        let packet = make_packet(b"abc");
        let datagram = parse(&packet[..31]).unwrap();
        assert_eq!(datagram.source_ip, SOURCE);
        assert_eq!(datagram.destination_ip, DESTINATION);
        assert_eq!(datagram.source_port, 1234);
        assert_eq!(datagram.destination_port, 53);
        assert_eq!(datagram.payload, &b"abc"[..]);
    }

    #[test]
    fn rejects_truncated_headers_and_bad_ipv4_checksums() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[0x45; 19]).is_none());
        let mut packet = make_packet(b"abc");
        packet[10] ^= 1;
        assert!(parse(&packet[..31]).is_none());
        let mut packet = make_packet(b"abc");
        packet[8] = 0;
        let ip_checksum = checksum::ipv4(&packet[..20]);
        packet[10..12].copy_from_slice(&ip_checksum.to_be_bytes());
        assert!(parse(&packet[..31]).is_none());
        assert!(parse_udp(SOURCE, DESTINATION, &[0; 7]).is_none());
    }

    #[test]
    fn rejects_a_bad_udp_checksum() {
        let mut packet = make_packet(b"abc");
        packet[28] ^= 1;
        assert!(parse(&packet[..31]).is_none());
    }

    #[test]
    fn accepts_an_unchecked_udp_datagram() {
        let mut packet = make_packet(b"abc");
        packet[26..28].fill(0);
        assert!(parse(&packet[..31]).is_some());
    }

    #[test]
    fn rejects_invalid_lengths_and_fragments() {
        let mut packet = make_packet(b"abc");
        packet[24..26].copy_from_slice(&7u16.to_be_bytes());
        assert!(parse(&packet[..31]).is_none());

        let mut packet = make_packet(b"abc");
        packet[24..26].copy_from_slice(&100u16.to_be_bytes());
        assert!(parse(&packet[..31]).is_none());

        let mut packet = make_packet(b"abc");
        packet[6..8].copy_from_slice(&0x2000u16.to_be_bytes());
        packet[24..26].copy_from_slice(&11u16.to_be_bytes());
        let ip_checksum = checksum::ipv4(&packet[..20]);
        packet[10..12].copy_from_slice(&ip_checksum.to_be_bytes());
        assert!(parse(&packet[..31]).is_none());
    }
}
