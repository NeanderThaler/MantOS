//! A small HTTP client: `GET` without encryption.
//!
//! The server may be broken or hostile. Its headers, numbers and lengths are limited
//! and checked, and text from it can contain anything except control characters.

use crate::tcp;
use alloc::{format, string::String, vec::Vec};
use core::net::Ipv6Addr;

const HEADER_LIMIT: usize = 8192;
const MAX_REDIRECTS: usize = 5;
const IDLE_TICKS: u64 = 3000;
const WOULD_BLOCK: i64 = -2;
type Result<T> = core::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error {
    pub message: &'static str,
    pub address: Option<String>,
}

impl Error {
    const fn new(message: &'static str) -> Self {
        Self {
            message,
            address: None,
        }
    }
    const INVALID: Self = Self::new("invalid URL");
    const TIMEOUT: Self = Self::new("no answer for 30 seconds");
    const NO_ANSWER: Self = Self::new("no answer from server");
    const IO: Self = Self::new("could not read or write connection");
    const PROTOCOL: Self = Self::new("invalid HTTP response");
    const EARLY_END: Self = Self::new("connection ended too early");
    const REDIRECT_LIMIT: Self = Self::new("too many redirects");
    const TOO_LARGE: Self = Self::new("the page or file is too large");
    const MEMORY: Self = Self::new("out of memory");

    fn connect(error: tcp::ConnectError) -> Self {
        Self::new(error.message())
    }

    fn https(address: String) -> Self {
        Self {
            message: "https is not supported",
            address: Some(address),
        }
    }
}

pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    pub fn parse(text: &str) -> Result<Self> {
        if text
            .bytes()
            .any(|b| !b.is_ascii() || b <= 0x20 || b == 0x7f)
        {
            return Err(Error::INVALID);
        }
        if let Some(address) = text.strip_prefix("https://") {
            return Err(Error::https(format!("https://{address}")));
        }
        let rest = text.strip_prefix("http://").unwrap_or(text);
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => match rest.split_once('?') {
                Some((authority, query)) => (authority, format!("/?{query}")),
                None => (rest, String::from("/")),
            },
        };
        let (host, suffix) = if authority.starts_with('[') {
            let end = authority.find(']').ok_or(Error::INVALID)?;
            authority[1..end].parse::<Ipv6Addr>().map_err(|_| Error::INVALID)?;
            (&authority[..=end], &authority[end + 1..])
        } else {
            let end = authority.find(':').unwrap_or(authority.len());
            let (host, suffix) = authority.split_at(end);
            if host.is_empty() || host.contains(['[', ']']) {
                return Err(Error::INVALID);
            }
            (host, suffix)
        };
        let port = if suffix.is_empty() {
            80
        } else {
            let digits = suffix.strip_prefix(':').ok_or(Error::INVALID)?;
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::INVALID);
            }
            let port = digits.parse::<u16>().map_err(|_| Error::INVALID)?;
            if port == 0 {
                return Err(Error::INVALID);
            }
            port
        };
        Ok(Self {
            host: String::from(host),
            port,
            path,
        })
    }

    /// The address that a redirect from this one means.
    fn follow(&self, location: &str) -> Result<Self> {
        if location.contains("://") {
            return Self::parse(location);
        }
        if location.starts_with("//") {
            return Self::parse(&format!("http:{location}"));
        }
        let page = self.path.split('?').next().unwrap_or("");
        let folder = match location.starts_with('/') {
            true => "",
            false => &page[..=page.rfind('/').unwrap_or(0)],
        };
        Self::parse(&format!(
            "http://{}:{}{folder}{location}",
            self.host, self.port
        ))
    }
}

pub struct Response {
    pub status: u16,
    pub reason: String,
    pub length: Option<u64>,
    chunked: bool,
    /// Only for a redirect.
    location: Option<String>,
}

struct Reader<'a> {
    source: &'a mut dyn FnMut(&mut [u8]) -> Result<usize>,
    buffer: Vec<u8>,
    headers: usize,
}

impl<'a> Reader<'a> {
    fn new(source: &'a mut dyn FnMut(&mut [u8]) -> Result<usize>) -> Self {
        Self {
            source,
            buffer: Vec::new(),
            headers: 0,
        }
    }

