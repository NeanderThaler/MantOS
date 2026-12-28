use crate::{dns_server, getpid, network_info, ticks, udp_bind, udp_close, udp_connect,
    udp_recv, udp_send, udp_socket, wait_event_kind,
    EVENT_NETWORK};

#[path = "../../../kernel/shared/src/net/dns.rs"]
mod codec;
pub use codec::{build_query, parse_answer, parse_ipv4, valid_name, DnsError, MAX_ADDRESSES, PACKET_CAPACITY};
use codec::PacketError;

const PORT_BASE: u16 = 49152;
const PORT_RANGE: u16 = 16384;

fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn identifiers(attempt: u64, ip: u32) -> (u16, u16) {
    let counter = attempt.wrapping_add(1);
    let stack_address = core::ptr::addr_of!(counter) as usize as u64;
    let seed = ticks()
        ^ u64::from(getpid()) << 32
        ^ u64::from(ip) << 17
        ^ counter.rotate_left(23)
        ^ stack_address.rotate_left(41);
    let first = mix(seed);
    let second = mix(first ^ 0xd6e8_feb5);
    let id = first as u16;
    let port = PORT_BASE + (second as u16 % PORT_RANGE);
    (id, port)
}

fn attempt<R: codec::Record>(server: u32, name: &str, output: &mut [R], number: u64) -> Result<usize, DnsError> {
    let ip = network_info().ip;
    let (id, port) = identifiers(number, ip);
    let mut query = [0u8; PACKET_CAPACITY];
    let query_length = build_query(name, id, &mut query)?;
    query[query_length - 4..query_length - 2].copy_from_slice(&R::KIND.to_be_bytes());
    let fd = udp_socket();
    if fd < 0 {
        return Err(DnsError::NoNetwork);
    }
    let result = (|| {
        if udp_bind(fd as u64, port) < 0 || udp_connect(fd as u64, server, 53) < 0 {
            return Err(DnsError::NoNetwork);
        }
        let start = ticks();
        let timeout = 100 * (1u64 << number);
        let deadline = start.wrapping_add(timeout);
        loop {
            let sent = udp_send(fd as u64, &query[..query_length]);
            if sent == query_length as i64 {
                break;
            }
            if sent < 0 && sent != -2 {
                return Err(DnsError::NoNetwork);
            }
            if ticks().wrapping_sub(start) >= timeout {
                return Err(DnsError::Timeout);
            }
            wait_event_kind(10, EVENT_NETWORK);
        }
        let mut packet = [0u8; PACKET_CAPACITY];
        loop {
            let now = ticks();
            if now.wrapping_sub(start) >= timeout {
                return Err(DnsError::Timeout);
            }
            let length = udp_recv(fd as u64, &mut packet);
            if length > 0 {
                let length = length as usize;
                if length > packet.len() {
                    return Err(DnsError::BadAnswer);
                }
                match codec::parse_records(&packet[..length], &query[..query_length], output) {
                    Ok(count) => return Ok(count),
                    Err(PacketError::Mismatch) => {}
                    Err(PacketError::Malformed) => return Err(DnsError::BadAnswer),
                    Err(PacketError::Dns(error)) => return Err(error),
                }
            } else if length < 0 && length != -2 {
                return Err(DnsError::NoNetwork);
            }
            let remaining = deadline.wrapping_sub(now).min(10) as u32;
            wait_event_kind(remaining.max(1), EVENT_NETWORK);
        }
    })();
    udp_close(fd as u64);
    result
}

/// IPv6 literals or AAAA answers via the configured IPv4 DNS server.
pub fn resolve6(name: &str, output: &mut [core::net::Ipv6Addr]) -> Result<usize, DnsError> {
    if output.is_empty() { return Err(DnsError::NoAddress); }
    if let Ok(ip) = name.parse() {
        output[0] = ip;
        return Ok(1);
    }
    if !valid_name(name) || name.trim_end_matches('.').eq_ignore_ascii_case("localhost") {
        return Err(DnsError::InvalidName);
    }
    let server = dns_server();
    if server == 0 { return Err(DnsError::NoServer); }
    if network_info().ip == 0 { return Err(DnsError::NoNetwork); }
    attempt(server, name, output, 0)
}

/// Resolves using the server selected by DHCP or the fixed network settings.
pub fn resolve(name: &str) -> Result<u32, DnsError> {
    let mut addresses = [0u32; MAX_ADDRESSES];
    let count = resolve_all(name, &mut addresses)?;
    if count == 0 { Err(DnsError::NoAddress) } else { Ok(addresses[0]) }
}

/// Resolves using the server selected by DHCP or the fixed network settings.
pub fn resolve_all(name: &str, output: &mut [u32]) -> Result<usize, DnsError> {
    if parse_ipv4(name).is_some()
        || !valid_name(name)
        || name.eq_ignore_ascii_case("localhost")
        || name.eq_ignore_ascii_case("localhost.")
    {
        return resolve_all_with_server(name, 0, output);
    }
    resolve_all_with_server(name, dns_server(), output)
}

