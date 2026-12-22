//! Small allocation-free HTTP/1.0 and HTTP/1.1 client.

use crate::tcp;

const HEADER_LIMIT: usize = 8192;
const HOST_LIMIT: usize = 255;
const PATH_LIMIT: usize = 2048;
const REASON_LIMIT: usize = 128;
const IDLE_TICKS: u64 = 3000;
const WOULD_BLOCK: i64 = -2;

#[derive(Clone, Copy, Debug)]
pub struct Url {
    host: [u8; HOST_LIMIT],
    host_len: usize,
    path: [u8; PATH_LIMIT],
    path_len: usize,
    port: u16,
    https: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UrlError {
    Invalid,
    TooLong,
}

impl UrlError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Invalid => "invalid URL",
            Self::TooLong => "URL is too long",
        }
    }
}

impl Url {
    pub fn parse(text: &str) -> Result<Self, UrlError> {
        Self::parse_bytes(text.as_bytes())
    }

    fn parse_bytes(text: &[u8]) -> Result<Self, UrlError> {
        if text.iter().any(|b| *b <= 0x20 || *b == 0x7f || *b >= 0x80) {
            return Err(UrlError::Invalid);
        }
        let (https, rest) = if starts_ignore_case(text, b"http://") {
            (false, &text[7..])
        } else if starts_ignore_case(text, b"https://") {
            (true, &text[8..])
        } else if text.windows(3).any(|w| w == b"://") {
            return Err(UrlError::Invalid);
        } else {
            (false, text)
        };
        let authority_end = rest
            .iter()
            .position(|b| *b == b'/' || *b == b'?')
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if authority.is_empty() {
            return Err(UrlError::Invalid);
        }
        let colon = authority.iter().rposition(|b| *b == b':');
        let (host, port) = if let Some(at) = colon {
            if authority[..at].contains(&b':') {
                return Err(UrlError::Invalid);
            }
            let port = parse_decimal(&authority[at + 1..], 10)?;
            if port == 0 || port > u16::MAX as u64 {
                return Err(UrlError::Invalid);
            }
            (&authority[..at], port as u16)
        } else {
            (authority, 80)
        };
        if host.is_empty()
            || !host
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'-' | b'_'))
        {
            return Err(UrlError::Invalid);
        }
        if host.len() > HOST_LIMIT {
            return Err(UrlError::TooLong);
        }
        let path = if authority_end == rest.len() {
            b"/".as_slice()
        } else if rest[authority_end] == b'?' {
            // Keep the query while giving the request a valid origin-form target.
            return Self::make(host, port, https, b"/", Some(&rest[authority_end..]));
        } else {
            &rest[authority_end..]
        };
        Self::make(host, port, https, path, None)
    }

    fn make(
        host: &[u8],
        port: u16,
        https: bool,
        path: &[u8],
        query: Option<&[u8]>,
    ) -> Result<Self, UrlError> {
        let path_len = path.len().checked_add(query.map_or(0, |q| q.len()));
        let Some(path_len) = path_len else {
            return Err(UrlError::TooLong);
        };
        if path_len > PATH_LIMIT || path.first() != Some(&b'/') {
            return Err(if path_len > PATH_LIMIT {
                UrlError::TooLong
            } else {
                UrlError::Invalid
            });
        }
        let mut result = Self {
            host: [0; HOST_LIMIT],
            host_len: host.len(),
            path: [0; PATH_LIMIT],
            path_len,
            port,
            https,
        };
        result.host[..host.len()].copy_from_slice(host);
        result.path[..path.len()].copy_from_slice(path);
        if let Some(query) = query {
            result.path[path.len()..].copy_from_slice(query);
        }
        Ok(result)
    }

    pub fn resolve(location: &[u8], base: &Self) -> Result<Self, UrlError> {
        if location.starts_with(b"/") {
            return Self::make(
                &base.host[..base.host_len],
                base.port,
                base.https,
                location,
                None,
            );
        }
        Self::parse_bytes(location)
    }

    pub fn host(&self) -> &str {
        core::str::from_utf8(&self.host[..self.host_len]).unwrap_or("")
    }

    pub fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("")
    }

    pub const fn port(&self) -> u16 {
        self.port
    }

    pub const fn is_https(&self) -> bool {
        self.https
    }
}

