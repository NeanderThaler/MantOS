pub const HEADER_CAPACITY: usize = 4096;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Get,
    Head,
    Put,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request<'a> {
    pub line: &'a [u8],
    pub method: Option<Method>,
    pub target: &'a [u8],
    pub authorization: Option<&'a [u8]>,
    pub content_length: Option<u64>,
    pub transfer_encoding: bool,
    pub expect: bool,
    pub header_len: usize,
}
pub fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
}
fn token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}
fn trim(mut value: &[u8]) -> &[u8] {
    while value.first().is_some_and(|b| matches!(b, b' ' | b'\t')) {
        value = &value[1..];
    }
    while value.last().is_some_and(|b| matches!(b, b' ' | b'\t')) {
        value = &value[..value.len() - 1];
    }
    value
}
fn eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}
fn length(value: &[u8]) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    value.iter().try_fold(0u64, |n, b| {
        if !b.is_ascii_digit() {
            return None;
        }
        n.checked_mul(10)?.checked_add(u64::from(*b - b'0'))
    })
}
/// `Ok(None)` means that more header bytes are needed.
pub fn parse(bytes: &[u8]) -> Result<Option<Request<'_>>, u16> {
    let Some(end) = find_header_end(bytes) else {
        return if bytes.len() >= HEADER_CAPACITY {
            Err(431)
        } else {
            Ok(None)
        };
    };
    if end > HEADER_CAPACITY {
        return Err(431);
    }
    let mut lines = bytes[..end - 2].split(|b| *b == b'\n');
    let line = lines
        .next()
        .and_then(|l| l.strip_suffix(b"\r"))
        .ok_or(400u16)?;
    let mut parts = line.split(|b| *b == b' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(400);
    };
    if method.is_empty()
        || target.is_empty()
        || version != b"HTTP/1.1"
        || !method.iter().copied().all(token)
        || target.iter().any(|b| *b == 0 || *b < 0x20 || *b == 0x7f)
    {
        return Err(400);
    }
    let mut request = Request {
        line,
        method: match method {
            b"GET" => Some(Method::Get),
            b"HEAD" => Some(Method::Head),
            b"PUT" => Some(Method::Put),
            _ => None,
        },
        target,
        authorization: None,
        content_length: None,
        transfer_encoding: false,
        expect: false,
        header_len: end,
    };
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let line = line.strip_suffix(b"\r").ok_or(400u16)?;
        if line.is_empty()
            || line
                .iter()
                .any(|b| *b == 0 || *b == 0x7f || (*b < 0x20 && *b != b'\t') || *b == b'\r')
        {
            return Err(400);
        }
        let colon = line.iter().position(|b| *b == b':').ok_or(400u16)?;
        if colon == 0 || !line[..colon].iter().copied().all(token) {
            return Err(400);
        }
        let (name, value) = (&line[..colon], trim(&line[colon + 1..]));
        if eq(name, b"Authorization") {
            if request.authorization.is_some() {
                return Err(400);
            }
            request.authorization = Some(value);
        } else if eq(name, b"Content-Length") {
            if request.content_length.is_some() {
                return Err(400);
            }
            request.content_length = Some(length(value).ok_or(400u16)?);
        } else if eq(name, b"Transfer-Encoding") {
            request.transfer_encoding = true;
        } else if eq(name, b"Expect") {
            request.expect = eq(value, b"100-continue");
        }
    }
    Ok(Some(request))
}
#[cfg(test)]
mod tests {
    use super::*;
    const GOOD: &[u8] = b"PUT /bin/hello HTTP/1.1\r\nAuthorization: Basic abc\r\nContent-Length: 12\r\nExpect: 100-continue\r\n\r\n";
    #[test]
    fn splits_and_lengths() {
        for n in 0..GOOD.len() {
            assert!(matches!(parse(&GOOD[..n]), Ok(None)));
        }
        let r = parse(GOOD).unwrap().unwrap();
        assert_eq!(r.method, Some(Method::Put));
        assert_eq!(r.content_length, Some(12));
        assert!(r.expect);
        assert_eq!(
            parse(b"PUT / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n"),
            Err(400)
        );
        assert_eq!(
            parse(b"PUT / HTTP/1.1\r\nContent-Length: -1\r\n\r\n"),
            Err(400)
        );
        assert_eq!(
            parse(b"PUT / HTTP/1.1\r\nContent-Length: 18446744073709551616\r\n\r\n"),
            Err(400)
        );
        assert!(
            parse(b"PUT / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
                .unwrap()
                .unwrap()
                .transfer_encoding
        );
    }
    #[test]
    fn malformed_and_large_headers() {
        assert_eq!(parse(&[b'x'; HEADER_CAPACITY]), Err(431));
        assert_eq!(parse(b"GET / HTTP/1.0\r\n\r\n"), Err(400));
        assert_eq!(parse(b"GET / HTTP/1.1\r\nBad Header: x\r\n\r\n"), Err(400));
    }
}