/// Resolves against an explicitly selected server, still on UDP port 53.
pub fn resolve_with_server(name: &str, server: u32) -> Result<u32, DnsError> {
    let mut addresses = [0u32; MAX_ADDRESSES];
    let count = resolve_all_with_server(name, server, &mut addresses)?;
    if count == 0 { Err(DnsError::NoAddress) } else { Ok(addresses[0]) }
}

/// Resolves against an explicitly selected server and returns up to eight A
/// records. Numeric addresses and `localhost` do not need a server.
pub fn resolve_all_with_server(
    name: &str,
    server: u32,
    output: &mut [u32],
) -> Result<usize, DnsError> {
    if let Some(address) = parse_ipv4(name) {
        if output.is_empty() {
            return Err(DnsError::NoAddress);
        }
        output[0] = address;
        return Ok(1);
    }
    if !valid_name(name) {
        return Err(DnsError::InvalidName);
    }
    if name.eq_ignore_ascii_case("localhost") || name.eq_ignore_ascii_case("localhost.") {
        return Err(DnsError::NoAddress);
    }
    if output.is_empty() {
        return Err(DnsError::NoAddress);
    }
    if server == 0 {
        return Err(DnsError::NoServer);
    }
    let info = network_info();
    if info.ip == 0 || info.link == crate::LINK_DOWN || info.link == crate::LINK_MISSING {
        return Err(DnsError::NoNetwork);
    }
    let mut last = DnsError::Timeout;
    for number in 0..3u64 {
        match attempt(server, name, output, number) {
            Ok(count) if count != 0 => return Ok(count),
            Ok(_) => return Err(DnsError::NoAddress),
            Err(error @ (DnsError::NotFound | DnsError::NoAddress | DnsError::Refused
                | DnsError::BadAnswer)) => return Err(error),
            Err(error) => last = error,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn query() -> Vec<u8> {
        let mut bytes = [0u8; PACKET_CAPACITY];
        let length = build_query("WWW.Example.COM", 0x1234, &mut bytes).unwrap();
        bytes[..length].to_vec()
    }

    fn answer() -> Vec<u8> {
        let q = query();
        let mut packet = q.clone();
        packet[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        packet[6..8].copy_from_slice(&1u16.to_be_bytes());
        packet.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 30, 0, 4, 192, 0, 2, 9]);
        packet
    }

    fn parse_packet(packet: &[u8]) -> Result<usize, DnsError> {
        let q = query();
        let mut addresses = [0u32; MAX_ADDRESSES];
        parse_answer(packet, &q, &mut addresses).map(|count| {
            assert!(addresses[..count].iter().all(|address| packet.windows(4).any(|word| word == address.to_be_bytes())));
            count
        })
    }

    #[test]
    fn aaaa_answers_require_the_right_question_and_all_16_bytes() {
        let mut q = query();
        let end = q.len();
        q[end - 3] = 28;
        let mut answer = q.clone();
        answer[2] = 0x81;
        answer[7] = 1;
        let mut out = [core::net::Ipv6Addr::UNSPECIFIED];
        let ip = "fd42::a:b:c:d".parse::<core::net::Ipv6Addr>().unwrap();
        push_record(&mut answer, &[0xc0, 12], 28, &ip.octets());
        assert_eq!(codec::parse_records(&answer, &q, &mut out), Ok(1));
        assert_eq!(out[0], ip);
        assert!(codec::parse_records(&answer, &query(), &mut out).is_err());
        answer.pop();
        assert!(codec::parse_records(&answer, &q, &mut out).is_err());
    }

    #[test]
    fn query_has_one_a_question_and_recursion() {
        let q = query();
        assert_eq!(&q[..12], &[0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&q[12..], b"\x03WWW\x07Example\x03COM\0\0\x01\0\x01");
        assert!(build_query("bad..name", 1, &mut [0; 512]).is_err());
    }

    #[test]
    fn normal_answer_and_case_insensitive_question() {
        assert_eq!(parse_packet(&answer()), Ok(1));
        let mut changed = answer();
        changed[12] = 3;
        changed[13] = b'w';
        changed[14] = b'w';
        changed[15] = b'w';
        assert_eq!(parse_packet(&changed), Ok(1));
    }

    #[test]
    fn at_most_eight_addresses_are_returned() {
        let mut packet = query();
        packet[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        packet[6..8].copy_from_slice(&9u16.to_be_bytes());
        for index in 1..=9u8 {
            push_record(&mut packet, &[0xc0, 0x0c], 1, &[192, 0, 2, index]);
        }
        let q = query();
        let mut addresses = [0u32; MAX_ADDRESSES];
        assert_eq!(parse_answer(&packet, &q, &mut addresses), Ok(8));
        assert_eq!(addresses[7], 0xc000_0208);
    }

    fn wire_name(name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for label in name.split('.') {
            bytes.push(label.len() as u8);
            bytes.extend_from_slice(label.as_bytes());
        }
        bytes.push(0);
        bytes
    }

    fn push_record(packet: &mut Vec<u8>, owner: &[u8], kind: u16, data: &[u8]) {
        packet.extend_from_slice(owner);
        packet.extend_from_slice(&kind.to_be_bytes());
        packet.extend_from_slice(&1u16.to_be_bytes());
        packet.extend_from_slice(&30u32.to_be_bytes());
        packet.extend_from_slice(&(data.len() as u16).to_be_bytes());
        packet.extend_from_slice(data);
    }

    #[test]
    fn cname_chain_is_followed_only_for_its_records() {
        let mut packet = query();
        packet[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        packet[6..8].copy_from_slice(&4u16.to_be_bytes());
        let alias = wire_name("alias.example.com");
        let first_target = packet.len() + 12;
        push_record(&mut packet, &[0xc0, 0x0c], 5, &alias);
        let final_name = wire_name("final.example.com");
        let second_target = packet.len() + 12;
        let owner = [(0xc0 | (first_target >> 8)) as u8, first_target as u8];
        push_record(&mut packet, &owner, 5, &final_name);
        let owner = [(0xc0 | (second_target >> 8)) as u8, second_target as u8];
        push_record(&mut packet, &owner, 1, &[192, 0, 2, 44]);
        push_record(&mut packet, &[0xc0, 0x0c], 1, &[192, 0, 2, 99]);
        let q = query();
        let mut addresses = [0u32; 8];
        assert_eq!(parse_answer(&packet, &q, &mut addresses), Ok(1));
        assert_eq!(addresses[0], 0xc000_022c);
    }

    #[test]
    fn compression_rejects_loops_forward_pointers_and_header_pointers() {
        let at = answer().len() - 16;
        for pointer in [0, 1, 11, at, at + 2] {
            let mut packet = answer();
            packet[at] = 0xc0 | (pointer >> 8) as u8;
            packet[at + 1] = pointer as u8;
            assert!(parse_packet(&packet).is_err(), "{pointer}");
        }
    }

    #[test]
    fn truncation_at_every_length_never_panics_or_invents_an_address() {
        let packet = answer();
        for length in 0..packet.len() {
            let _ = parse_packet(&packet[..length]);
        }
        let mut truncated = packet.clone();
        truncated[2..4].copy_from_slice(&0x8380u16.to_be_bytes());
        for length in 0..truncated.len() {
            let _ = parse_packet(&truncated[..length]);
        }
    }

    #[test]
    fn every_single_byte_flip_is_safe() {
        let packet = answer();
        for at in 0..packet.len() {
            for bit in 0..8 {
                let mut changed = packet.clone();
                changed[at] ^= 1 << bit;
                let _ = parse_packet(&changed);
            }
        }
    }

    #[test]
    fn wrong_id_question_and_rcode_are_distinguished() {
        let mut wrong = answer();
        wrong[0] ^= 1;
        assert_eq!(parse_packet(&wrong), Err(DnsError::BadAnswer));
        let mut question = answer();
        question[13] = b'x';
        assert_eq!(parse_packet(&question), Err(DnsError::BadAnswer));
        let mut missing = answer();
        missing[3] = 3;
        assert_eq!(parse_packet(&missing), Err(DnsError::NotFound));
        let mut no_address = answer();
        no_address[6..8].copy_from_slice(&0u16.to_be_bytes());
        no_address.truncate(no_address.len() - 16);
        assert_eq!(parse_packet(&no_address), Err(DnsError::NoAddress));
    }

    #[test]
    fn numeric_and_localhost_results_do_not_need_a_server() {
        let mut addresses = [0u32; MAX_ADDRESSES];
        assert_eq!(resolve_all_with_server("192.168.1.1", 0, &mut addresses), Ok(1));
        assert_eq!(addresses[0], 0xc0a8_0101);
        assert_eq!(resolve("192.168.1.1"), Ok(0xc0a8_0101));
        assert_eq!(resolve("localhost"), Err(DnsError::NoAddress));
        assert_eq!(resolve_all_with_server("localhost", 0, &mut addresses),
            Err(DnsError::NoAddress));
        assert_eq!(resolve_all_with_server("bad..name", 0, &mut addresses),
            Err(DnsError::InvalidName));
    }

    #[test]
    fn names_and_numeric_addresses_follow_the_rules() {
        for valid in ["a", "a.", "example.com", "a_b-c.9", "localhost.", &"a".repeat(63)] {
            assert!(valid_name(valid), "{valid}");
        }
        assert!(valid_name(&"a.".repeat(127)));
        for invalid in ["", ".", "a..b", "a b", "a/b", "é", &"a".repeat(64), &"a.".repeat(128)] {
            assert!(!valid_name(invalid), "{invalid}");
        }
        assert_eq!(parse_ipv4("192.168.1.1"), Some(0xc0a8_0101));
        assert_eq!(parse_ipv4("192.168.1"), None);
        assert_eq!(parse_ipv4("192.168.1.256"), None);
    }
}
