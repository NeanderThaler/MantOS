pub fn add_bytes(sum: &mut u32, bytes: &[u8]) {
    let mut chunks = bytes.chunks_exact(2);
    for chunk in &mut chunks {
        *sum = sum.wrapping_add(u32::from(u16::from_be_bytes([chunk[0], chunk[1]])));
    }
    if let Some(&last) = chunks.remainder().first() {
        *sum = sum.wrapping_add(u32::from(last) << 8);
    }
}

pub fn finish(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

pub fn ipv4(header: &[u8]) -> u16 {
    let mut sum = 0;
    add_bytes(&mut sum, header);
    finish(sum)
}

pub fn tcp(source: u32, destination: u32, segment: &[u8]) -> u16 {
    transport(6, source, destination, segment)
}

pub fn udp(source: u32, destination: u32, segment: &[u8]) -> u16 {
    transport(17, source, destination, segment)
}

fn transport(protocol: u32, source: u32, destination: u32, segment: &[u8]) -> u16 {
    let mut sum = 0;
    add_bytes(&mut sum, &source.to_be_bytes());
    add_bytes(&mut sum, &destination.to_be_bytes());
    sum = sum.wrapping_add(protocol);
    sum = sum.wrapping_add(segment.len() as u32);
    add_bytes(&mut sum, segment);
    finish(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_handles_odd_lengths() {
        let mut sum = 0;
        add_bytes(&mut sum, &[0x12]);
        assert_eq!(finish(sum), 0xedff);
    }

    #[test]
    fn udp_checksum_covers_the_ipv4_pseudo_header() {
        let segment = [0x04, 0xd2, 0x00, 0x35, 0x00, 0x0b, 0, 0, b'a', b'b', b'c'];
        assert_eq!(udp(0x0a00_0202, 0x0a00_020f, &segment), 0x1e5e);
    }

    #[test]
    fn ipv4_checksum_verifies_a_header() {
        let mut header = [0u8; 20];
        header[0] = 0x45;
        header[2..4].copy_from_slice(&20u16.to_be_bytes());
        header[8] = 64;
        header[9] = 6;
        header[12..16].copy_from_slice(&0x0a00020fu32.to_be_bytes());
        header[16..20].copy_from_slice(&0x0a000202u32.to_be_bytes());
        let checksum = ipv4(&header);
        header[10..12].copy_from_slice(&checksum.to_be_bytes());
        assert_eq!(ipv4(&header), 0);
    }
}
