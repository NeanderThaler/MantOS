//! Small DNS A-record client. The codec is allocation-free and also runs in
//! host-side tests; only the functions at the bottom make system calls.

use crate::{dns_server, getpid, network_info, ticks, udp_bind, udp_close, udp_connect,
    udp_recv, udp_send, udp_socket, wait_event};

pub const MAX_ADDRESSES: usize = 8;
const PACKET_CAPACITY: usize = 512;
const MAX_CNAME_STEPS: usize = 8;
const MAX_POINTER_JUMPS: usize = 16;
const PORT_BASE: u16 = 49152;
const PORT_RANGE: u16 = 16384;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DnsError {
    InvalidName,
    NoServer,
    NoNetwork,
    NotFound,
    NoAddress,
    Refused,
    Timeout,
    BadAnswer,
}

impl DnsError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidName => "invalid name",
            Self::NoServer => "no DNS server is configured",
            Self::NoNetwork => "no network address or connection",
            Self::NotFound => "name does not exist",
            Self::NoAddress => "name has no IPv4 address",
            Self::Refused => "DNS server refused the query",
            Self::Timeout => "DNS server did not answer",
            Self::BadAnswer => "DNS server returned a bad answer",
        }
    }
}

#[derive(Clone, Copy)]
struct Name {
    bytes: [u8; 255],
    length: usize,
}

impl Name {
    const EMPTY: Self = Self { bytes: [0; 255], length: 0 };

    fn from_query(query: &[u8]) -> Option<Self> {
        let mut name = Self::EMPTY;
        let mut at = 12usize;
        loop {
            let length = usize::from(*query.get(at)?);
            at += 1;
            if length == 0 {
                if at - 12 > 255 {
                    return None;
                }
                name.bytes[..at - 12].copy_from_slice(query.get(12..at)?);
                name.length = at - 12;
                return Some(name);
            }
            if length > 63 || name.length + 1 + length + 1 > 255 {
                return None;
            }
            let end = at.checked_add(length)?;
            name.bytes[name.length] = length as u8;
            name.bytes[name.length + 1..name.length + 1 + length]
                .copy_from_slice(query.get(at..end)?);
            name.length += 1 + length;
            at = end;
        }
    }

    fn equal(&self, other: &Self) -> bool {
        self.length == other.length && self.bytes[..self.length]
            .iter()
            .zip(&other.bytes[..other.length])
            .all(|(left, right)| ascii_lower(*left) == ascii_lower(*right))
    }
}

fn ascii_lower(byte: u8) -> u8 {
    if byte.is_ascii_uppercase() { byte + (b'a' - b'A') } else { byte }
}

/// Reads one dotted-quad address without accepting trailing text.
pub fn parse_ipv4(text: &str) -> Option<u32> {
    let mut parts = text.split('.');
    let mut address = 0u32;
    for _ in 0..4 {
        address = address << 8 | u32::from(parts.next()?.parse::<u8>().ok()?);
    }
    parts.next().is_none().then_some(address)
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let without_dot = bytes.strip_suffix(b".").unwrap_or(bytes);
    if without_dot.is_empty() || without_dot.len() > 253 {
        return false;
    }
    let mut label = 0usize;
    for &byte in without_dot {
        if byte == b'.' {
            if label == 0 {
                return false;
            }
            label = 0;
        } else {
            if !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
                || label == 63
            {
                return false;
            }
            label += 1;
        }
    }
    label != 0
}

