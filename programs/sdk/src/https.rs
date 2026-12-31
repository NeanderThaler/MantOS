use std::format;
use std::io;
use std::net::{Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::string::{String, ToString};
use std::time::Duration;
use std::vec::Vec;

#[doc(hidden)]
pub use getrandom as __getrandom;

/// Fills random bytes from MantOS's hardware-only SDK source.
#[cfg(target_os = "mantos")]
pub fn fill_random(output: &mut [u8]) -> core::result::Result<(), getrandom::Error> {
    for part in output.chunks_mut(256) {
        if !crate::secure_random(part) {
            return Err(getrandom::Error::UNSUPPORTED);
        }
    }
    Ok(())
}

/// Defines getrandom's custom backend in the final MantOS binary.
///
/// Invoke this macro once in a binary that enables `std-https` and uses HTTPS.
#[macro_export]
macro_rules! mantos_https_random_backend {
    () => {
        #[cfg(target_os = "mantos")]
        #[no_mangle]
        unsafe extern "Rust" fn __getrandom_v03_custom(
            dest: *mut u8,
            len: usize,
        ) -> core::result::Result<(), $crate::https::__getrandom::Error> {
            let output = unsafe {
                core::ptr::write_bytes(dest, 0, len);
                core::slice::from_raw_parts_mut(dest, len)
            };
            $crate::https::fill_random(output)
        }
    };
}

const HEADER_LIMIT: usize = 8192;
const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error {
    pub message: &'static str,
    pub detail: Option<String>,
}

impl Error {
    pub(crate) const fn new(message: &'static str) -> Self {
        Self {
            message,
            detail: None,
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

    pub fn context(message: &'static str, detail: impl Into<String>) -> Self {
        Self {
            message,
            detail: Some(detail.into()),
        }
    }

    fn io(error: io::Error) -> Self {
        let message = match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::TIMEOUT.message,
            _ => Self::IO.message,
        };
        Self::context(message, error.to_string())
    }

    fn connect(error: io::Error) -> Self {
        let message = match error.kind() {
            io::ErrorKind::ConnectionRefused => "connection refused",
            io::ErrorKind::TimedOut => "connection timed out",
            _ => "could not connect",
        };
        Self::context(message, error.to_string())
    }

    fn resolve(error: impl std::fmt::Display) -> Self {
        Self::context("could not resolve host", error.to_string())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub secure: bool,
}

impl Url {
    pub fn parse(text: &str) -> Result<Self> {
        if text
            .bytes()
            .any(|byte| !byte.is_ascii() || byte <= 0x20 || byte == 0x7f)
        {
            return Err(Error::INVALID);
        }
        let (secure, rest) = if let Some(rest) = text.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = text.strip_prefix("http://") {
            (false, rest)
        } else if text.contains("://") {
            return Err(Error::INVALID);
        } else {
            (false, text)
        };
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => match rest.split_once('?') {
                Some((authority, query)) => (authority, format!("/?{query}")),
                None => (rest, String::from("/")),
            },
        };
        if authority.is_empty()
            || authority.contains(['@', '#', '[', ']']) && !authority.starts_with('[')
        {
            return Err(Error::INVALID);
        }
        let (host, suffix) = if authority.starts_with('[') {
            let end = authority.find(']').ok_or(Error::INVALID)?;
            authority[1..end]
                .parse::<Ipv6Addr>()
                .map_err(|_| Error::INVALID)?;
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
            if secure {
                443
            } else {
                80
            }
        } else {
            let digits = suffix.strip_prefix(':').ok_or(Error::INVALID)?;
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(Error::INVALID);
            }
            let port = digits.parse::<u16>().map_err(|_| Error::INVALID)?;
            if port == 0 {
                return Err(Error::INVALID);
            }
            port
        };
        if path.contains(['\r', '\n', '#']) {
            return Err(Error::INVALID);
        }
        Ok(Self {
            host: String::from(host),
            port,
            path,
            secure,
        })
    }

    pub fn connect_host(&self) -> &str {
        self.host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(&self.host)
    }

    fn scheme(&self) -> &'static str {
        if self.secure {
            "https"
        } else {
            "http"
        }
    }

    fn follow(&self, location: &str) -> Result<Self> {
        let next = if location.contains("://") {
            Self::parse(location)?
        } else if location.starts_with("//") {
            Self::parse(&format!("{}:{location}", self.scheme()))?
        } else {
            let page = self.path.split('?').next().unwrap_or("");
            let folder = if location.starts_with('/') {
                ""
            } else {
                &page[..=page.rfind('/').unwrap_or(0)]
            };
            Self::parse(&format!(
                "{}://{}:{}{folder}{location}",
                self.scheme(),
                self.host,
                self.port
            ))?
        };
        if self.secure && !next.secure {
            return Err(Error::new("refusing HTTPS to HTTP redirect"));
        }
        Ok(next)
    }
}

pub struct Response {
    pub status: u16,
    pub reason: String,
    pub length: Option<u64>,
    chunked: bool,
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
            if raw
                .iter()
                .any(|byte| byte.is_ascii_control() && *byte != b'\t')
            {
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

struct Body<'a> {
    bytes: Vec<u8>,
    limit: usize,
    progress: &'a mut dyn FnMut(usize),
}

impl Body<'_> {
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

pub trait Connection {
    fn read(&mut self, output: &mut [u8]) -> Result<usize>;
    fn write_all(&mut self, input: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}

impl Connection for TcpStream {
    fn read(&mut self, output: &mut [u8]) -> Result<usize> {
        std::io::Read::read(self, output).map_err(Error::io)
    }