    fn fill(&mut self) -> Result<usize> {
        let mut input = [0u8; 2048];
        let count = (self.source)(&mut input)?;
        self.buffer.try_reserve(count).map_err(|_| Error::MEMORY)?;
        self.buffer.extend_from_slice(&input[..count]);
        Ok(count)
    }

    fn line(&mut self, counted: bool) -> Result<String> {
        loop {
            let Some(end) = self.buffer.windows(2).position(|window| window == b"\r\n") else {
                if self.buffer.len() > HEADER_LIMIT {
                    return Err(Error::PROTOCOL);
                }
                if self.fill()? == 0 {
                    return Err(Error::EARLY_END);
                }
                continue;
            };
            let raw = &self.buffer[..end];
            if raw.iter().any(|b| b.is_ascii_control() && *b != b'\t') {
                return Err(Error::PROTOCOL);
            }
            let text = String::from_utf8_lossy(raw).into_owned();
            let size = raw.len() + 2;
            self.buffer.drain(..size);
            if counted {
                self.headers += size;
                if self.headers > HEADER_LIMIT {
                    return Err(Error::PROTOCOL);
                }
            }
            return Ok(text);
        }
    }

    fn take(&mut self, max: usize) -> Result<Vec<u8>> {
        if self.buffer.is_empty() && self.fill()? == 0 {
            return Ok(Vec::new());
        }
        let amount = max.min(self.buffer.len());
        let part = self.buffer[..amount].to_vec();
        self.buffer.drain(..amount);
        Ok(part)
    }
}

fn number(text: &str, radix: u32) -> Option<u64> {
    // The function below also takes a plus sign.
    let valid = text.chars().all(|character| character.is_digit(radix));
    u64::from_str_radix(text, radix).ok().filter(|_| valid)
}

fn response(reader: &mut Reader) -> Result<Response> {
    if reader.fill()? == 0 {
        return Err(Error::NO_ANSWER);
    }
    loop {
        let status_line = reader.line(true)?;
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or("");
        if version != "HTTP/1.0" && version != "HTTP/1.1" {
            return Err(Error::PROTOCOL);
        }
        let status = parts.next().and_then(|text| number(text, 10));
        let status = status
            .filter(|status| (100..600).contains(status))
            .ok_or(Error::PROTOCOL)? as u16;
        let reason = String::from(parts.next().unwrap_or(""));
        let mut length = None;
        let mut chunked = false;
        let mut location = None;
        loop {
            let line = reader.line(true)?;
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').ok_or(Error::PROTOCOL)?;
            if name.is_empty() {
                return Err(Error::PROTOCOL);
            }
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                let parsed = number(value, 10).ok_or(Error::PROTOCOL)?;
                if length.replace(parsed).is_some_and(|old| old != parsed) {
                    return Err(Error::PROTOCOL);
                }
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                if !value.eq_ignore_ascii_case("chunked") {
                    return Err(Error::PROTOCOL);
                }
                chunked = true;
            } else if name.eq_ignore_ascii_case("location") {
                location = Some(String::from(value));
            }
        }
        if (100..200).contains(&status) {
            continue;
        }
        if chunked && length.is_some() {
            return Err(Error::PROTOCOL);
        }
        let location = location.filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308));
        return Ok(Response {
            status,
            reason,
            length,
            chunked,
            location,
        });
    }
}

/// The decoded content, and who is told about its growth.
struct Body<'a> {
    bytes: Vec<u8>,
    limit: usize,
    progress: &'a mut dyn FnMut(usize),
}