/// Builds one recursive A question. The returned slice is the query bytes.
pub fn build_query(name: &str, id: u16, output: &mut [u8; PACKET_CAPACITY]) -> Result<usize, DnsError> {
    if !valid_name(name) {
        return Err(DnsError::InvalidName);
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    if output.len() < 12 {
        return Err(DnsError::BadAnswer);
    }
    output[..12].fill(0);
    output[..2].copy_from_slice(&id.to_be_bytes());
    output[2..4].copy_from_slice(&0x0100u16.to_be_bytes());
    output[4..6].copy_from_slice(&1u16.to_be_bytes());
    let mut at = 12usize;
    for label in name.split('.') {
        let bytes = label.as_bytes();
        let Some(slot) = output.get_mut(at) else { return Err(DnsError::BadAnswer) };
        *slot = bytes.len() as u8;
        at += 1;
        let Some(end) = at.checked_add(bytes.len()) else { return Err(DnsError::BadAnswer) };
        let Some(destination) = output.get_mut(at..end) else { return Err(DnsError::BadAnswer) };
        destination.copy_from_slice(bytes);
        at = end;
    }
    let Some(end) = at.checked_add(5) else { return Err(DnsError::BadAnswer) };
    let Some(question) = output.get_mut(at..end) else { return Err(DnsError::BadAnswer) };
    question[0] = 0;
    question[1..3].copy_from_slice(&1u16.to_be_bytes());
    question[3..5].copy_from_slice(&1u16.to_be_bytes());
    Ok(end)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PacketError {
    Mismatch,
    Malformed,
    Dns(DnsError),
}

impl From<DnsError> for PacketError {
    fn from(error: DnsError) -> Self { Self::Dns(error) }
}

fn get16(bytes: &[u8], at: usize) -> Result<u16, PacketError> {
    let end = at.checked_add(2).ok_or(PacketError::Malformed)?;
    let bytes = bytes.get(at..end).ok_or(PacketError::Malformed)?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn get32(bytes: &[u8], at: usize) -> Result<u32, PacketError> {
    let end = at.checked_add(4).ok_or(PacketError::Malformed)?;
    let bytes = bytes.get(at..end).ok_or(PacketError::Malformed)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Decodes a possibly compressed name into DNS wire format. Pointers must go
/// backwards into the message body, never into its header.
fn decode_name<'a>(packet: &'a [u8], start: usize) -> Result<(Name, usize), PacketError> {
    let mut name = Name::EMPTY;
    let mut at = start;
    let mut consumed = None;
    let mut jumps = 0usize;
    loop {
        let length = usize::from(*packet.get(at).ok_or(PacketError::Malformed)?);
        if length & 0xc0 == 0xc0 {
            let second = usize::from(*packet.get(at + 1).ok_or(PacketError::Malformed)?);
            let pointer = (length & 0x3f) << 8 | second;
            if pointer < 12 || pointer >= at || jumps == MAX_POINTER_JUMPS {
                return Err(PacketError::Malformed);
            }
            if consumed.is_none() {
                consumed = Some(at + 2 - start);
            }
            jumps += 1;
            at = pointer;
            continue;
        }
        if length & 0xc0 != 0 || length > 63 {
            return Err(PacketError::Malformed);
        }
        at += 1;
        if length == 0 {
            if name.length > 254 {
                return Err(PacketError::Malformed);
            }
            name.bytes[name.length] = 0;
            name.length += 1;
            return Ok((name, consumed.unwrap_or_else(|| at - start)));
        }
        let end = at.checked_add(length).ok_or(PacketError::Malformed)?;
        let label = packet.get(at..end).ok_or(PacketError::Malformed)?;
        if name.length + 1 + length + 1 > 255 {
            return Err(PacketError::Malformed);
        }
        name.bytes[name.length] = length as u8;
        name.bytes[name.length + 1..name.length + 1 + length].copy_from_slice(label);
        name.length += 1 + length;
        at = end;
    }
}

fn parse(packet: &[u8], query: &[u8], output: &mut [u32]) -> Result<usize, PacketError> {
    if packet.len() < 2 || query.len() < 12 {
        return Err(PacketError::Malformed);
    }
    let id = get16(packet, 0)?;
    if id != get16(query, 0)? {
        return Err(PacketError::Mismatch);
    }
    if packet.len() < 12 || query.len() < 17 {
        return Err(PacketError::Malformed);
    }
    if packet[2] & 0x80 == 0 {
        return Err(PacketError::Mismatch);
    }
    let flags = get16(packet, 2)?;
    if get16(packet, 4)? != 1 || get16(query, 4)? != 1 {
        return Err(PacketError::Mismatch);
    }
    let (question, used) = decode_name(packet, 12).map_err(|_| PacketError::Mismatch)?;
    let wanted = Name::from_query(query).ok_or(PacketError::Malformed)?;
    if !question.equal(&wanted) {
        return Err(PacketError::Mismatch);
    }
    let question_end = 12usize.checked_add(used).ok_or(PacketError::Malformed)?;
    if get16(packet, question_end)? != 1 || get16(packet, question_end + 2)? != 1
        || get16(query, question_end)? != 1 || get16(query, question_end + 2)? != 1
    {
        return Err(PacketError::Mismatch);
    }
    let rcode = flags & 0x000f;
    if rcode == 3 {
        return Err(PacketError::Dns(DnsError::NotFound));
    }
    if rcode != 0 {
        return Err(PacketError::Dns(DnsError::Refused));
    }
    let truncated = flags & 0x0200 != 0;
    let answers = usize::from(get16(packet, 6)?);
    let authority = usize::from(get16(packet, 8)?);
    let additional = usize::from(get16(packet, 10)?);
    let mut at = question_end + 4;
    let mut current = wanted;
    let mut found = 0usize;
    let mut cnames = 0usize;
    let mut record = 0usize;
    let total = answers.checked_add(authority).and_then(|n| n.checked_add(additional))
        .ok_or(PacketError::Malformed)?;
    while record < total {
        let in_answers = record < answers;
        let start = at;
        let parsed = (|| {
            let (owner, used) = decode_name(packet, at)?;
            at += used;
            let kind = get16(packet, at)?;
            let class = get16(packet, at + 2)?;
            let _ttl = get32(packet, at + 4)?;
            let length = usize::from(get16(packet, at + 8)?);
            let data = at + 10;
            let end = data.checked_add(length).ok_or(PacketError::Malformed)?;
            if end > packet.len() {
                return Err(PacketError::Malformed);
            }
            if in_answers && owner.equal(&current) && class == 1 {
                if kind == 5 {
                    let (target, target_used) = decode_name(packet, data)?;
                    if target_used != length {
                        return Err(PacketError::Malformed);
                    }
                    cnames += 1;
                    if cnames > MAX_CNAME_STEPS {
                        return Err(PacketError::Malformed);
                    }
                    current = target;
                } else if kind == 1 && length == 4 && found < output.len().min(MAX_ADDRESSES) {
                    output[found] = get32(packet, data)?;
                    found += 1;
                }
            }
            at = end;
            Ok(())
        })();
        if let Err(error) = parsed {
            if truncated && found != 0 {
                break;
            }
            return Err(error);
        }
        if at <= start {
            return Err(PacketError::Malformed);
        }
        record += 1;
    }
    // Records outside the answer section are not used, but their bounds still
    // have to be sane. A truncated packet may end in the middle of one.
    if truncated {
        if found != 0 {
            return Ok(found);
        }
        return Err(PacketError::Malformed);
    }
    if at != packet.len() {
        return Err(PacketError::Malformed);
    }
    if found == 0 {
        Err(PacketError::Dns(DnsError::NoAddress))
    } else {
        Ok(found)
    }
}

/// Parses an answer and writes at most eight IPv4 addresses. `query` is the
/// exact query for which this answer is expected.
pub fn parse_answer(packet: &[u8], query: &[u8], output: &mut [u32]) -> Result<usize, DnsError> {
    match parse(packet, query, output) {
        Ok(count) => Ok(count),
        Err(PacketError::Dns(error)) => Err(error),
        Err(PacketError::Mismatch | PacketError::Malformed) => Err(DnsError::BadAnswer),
    }
}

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

fn attempt(server: u32, name: &str, output: &mut [u32], number: u64) -> Result<usize, DnsError> {
    let ip = network_info().ip;
    let (id, port) = identifiers(number, ip);
    let mut query = [0u8; PACKET_CAPACITY];
    let query_length = build_query(name, id, &mut query)?;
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
            wait_event(10);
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
                match parse(&packet[..length], &query[..query_length], output) {
                    Ok(count) => return Ok(count),
                    Err(PacketError::Mismatch) => {}
                    Err(PacketError::Malformed) => return Err(DnsError::BadAnswer),
                    Err(PacketError::Dns(error)) => return Err(error),
                }
            } else if length < 0 && length != -2 {
                return Err(DnsError::NoNetwork);
            }
            let remaining = deadline.wrapping_sub(now).min(10) as u32;
            wait_event(remaining.max(1));
        }
    })();
    udp_close(fd as u64);
    result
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