fn starts_ignore_case(text: &[u8], prefix: &[u8]) -> bool {
    text.len() >= prefix.len()
        && text[..prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn parse_decimal(text: &[u8], radix: u64) -> Result<u64, UrlError> {
    if text.is_empty() {
        return Err(UrlError::Invalid);
    }
    let mut value = 0u64;
    for &byte in text {
        let digit = match byte {
            b'0'..=b'9' => u64::from(byte - b'0'),
            b'a'..=b'f' if radix == 16 => u64::from(byte - b'a') + 10,
            b'A'..=b'F' if radix == 16 => u64::from(byte - b'A') + 10,
            _ => return Err(UrlError::Invalid),
        };
        value = value
            .checked_mul(radix)
            .and_then(|v| v.checked_add(digit))
            .ok_or(UrlError::Invalid)?;
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug)]
pub struct Response {
    status: u16,
    reason: [u8; REASON_LIMIT],
    reason_len: usize,
    content_length: Option<u64>,
}

impl Response {
    pub const fn status(&self) -> u16 {
        self.status
    }

    pub fn reason(&self) -> &[u8] {
        &self.reason[..self.reason_len]
    }

    pub const fn content_length(&self) -> Option<u64> {
        self.content_length
    }
}

#[derive(Debug)]
pub enum Error {
    Url(UrlError),
    Connect(tcp::ConnectError),
    Https(Url),
    Timeout,
    NoAnswer,
    Io,
    Protocol,
    EarlyEnd,
    RedirectLimit,
    Body,
}

impl Error {
    pub const fn message(&self) -> &'static str {
        match self {
            Self::Url(error) => error.message(),
            Self::Connect(error) => error.message(),
            Self::Https(_) => "https is not supported",
            Self::Timeout => "no answer for 30 seconds",
            Self::NoAnswer => "no answer from server",
            Self::Io => "could not read or write connection",
            Self::Protocol => "invalid HTTP response",
            Self::EarlyEnd => "connection ended too early",
            Self::RedirectLimit => "too many redirects",
            Self::Body => "could not save the response body",
        }
    }

    pub const fn url(&self) -> Option<&Url> {
        match self {
            Self::Https(url) => Some(url),
            _ => None,
        }
    }
}

impl From<UrlError> for Error {
    fn from(error: UrlError) -> Self {
        Self::Url(error)
    }
}

impl From<tcp::ConnectError> for Error {
    fn from(error: tcp::ConnectError) -> Self {
        Self::Connect(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Status,
    Headers,
    Length,
    UntilEnd,
    ChunkSize,
    ChunkData,
    ChunkEnd,
    Trailers,
    Done,
}

pub struct Decoder {
    state: State,
    line: [u8; HEADER_LIMIT],
    line_len: usize,
    header_bytes: usize,
    response: Response,
    length: Option<u64>,
    seen_length: bool,
    chunked: bool,
    remaining: u64,
    deliver: bool,
    status_pending: bool,
    location: [u8; PATH_LIMIT],
    location_len: usize,
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            state: State::Status,
            line: [0; HEADER_LIMIT],
            line_len: 0,
            header_bytes: 0,
            response: Response {
                status: 0,
                reason: [0; REASON_LIMIT],
                reason_len: 0,
                content_length: None,
            },
            length: None,
            seen_length: false,
            chunked: false,
            remaining: 0,
            deliver: true,
            status_pending: false,
            location: [0; PATH_LIMIT],
            location_len: 0,
        }
    }

    fn reset(&mut self) {
        self.state = State::Status;
        self.line_len = 0;
        self.header_bytes = 0;
        self.response.status = 0;
        self.response.reason_len = 0;
        self.response.content_length = None;
        self.length = None;
        self.seen_length = false;
        self.chunked = false;
        self.remaining = 0;
        self.deliver = true;
        self.status_pending = false;
        self.location_len = 0;
    }

    pub const fn response(&self) -> Response {
        self.response
    }

    pub fn push<H, F>(&mut self, input: &[u8], mut header: H, mut body: F) -> Result<usize, Error>
    where
        H: FnMut(Response) -> Result<(), ()>,
        F: FnMut(&[u8]) -> Result<(), ()>,
    {
        let mut at = 0;
        while at < input.len() && self.state != State::Done {
            match self.state {
                State::Status
                | State::Headers
                | State::ChunkSize
                | State::ChunkEnd
                | State::Trailers => {
                    let byte = input[at];
                    at += 1;
                    self.read_line(
                        byte,
                        matches!(self.state, State::Status | State::Headers | State::Trailers),
                    )?;
                    if self.line_len >= 2 && self.line[self.line_len - 2..self.line_len] == *b"\r\n"
                    {
                        let line_len = self.line_len - 2;
                        // The line methods do not modify the line buffer.
                        let line = unsafe {
                            core::slice::from_raw_parts(
                                core::ptr::addr_of!(self.line).cast::<u8>(),
                                line_len,
                            )
                        };
                        match self.state {
                            State::Status => self.status_line(&line[..line_len])?,
                            State::Headers => self.header_line(&line[..line_len])?,
                            State::ChunkSize => self.chunk_size(&line[..line_len])?,
                            State::ChunkEnd => {
                                if line_len != 0 {
                                    return Err(Error::Protocol);
                                }
                                self.state = State::ChunkSize;
                            }
                            State::Trailers => {
                                if line_len == 0 {
                                    self.state = State::Done;
                                } else {
                                    validate_header(&line[..line_len])?;
                                }
                            }
                            _ => unreachable!(),
                        }
                        self.line_len = 0;
                        if self.status_pending {
                            header(self.response).map_err(|_| Error::Body)?;
                            self.status_pending = false;
                        }
                    }
                }
                State::Length => {
                    let amount = self.remaining.min((input.len() - at) as u64) as usize;
                    if amount == 0 {
                        self.state = State::Done;
                        continue;
                    }
                    if self.deliver {
                        body(&input[at..at + amount]).map_err(|_| Error::Body)?;
                    }
                    self.remaining -= amount as u64;
                    at += amount;
                    if self.remaining == 0 {
                        self.state = State::Done;
                    }
                }
                State::UntilEnd => {
                    if self.deliver {
                        body(&input[at..]).map_err(|_| Error::Body)?;
                    }
                    at = input.len();
                }
                State::ChunkData => {
                    let amount = self.remaining.min((input.len() - at) as u64) as usize;
                    if amount == 0 {
                        self.state = State::ChunkEnd;
                        continue;
                    }
                    if self.deliver {
                        body(&input[at..at + amount]).map_err(|_| Error::Body)?;
                    }
                    self.remaining -= amount as u64;
                    at += amount;
                    if self.remaining == 0 {
                        self.state = State::ChunkEnd;
                    }
                }
                State::Done => {}
            }
        }
        Ok(at)
    }

    pub fn finish(&mut self) -> Result<Response, Error> {
        if self.state == State::Status && self.response.status == 0 {
            return Err(Error::NoAnswer);
        }
        if self.state == State::UntilEnd {
            self.state = State::Done;
        }
        if self.state != State::Done {
            return Err(Error::EarlyEnd);
        }
        Ok(self.response)
    }

    fn read_line(&mut self, byte: u8, counted: bool) -> Result<(), Error> {
        if self.line_len == HEADER_LIMIT
            || counted && self.header_bytes == HEADER_LIMIT
            || byte < 0x20 && !matches!(byte, b'\r' | b'\n' | b'\t')
            || byte == 0x7f
        {
            return Err(Error::Protocol);
        }
        self.line[self.line_len] = byte;
        self.line_len += 1;
        if counted {
            self.header_bytes += 1;
        }
        if byte == b'\n' {
            if self.line_len < 2
                || self.line[self.line_len - 2] != b'\r'
                || self.line[..self.line_len - 2]
                    .iter()
                    .any(|b| *b < 0x20 && *b != b'\t')
            {
                return Err(Error::Protocol);
            }
        } else if byte == b'\r' && self.line_len < HEADER_LIMIT {
            // A following line feed completes the line.
        }
        Ok(())
    }

    fn status_line(&mut self, line: &[u8]) -> Result<(), Error> {
        let version = if line.starts_with(b"HTTP/1.1 ") {
            9
        } else if line.starts_with(b"HTTP/1.0 ") {
            9
        } else {
            return Err(Error::Protocol);
        };
        if line.len() < version + 3 || !line[version..version + 3].iter().all(u8::is_ascii_digit) {
            return Err(Error::Protocol);
        }
        let status = (u16::from(line[version]) - u16::from(b'0')) * 100
            + (u16::from(line[version + 1]) - u16::from(b'0')) * 10
            + u16::from(line[version + 2])
            - u16::from(b'0');
        if !(100..600).contains(&status) {
            return Err(Error::Protocol);
        }
        self.response.status = status;
        self.response.reason_len = 0;
        if line[version..]
            .iter()
            .any(|b| *b < 0x20 && *b != b'\t' || *b == 0x7f)
        {
            return Err(Error::Protocol);
        }
        let reason = if line.len() > version + 3 {
            if line[version + 3] != b' ' {
                return Err(Error::Protocol);
            }
            &line[version + 4..]
        } else {
            &[]
        };
        if reason.len() > REASON_LIMIT {
            return Err(Error::Protocol);
        }
        self.response.reason[..reason.len()].copy_from_slice(reason);
        self.response.reason_len = reason.len();
        self.state = State::Headers;
        Ok(())
    }

    fn header_line(&mut self, line: &[u8]) -> Result<(), Error> {
        if line.is_empty() {
            if (100..200).contains(&self.response.status) {
                self.state = State::Status;
                self.response.status = 0;
                self.response.reason_len = 0;
                self.length = None;
                self.seen_length = false;
                self.chunked = false;
                self.location_len = 0;
                return Ok(());
            }
            self.finish_headers()
        } else {
            self.parse_header(line)
        }
    }

    fn parse_header(&mut self, line: &[u8]) -> Result<(), Error> {
        validate_header(line)?;
        let at = line
            .iter()
            .position(|b| *b == b':')
            .ok_or(Error::Protocol)?;
        let name = &line[..at];
        let value = trim(&line[at + 1..]);
        if name.eq_ignore_ascii_case(b"content-length") {
            let length = parse_number(value, 10).ok_or(Error::Protocol)?;
            if self.seen_length && self.length != Some(length) {
                return Err(Error::Protocol);
            }
            self.seen_length = true;
            self.length = Some(length);
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            let parts = value.split(|b| *b == b',');
            let mut last = false;
            for part in parts {
                let part = trim(part);
                if part.is_empty() {
                    return Err(Error::Protocol);
                }
                last = part.eq_ignore_ascii_case(b"chunked");
                if !last && part != b"chunked" {
                    return Err(Error::Protocol);
                }
            }
            if !last {
                return Err(Error::Protocol);
            }
            self.chunked = true;
        } else if name.eq_ignore_ascii_case(b"location") {
            if value.len() > PATH_LIMIT {
                return Err(Error::Protocol);
            }
            self.location[..value.len()].copy_from_slice(value);
            self.location_len = value.len();
        }
        Ok(())
    }

    fn finish_headers(&mut self) -> Result<(), Error> {
        if self.chunked && self.seen_length {
            return Err(Error::Protocol);
        }
        self.response.content_length = if self.chunked { None } else { self.length };
        self.deliver = !matches!(self.response.status, 301 | 302 | 303 | 307 | 308);
        self.status_pending = true;
        self.state = if matches!(self.response.status, 204 | 304) {
            State::Done
        } else if self.chunked {
            State::ChunkSize
        } else if self.seen_length {
            self.remaining = self.length.unwrap_or(0);
            if self.remaining == 0 {
                State::Done
            } else {
                State::Length
            }
        } else {
            State::UntilEnd
        };
        Ok(())
    }

    fn chunk_size(&mut self, line: &[u8]) -> Result<(), Error> {
        if line.iter().any(|b| *b < 0x20 && *b != b'\t' || *b == 0x7f) {
            return Err(Error::Protocol);
        }
        let end = line.iter().position(|b| *b == b';').unwrap_or(line.len());
        let size = parse_number(trim(&line[..end]), 16).ok_or(Error::Protocol)?;
        self.remaining = size;
        self.state = if size == 0 {
            State::Trailers
        } else {
            State::ChunkData
        };
        Ok(())
    }
}

fn trim(mut value: &[u8]) -> &[u8] {
    while value.first().is_some_and(|b| matches!(*b, b' ' | b'\t')) {
        value = &value[1..];
    }
    while value.last().is_some_and(|b| matches!(*b, b' ' | b'\t')) {
        value = &value[..value.len() - 1];
    }
    value
}

fn validate_header(line: &[u8]) -> Result<(), Error> {
    let at = line
        .iter()
        .position(|b| *b == b':')
        .ok_or(Error::Protocol)?;
    if at == 0
        || line.first().is_some_and(|b| matches!(*b, b' ' | b'\t'))
        || line.iter().any(|b| *b < 0x20 && *b != b'\t' || *b == 0x7f)
        || !line[..at].iter().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    *b,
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
        })
    {
        return Err(Error::Protocol);
    }
    Ok(())
}

