pub const HEADER_CAPACITY: usize = 4096;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Get,
    Head,
    Put,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContentLength {
    Missing,
    Valid(u64),
    Duplicate,
    Invalid,
    Overflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferEncoding {
    None,
    Chunked,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Slice {
    pub start: usize,
    pub len: usize,
}

impl Slice {
    pub fn get<'a>(self, bytes: &'a [u8]) -> &'a [u8] {
        &bytes[self.start..self.start + self.len]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub method: Method,
    pub method_name: Slice,
    pub target: Slice,
    pub authorization: Option<Slice>,
    pub content_length: ContentLength,
    pub transfer_encoding: TransferEncoding,
    pub expect_continue: bool,
    pub header_length: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParseError {
    Incomplete,
    TooLarge,
    BadRequest,
}

fn token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~')
}

fn trim(value: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = value.len();
    while start < end && matches!(value[start], b' ' | b'\t') {
        start += 1;
    }
    while end > start && matches!(value[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    &value[start..end]
}

fn equal_ignore_case(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn decimal(bytes: &[u8]) -> Result<u64, ContentLength> {
    if bytes.is_empty() {
        return Err(ContentLength::Invalid);
    }
    let mut value = 0u64;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return Err(ContentLength::Invalid);
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(byte - b'0')))
            .ok_or(ContentLength::Overflow)?;
    }
    Ok(value)
}

fn header_end(bytes: &[u8]) -> Result<Option<usize>, ParseError> {
    if let Some(position) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
        let end = position + 4;
        return if end <= HEADER_CAPACITY {
            Ok(Some(end))
        } else {
            Err(ParseError::TooLarge)
        };
    }
    if bytes.len() >= HEADER_CAPACITY {
        Err(ParseError::TooLarge)
    } else {
        Ok(None)
    }
}