    fn write_all(&mut self, input: &[u8]) -> Result<()> {
        std::io::Write::write_all(self, input).map_err(Error::io)
    }

    fn flush(&mut self) -> Result<()> {
        std::io::Write::flush(self).map_err(Error::io)
    }
}

fn request(url: &Url) -> String {
    let default_port = if url.secure { 443 } else { 80 };
    let port = if url.port == default_port {
        String::new()
    } else {
        format!(":{}", url.port)
    };
    format!(
        "GET {} HTTP/1.1\r\nHost: {}{port}\r\nUser-Agent: MantOS\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        url.path, url.host,
    )
}

fn resolve(url: &Url, ipv6_only: bool) -> Result<Vec<SocketAddr>> {
    #[cfg(target_os = "mantos")]
    if ipv6_only && !url.host.starts_with('[') {
        let mut addresses = [Ipv6Addr::UNSPECIFIED; crate::dns::MAX_ADDRESSES];
        let count = crate::dns::resolve6(url.connect_host(), &mut addresses)
            .map_err(|error| Error::resolve(error.message()))?;
        return Ok(addresses[..count]
            .iter()
            .map(|address| SocketAddr::from((*address, url.port)))
            .collect());
    }

    let addresses = (url.connect_host(), url.port)
        .to_socket_addrs()
        .map_err(Error::resolve)?
        .filter(|address| !ipv6_only || address.is_ipv6())
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(Error::new("no route or network address"));
    }
    Ok(addresses)
}

fn connect(url: &Url, ipv6_only: bool) -> Result<TcpStream> {
    let addresses = resolve(url, ipv6_only)?;
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(IO_TIMEOUT))
                    .map_err(Error::io)?;
                stream
                    .set_write_timeout(Some(IO_TIMEOUT))
                    .map_err(Error::io)?;
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(Error::connect(last_error.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "no addresses")
    })))
}

fn exchange<C: Connection>(
    connection: &mut C,
    url: &Url,
    limit: usize,
    progress: &mut dyn FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    connection.write_all(request(url).as_bytes())?;
    connection.flush()?;
    let mut source = |output: &mut [u8]| connection.read(output);
    let mut reader = Reader::new(&mut source);
    let response = response(&mut reader)?;
    if response.length.is_some_and(|length| length > limit as u64) {
        return Err(Error::TOO_LARGE);
    }
    let expected = response.length;
    let mut body = Body {
        bytes: Vec::new(),
        limit,
        progress: &mut |bytes| progress(bytes, expected),
    };
    if response.location.is_none() {
        body.read(&mut reader, &response)?;
    }
    Ok((response, body.bytes))
}

fn run(
    url: &Url,
    ipv6_only: bool,
    limit: usize,
    progress: &mut dyn FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    if url.secure {
        let config = crate::https_tls::config()?;
        let tcp = connect(url, ipv6_only)?;
        let mut connection = crate::https_tls::wrap(tcp, url, config)?;
        exchange(&mut connection, url, limit, progress)
    } else {
        let mut connection = connect(url, ipv6_only)?;
        exchange(&mut connection, url, limit, progress)
    }
}

/// Loads an HTTP or HTTPS resource and follows up to five redirects.
///
/// The response body is decoded and limited to `limit` bytes. `progress` receives
/// the number of bytes read and, when known, the expected final length.
pub fn get(
    text: &str,
    limit: usize,
    progress: impl FnMut(usize, Option<u64>),
) -> Result<(Response, Vec<u8>)> {
    get_with_family(text, limit, false, progress)
}

/// Like [`get`], but with `ipv6_only` requesting AAAA-only resolution on MantOS.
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
        let cases: &[(&[u8], &[u8])] = &[
            (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", b"hello"),
            (b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;foo=x\r\nabc\r\n2\r\nde\r\n0\r\nX-T: yes\r\n\r\n", b"abcde"),
            (b"HTTP/1.1 200 OK\r\n\r\nuntil end", b"until end"),
            (b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", b"ok"),
        ];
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
    fn urls_and_scheme_aware_redirects() {
        let url = Url::parse("https://[fe80::2]:8443/path").unwrap();
        assert!(url.secure);
        assert_eq!(url.connect_host(), "fe80::2");
        assert!(request(&url).starts_with("GET /path HTTP/1.1\r\nHost: [fe80::2]:8443\r\n"));
        let next = url.follow("other").unwrap();
        assert!(next.secure);
        assert_eq!(next.port, 8443);
        let local = next.follow("//other/x").unwrap();
        assert!(local.secure);
        assert_eq!(local.port, 443);
        assert!(local.follow("http://192.0.2.1/").is_err());
        let plain = Url::parse("example.com:8080/a?b=c").unwrap();
        assert!(!plain.secure);
        assert_eq!(plain.host, "example.com");
        assert_eq!(plain.port, 8080);
        assert!(plain.follow("https://other/").unwrap().secure);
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
}