fn parse_number(text: &[u8], radix: u64) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &byte in text {
        let digit = match byte {
            b'0'..=b'9' => u64::from(byte - b'0'),
            b'a'..=b'f' if radix == 16 => u64::from(byte - b'a') + 10,
            b'A'..=b'F' if radix == 16 => u64::from(byte - b'A') + 10,
            _ => return None,
        };
        value = value.checked_mul(radix)?.checked_add(digit)?;
    }
    Some(value)
}

fn send_all(fd: u64, mut bytes: &[u8], last: &mut u64) -> Result<(), Error> {
    while !bytes.is_empty() {
        let amount = bytes.len().min(2048);
        match crate::send(fd, &bytes[..amount]) {
            n if n > 0 => {
                let n = n as usize;
                if n > amount {
                    return Err(Error::Io);
                }
                bytes = &bytes[n..];
                *last = crate::ticks();
            }
            WOULD_BLOCK => {
                if crate::ticks().wrapping_sub(*last) >= IDLE_TICKS {
                    return Err(Error::Timeout);
                }
                crate::wait_event(10);
            }
            _ => return Err(Error::Io),
        }
    }
    Ok(())
}

fn request(url: &Url, output: &mut [u8]) -> Result<usize, Error> {
    let mut length = 0usize;
    let mut append = |bytes: &[u8]| -> Result<(), Error> {
        let end = length
            .checked_add(bytes.len())
            .ok_or(Error::Url(UrlError::TooLong))?;
        if end > output.len() {
            return Err(Error::Url(UrlError::TooLong));
        }
        output[length..end].copy_from_slice(bytes);
        length = end;
        Ok(())
    };
    append(b"GET ")?;
    append(&url.path[..url.path_len])?;
    append(b" HTTP/1.1\r\nHost: ")?;
    append(&url.host[..url.host_len])?;
    if url.port != 80 {
        append(b":")?;
        let mut digits = [0u8; 5];
        let mut at = digits.len();
        let mut port = url.port;
        loop {
            at -= 1;
            digits[at] = b'0' + (port % 10) as u8;
            port /= 10;
            if port == 0 {
                break;
            }
        }
        append(&digits[at..])?;
    }
    append(b"\r\nUser-Agent: MantOS\r\nAccept: */*\r\nConnection: close\r\n\r\n")?;
    Ok(length)
}

