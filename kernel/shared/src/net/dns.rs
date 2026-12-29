//! Allocation-free DNS A-record wire codec shared by the SDK and kernel.

pub const MAX_ADDRESSES: usize = 8;
pub const PACKET_CAPACITY: usize = 512;
const MAX_CNAME_STEPS: usize = 8;
const MAX_POINTER_JUMPS: usize = 16;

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

pub fn valid_name(name: &str) -> bool {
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
pub enum PacketError {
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

pub fn parse(packet: &[u8], query: &[u8], output: &mut [u32]) -> Result<usize, PacketError> {
    parse_records(packet, query, output)
}

pub trait Record: Sized {
    const KIND: u16;
    fn read(data: &[u8]) -> Option<Self>;
}
impl Record for u32 {
    const KIND: u16 = 1;
    fn read(data: &[u8]) -> Option<Self> { Some(Self::from_be_bytes(data.try_into().ok()?)) }
}
impl Record for core::net::Ipv6Addr {
    const KIND: u16 = 28;
    fn read(data: &[u8]) -> Option<Self> { Some(Self::from(<[u8; 16]>::try_from(data).ok()?)) }
}

pub fn parse_records<R: Record>(packet: &[u8], query: &[u8], output: &mut [R]) -> Result<usize, PacketError> {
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
    if get16(packet, question_end)? != R::KIND || get16(packet, question_end + 2)? != 1
        || get16(query, question_end)? != R::KIND || get16(query, question_end + 2)? != 1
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
                } else if kind == R::KIND && found < output.len().min(MAX_ADDRESSES) {
                    if let Some(value) = R::read(&packet[data..end]) {
                        output[found] = value;
                        found += 1;
                    }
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