/// Parses one complete header. The returned offsets refer to `bytes`.
pub fn parse(bytes: &[u8]) -> Result<Request, ParseError> {
    let Some(end) = header_end(bytes)? else {
        return Err(ParseError::Incomplete);
    };
    let header = &bytes[..end];
    if header.iter().any(|byte| *byte == 0) {
        return Err(ParseError::BadRequest);
    }
    let mut lines = header[..header.len() - 2].split(|byte| *byte == b'\n');
    let first = lines.next().ok_or(ParseError::BadRequest)?;
    let first = first.strip_suffix(b"\r").ok_or(ParseError::BadRequest)?;
    let first_space = first.iter().position(|byte| *byte == b' ').ok_or(ParseError::BadRequest)?;
    let second_space = first[first_space + 1..]
        .iter()
        .position(|byte| *byte == b' ')
        .map(|p| p + first_space + 1)
        .ok_or(ParseError::BadRequest)?;
    if &first[second_space + 1..] != b"HTTP/1.1"
        || first[..first_space].is_empty()
        || !first[..first_space].iter().copied().all(token)
        || second_space == first_space + 1
    {
        return Err(ParseError::BadRequest);
    }
    let method = match &first[..first_space] {
        b"GET" => Method::Get,
        b"HEAD" => Method::Head,
        b"PUT" => Method::Put,
        _ => Method::Other,
    };
    if first[first_space + 1..second_space].iter().any(|byte| *byte == 0 || *byte < 0x20 || *byte == 0x7f) {
        return Err(ParseError::BadRequest);
    }
    let target = Slice { start: first_space + 1, len: second_space - first_space - 1 };
    let mut request = Request {
        method,
        method_name: Slice { start: 0, len: first_space },
        target,
        authorization: None,
        content_length: ContentLength::Missing,
        transfer_encoding: TransferEncoding::None,
        expect_continue: false,
        header_length: end,
    };
    let mut expect_seen = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let line_offset = line.as_ptr() as usize - bytes.as_ptr() as usize;
        let line = line.strip_suffix(b"\r").ok_or(ParseError::BadRequest)?;
        if line.is_empty() || line.iter().any(|byte| *byte == b'\r' || *byte == b'\n' || *byte == 0 || *byte == 0x7f || (*byte < 0x20 && *byte != b'\t')) {
            return Err(ParseError::BadRequest);
        }
        let colon = line.iter().position(|byte| *byte == b':').ok_or(ParseError::BadRequest)?;
        if colon == 0 || !line[..colon].iter().copied().all(token) {
            return Err(ParseError::BadRequest);
        }
        let name = &line[..colon];
        let value = trim(&line[colon + 1..]);
        if equal_ignore_case(name, b"Authorization") {
            if request.authorization.is_some() {
                return Err(ParseError::BadRequest);
            }
            let raw_value = &line[colon + 1..];
            let leading = raw_value
                .iter()
                .position(|byte| !matches!(*byte, b' ' | b'\t'))
                .unwrap_or(raw_value.len());
            request.authorization = Some(Slice { start: line_offset + colon + 1 + leading, len: value.len() });
        } else if equal_ignore_case(name, b"Content-Length") {
            let parsed = decimal(value);
            request.content_length = match (request.content_length, parsed) {
                (ContentLength::Missing, Ok(value)) => ContentLength::Valid(value),
                (ContentLength::Missing, Err(error)) => error,
                _ => ContentLength::Duplicate,
            };
        } else if equal_ignore_case(name, b"Transfer-Encoding") {
            if request.transfer_encoding != TransferEncoding::None {
                return Err(ParseError::BadRequest);
            }
            request.transfer_encoding = if equal_ignore_case(value, b"chunked") {
                TransferEncoding::Chunked
            } else {
                TransferEncoding::Other
            };
        } else if equal_ignore_case(name, b"Expect") {
            if expect_seen {
                return Err(ParseError::BadRequest);
            }
            expect_seen = true;
            request.expect_continue = equal_ignore_case(value, b"100-continue");
        }
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &[u8] = b"PUT /bin/hello HTTP/1.1\r\nHost: example\r\nAuthorization: Basic bWFudG9zOnRlc3RwYXNzd29yZA==\r\nContent-Length: 12\r\nExpect: 100-continue\r\n\r\n";

    #[test]
    fn every_split_is_incomplete_until_the_header_is_complete() {
        for split in 0..VALID.len() {
            assert_eq!(parse(&VALID[..split]), Err(ParseError::Incomplete), "split {split}");
        }
        let request = parse(VALID).unwrap();
        assert_eq!(request.method, Method::Put);
        assert_eq!(request.content_length, ContentLength::Valid(12));
        assert!(request.expect_continue);
    }

    #[test]
    fn rejects_bad_lengths_and_transfer_encoding() {
        assert_eq!(parse(b"PUT / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n").unwrap().content_length, ContentLength::Duplicate);
        assert_eq!(parse(b"PUT / HTTP/1.1\r\nContent-Length: -1\r\n\r\n").unwrap().content_length, ContentLength::Invalid);
        assert_eq!(parse(b"PUT / HTTP/1.1\r\nContent-Length: 18446744073709551616\r\n\r\n").unwrap().content_length, ContentLength::Overflow);
        assert_eq!(parse(b"PUT / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap().transfer_encoding, TransferEncoding::Chunked);
        assert_eq!(parse(b"PUT / HTTP/1.1\r\nContent-Length: 1\n\n").unwrap_err(), ParseError::Incomplete);
    }

    #[test]
    fn rejects_oversized_and_malformed_headers() {
        assert_eq!(parse(&[b'x'; HEADER_CAPACITY]), Err(ParseError::TooLarge));
        assert_eq!(parse(b"GET / HTTP/1.0\r\n\r\n"), Err(ParseError::BadRequest));
        assert_eq!(parse(b"GET / HTTP/1.1\r\nBad Header: x\r\n\r\n"), Err(ParseError::BadRequest));
    }
}