enum Outcome {
    Response(Response),
    Redirect(Url),
}

static mut DECODER: Decoder = Decoder::new();
static mut REQUEST: [u8; 4096] = [0; 4096];
static mut INPUT: [u8; 2048] = [0; 2048];

fn run<H, F>(url: &Url, mut header: H, mut body: F) -> Result<Outcome, Error>
where
    H: FnMut(Response) -> Result<(), ()>,
    F: FnMut(&[u8]) -> Result<(), ()>,
{
    let fd = tcp::open(url.host(), url.port())?;
    let result = (|| {
        let request_bytes = unsafe { &mut *core::ptr::addr_of_mut!(REQUEST) };
        let request_len = request(url, request_bytes)?;
        let mut last = crate::ticks();
        send_all(fd, &request_bytes[..request_len], &mut last)?;
        let decoder = unsafe { &mut *core::ptr::addr_of_mut!(DECODER) };
        decoder.reset();
        let input = unsafe { &mut *core::ptr::addr_of_mut!(INPUT) };
        loop {
            match crate::recv(fd, input) {
                n if n > 0 => {
                    let n = n as usize;
                    if n > input.len() {
                        return Err(Error::Io);
                    }
                    last = crate::ticks();
                    let used = decoder.push(&input[..n], &mut header, &mut body)?;
                    if used != n && decoder.state != State::Done {
                        return Err(Error::Io);
                    }
                    if decoder.state == State::Done {
                        let response = decoder.finish()?;
                        if matches!(response.status, 301 | 302 | 303 | 307 | 308)
                            && decoder.location_len != 0
                        {
                            let next =
                                Url::resolve(&decoder.location[..decoder.location_len], url)?;
                            if next.https {
                                return Err(Error::Https(next));
                            }
                            return Ok(Outcome::Redirect(next));
                        }
                        return Ok(Outcome::Response(response));
                    }
                }
                0 => {
                    let response = decoder.finish()?;
                    if matches!(response.status, 301 | 302 | 303 | 307 | 308)
                        && decoder.location_len != 0
                    {
                        let next = Url::resolve(&decoder.location[..decoder.location_len], url)?;
                        if next.https {
                            return Err(Error::Https(next));
                        }
                        return Ok(Outcome::Redirect(next));
                    }
                    return Ok(Outcome::Response(response));
                }
                WOULD_BLOCK => {
                    if crate::ticks().wrapping_sub(last) >= IDLE_TICKS {
                        return Err(Error::Timeout);
                    }
                    crate::wait_event(10);
                }
                _ => return Err(Error::Io),
            }
        }
    })();
    let _ = crate::close(fd);
    result
}