impl Body<'_> {
    /// Takes as many bytes as announced, or everything until the end.
    fn copy(&mut self, reader: &mut Reader, mut left: Option<u64>) -> Result<()> {
        while left != Some(0) {
            let part = reader.take(left.map_or(2048, |left| left.min(2048) as usize))?;
            if part.is_empty() {
                return if left.is_some() {
                    Err(Error::EARLY_END)
                } else {
                    Ok(())
                };
            }
            left = left.map(|left| left - part.len() as u64);
            if part.len() > self.limit - self.bytes.len() {
                return Err(Error::TOO_LARGE);
            }
            self.bytes
                .try_reserve(part.len())
                .map_err(|_| Error::MEMORY)?;
            self.bytes.extend_from_slice(&part);
            (self.progress)(self.bytes.len());
        }
        Ok(())
    }

    fn read(&mut self, reader: &mut Reader, response: &Response) -> Result<()> {
        if matches!(response.status, 204 | 304) {
            return Ok(());
        }
        if !response.chunked {
            return self.copy(reader, response.length);
        }
        loop {
            let line = reader.line(false)?;
            let size = line.split(';').next().unwrap_or("").trim();
            let size = number(size, 16).ok_or(Error::PROTOCOL)?;
            if size == 0 {
                break;
            }
            self.copy(reader, Some(size))?;
            if !reader.line(false)?.is_empty() {
                return Err(Error::PROTOCOL);
            }
        }
        while !reader.line(true)?.is_empty() {}
        Ok(())
    }
}

fn idle(last: &mut u64) -> Result<()> {
    if crate::ticks().wrapping_sub(*last) >= IDLE_TICKS {
        Err(Error::TIMEOUT)
    } else {
        crate::wait_event_kind(10, crate::EVENT_NETWORK);
        Ok(())
    }
}

fn send_all(fd: u64, mut bytes: &[u8], last: &mut u64) -> Result<()> {
    while !bytes.is_empty() {
        match crate::send(fd, bytes) {
            count if count > 0 => {
                bytes = &bytes[count as usize..];
                *last = crate::ticks();
            }
            WOULD_BLOCK => idle(last)?,
            _ => return Err(Error::IO),
        }
    }
    Ok(())
}

fn request(url: &Url) -> String {
    let port = if url.port == 80 {
        String::new()
    } else {
        format!(":{}", url.port)
    };
    format!(
        "GET {} HTTP/1.1\r\nHost: {}{port}\r\nUser-Agent: MantOS\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        url.path, url.host,
    )
}

fn run(
    url: &Url,
    ipv6_only: bool,
    limit: usize,
    progress: &mut dyn FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    let fd = if ipv6_only && !url.host.starts_with('[') {
        let mut addresses = [Ipv6Addr::UNSPECIFIED; crate::dns::MAX_ADDRESSES];
        let count = crate::dns::resolve6(&url.host, &mut addresses)
            .map_err(|err| Error::connect(err.into()))?;
        let mut result = Err(tcp::ConnectError::NoRoute);
        for &address in &addresses[..count] {
            result = tcp::open6(address, url.port);
            if result.is_ok() {
                break;
            }
        }
        result
    } else {
        tcp::open(&url.host, url.port)
    }.map_err(Error::connect)?;
    let result = exchange(fd, url, limit, progress);
    let _ = crate::close(fd);
    result
}

fn exchange(
    fd: u64,
    url: &Url,
    limit: usize,
    progress: &mut dyn FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    let request = request(url);
    let mut last = crate::ticks();
    send_all(fd, request.as_bytes(), &mut last)?;
    let mut source = |output: &mut [u8]| loop {
        match crate::recv(fd, output) {
            count if count >= 0 => {
                last = crate::ticks();
                return Ok(count as usize);
            }
            WOULD_BLOCK => idle(&mut last)?,
            _ => return Err(Error::IO),
        }
    };
    let mut reader = Reader::new(&mut source);
    let response = response(&mut reader)?;
    if response.length.is_some_and(|length| length > limit as u64) {
        return Err(Error::TOO_LARGE);
    }
    let mut body = Body {
        bytes: Vec::new(),
        limit,
        progress: &mut |bytes| progress(bytes, response.length),
    };
    // The connection is closed anyway, so nobody needs the text of a redirect.
    if response.location.is_none() {
        body.read(&mut reader, &response)?;
    }
    let bytes = body.bytes;
    Ok((response, bytes))
}

/// Loads a page and follows redirects. `progress` gets the size so far, and the
/// final size if the server told it.
pub fn get(
    text: &str,
    limit: usize,
    progress: impl FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    get_with_family(text, limit, false, progress)
}