/// Fetches a URL, following at most five redirects. The callback receives only
/// decoded body bytes; redirect bodies are discarded.
pub fn get<H, F>(text: &str, mut header: H, mut body: F) -> Result<Response, Error>
where
    H: FnMut(Response) -> Result<(), ()>,
    F: FnMut(&[u8]) -> Result<(), ()>,
{
    let mut current = Url::parse(text)?;
    if current.https {
        return Err(Error::Https(current));
    }
    for redirects in 0..=5 {
        match run(&current, &mut header, &mut body)? {
            Outcome::Response(response) => return Ok(response),
            Outcome::Redirect(next) => {
                if redirects == 5 {
                    return Err(Error::RedirectLimit);
                }
                current = next;
            }
        }
    }
    Err(Error::RedirectLimit)
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn decode(input: &[u8]) -> Result<(Response, Vec<u8>), Error> {
        let mut decoder = Decoder::new();
        let mut output = Vec::new();
        for &byte in input {
            let used = decoder.push(
                &[byte],
                |_| Ok(()),
                |part| {
                    output.extend_from_slice(part);
                    Ok(())
                },
            )?;
            assert_eq!(used, 1);
        }
        Ok((decoder.finish()?, output))
    }

    #[test]
    fn length_chunked_and_until_end_at_every_split() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", b"hello"),
            (b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;foo=x\r\nabc\r\n2\r\nde\r\n0\r\nX-T: yes\r\n\r\n", b"abcde"),
            (b"HTTP/1.1 200 OK\r\n\r\nuntil end", b"until end"),
            (b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", b"ok"),
        ];
        for &(input, expected) in cases {
            let (response, output) = decode(input).unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(output, expected);
        }
    }

    #[test]
    fn redirect_location_survives_every_split() {
        let input = b"HTTP/1.1 302 Found\r\nLocation: /next?q=1\r\nContent-Length: 0\r\n\r\n";
        let mut decoder = Decoder::new();
        for &byte in input {
            decoder.push(&[byte], |_| Ok(()), |_| Ok(())).unwrap();
        }
        assert_eq!(decoder.response().status(), 302);
        assert_eq!(&decoder.location[..decoder.location_len], b"/next?q=1");
        decoder.finish().unwrap();
    }

    #[test]
    fn bad_numbers_duplicates_and_early_end_are_errors() {
        for input in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 12x\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551616\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nabc"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
                [..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\na"[..],
        ] {
            assert!(decode(input).is_err());
        }
    }

    #[test]
    fn urls_and_redirects_are_bounded() {
        let url = Url::parse("example.com:8080/a?b=c").unwrap();
        assert_eq!(url.host(), "example.com");
        assert_eq!(url.port(), 8080);
        assert_eq!(url.path(), "/a?b=c");
        let next = Url::resolve(b"/next", &url).unwrap();
        assert_eq!(next.host(), "example.com");
        assert_eq!(next.path(), "/next");
        assert!(Url::parse("https://example.com/").unwrap().is_https());
        assert!(Url::parse("http://example.com:99999/").is_err());
    }
}