/// With `ipv6_only`, resolve names through AAAA on every hop, including redirects.
pub fn get_with_family(
    text: &str,
    limit: usize,
    ipv6_only: bool,
    mut progress: impl FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    let mut url = Url::parse(text)?;
    for _ in 0..=MAX_REDIRECTS {
        let (response, body) = run(&url, ipv6_only, limit, &mut progress)?;
        match &response.location {
            Some(location) => url = url.follow(location)?,
            None => return Ok((response, body)),
        }
    }
    Err(Error::REDIRECT_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn parse(input: &[u8], piece: usize) -> Result<(Response, Vec<u8>, Option<String>)> {
        let mut at = 0;
        let mut source = |output: &mut [u8]| {
            if at == input.len() {
                return Ok(0);
            }
            let count = piece.min(output.len()).min(input.len() - at);
            output[..count].copy_from_slice(&input[at..at + count]);
            at += count;
            Ok(count)
        };
        let mut reader = Reader::new(&mut source);
        let response = response(&mut reader)?;
        let mut body = Body {
            bytes: Vec::new(),
            limit: 9,
            progress: &mut |_| {},
        };
        body.read(&mut reader, &response)?;
        let bytes = body.bytes;
        let location = response.location.clone();
        Ok((response, bytes, location))
    }

    #[test]
    fn bodies_at_every_piece_size() {
        let cases: &[(&[u8], &[u8])] = &[(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", b"hello"), (b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;foo=x\r\nabc\r\n2\r\nde\r\n0\r\nX-T: yes\r\n\r\n", b"abcde"), (b"HTTP/1.1 200 OK\r\n\r\nuntil end", b"until end"), (b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", b"ok")];
        for &(input, expected) in cases {
            for piece in 1..=input.len() {
                let (_, body, _) = parse(input, piece).unwrap();
                assert_eq!(body, expected);
            }
        }
    }

    #[test]
    fn redirect_and_bad_input() {
        let input = b"HTTP/1.1 302 Found\r\nLocation: /next?q=1\r\nContent-Length: 0\r\n\r\n";
        for piece in 1..=input.len() {
            let (_, _, location) = parse(input, piece).unwrap();
            assert_eq!(location.as_deref(), Some("/next?q=1"));
        }
        for input in [
            &b"HTTP/1.1 999 OK\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\n\r\nmore than nine bytes"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551616\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nabc"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
                [..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\na"[..],
        ] {
            assert!(parse(input, 3).is_err());
        }
    }

    #[test]
    fn ipv6_host_and_redirects() {
        let url = Url::parse("http://[fe80::2]:8000/path").unwrap();
        assert_eq!(url.host, "[fe80::2]");
        assert!(request(&url).starts_with("GET /path HTTP/1.1\r\nHost: [fe80::2]:8000\r\n"));
        let next = url.follow("other").unwrap();
        assert_eq!(next.host, url.host);
        assert_eq!(next.port, 8000);
        let local = next.follow("//[::1]/").unwrap();
        assert!(request(&local).contains("\r\nHost: [::1]\r\n"));
        let v4 = local.follow("http://192.0.2.1:8080/").unwrap();
        assert_eq!(v4.host, "192.0.2.1");
        assert!(request(&v4).contains("\r\nHost: 192.0.2.1:8080\r\n"));
    }

    #[test]
    fn invalid_ipv6_authorities() {
        for bad in [
            "fe80::2",
            "[::1",
            "[]",
            "[name]",
            "[127.0.0.1]",
            "[::1]x",
            "[::1]:",
            "[::1]:0",
            "[::1]:65536",
            "[::1]:+80",
            "[::1]:80:90",
            "name]",
        ] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_hold_https_address() {
        let url = Url::parse("example.com:8080/a?b=c").unwrap();
        assert_eq!(url.host, "example.com");
        assert_eq!(url.port, 8080);
        assert_eq!(url.path, "/a?b=c");
        for (location, wanted) in [
            ("/next", "example.com:8080/next"),
            ("next?x=/", "example.com:8080/next?x=/"),
            ("//other/x", "other:80/x"),
            ("http://other", "other:80/"),
        ] {
            let next = url.follow(location).unwrap();
            assert_eq!(format!("{}:{}{}", next.host, next.port, next.path), wanted);
        }
        assert!(url.follow("/a b").is_err());
        let error = Url::parse("https://example.com/").err().unwrap();
        assert_eq!(error.message, "https is not supported");
        assert_eq!(error.address.as_deref(), Some("https://example.com/"));
        assert!(Url::parse("http://example.com:99999/").is_err());
    }
}
