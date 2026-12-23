use crate::auth::{self, AuthResult, Login};
use crate::path::{self, PATH_CAPACITY};
use crate::request::{self, Method};
use crate::state::UploadProgress;
use core::fmt::Write as _;
use mantos_sdk as sdk;
const MAX_CONNECTIONS: usize = 4;
const MAX_IO: usize = 2048;
const OUTPUT_CAPACITY: usize = 16 * 1024;
const MAX_UPLOAD: u64 = 16 * 1024 * 1024;
const PASSWORD_CAPACITY: usize = sdk::password::MAX_LENGTH;
const HEADER_TIMEOUT: u64 = 1000;
const IDLE_TIMEOUT: u64 = 3000;
const WOULD_BLOCK: i64 = -2;
static mut CONNECTIONS: [core::mem::MaybeUninit<Connection>; MAX_CONNECTIONS] =
    [const { core::mem::MaybeUninit::zeroed() }; MAX_CONNECTIONS];
struct Writer<'a> {
    output: &'a mut [u8],
    len: usize,
}
impl<'a> Writer<'a> {
    fn new(output: &'a mut [u8]) -> Self {
        Self { output, len: 0 }
    }
}
impl core::fmt::Write for Writer<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len.checked_add(text.len()).ok_or(core::fmt::Error)?;
        if end > self.output.len() {
            return Err(core::fmt::Error);
        }
        self.output[self.len..end].copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}
struct Mapping {
    base: usize,
    length: usize,
}
impl Mapping {
    fn map(length: usize) -> Option<Self> {
        let base = sdk::memory_map(length);
        (base > 0).then_some(Self {
            base: base as usize,
            length,
        })
    }
    fn data_mut(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.base as *mut u8, self.length) }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sdk::memory_unmap(self.base, self.length);
    }
}
struct Upload {
    mapping: Mapping,
    progress: UploadProgress,
    since: u64,
    expect: bool,
}
struct Send {
    len: usize,
    sent: usize,
    header_len: usize,
    offset: u64,
    remaining: u64,
    file: bool,
    since: u64,
    resume: Option<Upload>,
}
enum State {
    Closed,
    Header { received: usize, since: u64 },
    Upload(Upload),
    Send(Send),
}
struct Connection {
    fd: u64,
    state: State,
    header: [u8; request::HEADER_CAPACITY],
    header_len: usize,
    path: [u8; PATH_CAPACITY],
    path_len: usize,
    head: bool,
    existed: bool,
    bytes: u64,
    result: u16,
    logged: bool,
    reply: Option<(u64, bool)>,
    output: [u8; OUTPUT_CAPACITY],
}
impl Connection {
    fn open(&mut self, fd: u64, now: u64) {
        self.fd = fd;
        self.state = State::Header {
            received: 0,
            since: now,
        };
        self.header_len = 0;
        self.path_len = 0;
        self.head = false;
        self.existed = false;
        self.bytes = 0;
        self.result = 0;
        self.logged = false;
        self.reply = None;
    }
    fn path(&self) -> &str {
        unsafe { core::str::from_utf8_unchecked(&self.path[..self.path_len]) }
    }
    fn uploading(&self) -> bool {
        matches!(&self.state, State::Upload(_))
            || matches!(
                &self.state,
                State::Send(Send {
                    resume: Some(_),
                    ..
                })
            )
    }
    fn poll(&mut self, server: &mut Server, busy: bool, now: u64) -> bool {
        let (since, header) = match &self.state {
            State::Header { since, .. } => (*since, true),
            State::Upload(Upload { since, .. }) | State::Send(Send { since, .. }) => {
                (*since, false)
            }
            State::Closed => return false,
        };
        if now.wrapping_sub(since) >= if header { HEADER_TIMEOUT } else { IDLE_TIMEOUT } {
            self.result = 1;
            self.finish();
            return false;
        }
        match self.state {
            State::Header { .. } => self.poll_header(server, busy, now),
            State::Upload(_) => self.poll_upload(now),
            State::Send(_) => self.poll_send(now),
            State::Closed => false,
        }
    }
    fn poll_header(&mut self, server: &mut Server, busy: bool, now: u64) -> bool {
        loop {
            let received = match self.state {
                State::Header { received, .. } => received,
                _ => return false,
            };
            if received == request::HEADER_CAPACITY {
                self.respond(431, "", b"Request headers exceed 4096 bytes\n", now);
                return self.poll(server, busy, now);
            }
            let amount = (request::HEADER_CAPACITY - received).min(MAX_IO);
            match sdk::recv(self.fd, &mut self.header[received..received + amount]) {
                n if n > 0 => {
                    let n = n as usize;
                    if let State::Header { received, since } = &mut self.state {
                        *received += n;
                        *since = now;
                    }
                    if let Some(end) = request::find_header_end(&self.header[..received + n]) {
                        self.header_len = end;
                        self.parse_request(server, busy, now);
                        return self.poll(server, busy, now);
                    }
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.result = 0;
                    self.finish();
                    return false;
                }
            }
        }
    }
    fn parse_request(&mut self, server: &mut Server, busy: bool, now: u64) {
        let State::Header { received, .. } = core::mem::replace(&mut self.state, State::Closed)
        else {
            return;
        };
        let request = match request::parse(&self.header[..received]) {
            Ok(Some(request)) => request,
            Ok(None) => {
                self.respond(400, "", b"Incomplete HTTP header\n", now);
                return;
            }
            Err(status) => {
                self.respond(status, "", b"Bad request\n", now);
                return;
            }
        };
        self.head = request.method == Some(Method::Head);
        match server.check(request.authorization, now) {
            AuthResult::Ok => {}
            AuthResult::Unauthorized => {
                self.respond(
                    401,
                    "WWW-Authenticate: Basic realm=\"fileserver\"\r\n",
                    b"Authentication required\n",
                    now,
                );
                return;
            }
            AuthResult::Locked => {
                let mut extra = [0u8; 32];
                let extra_len = {
                    let mut w = Writer::new(&mut extra);
                    let _ = write!(w, "Retry-After: {}\r\n", server.login.retry_after(now));
                    w.len
                };
                self.respond(
                    429,
                    core::str::from_utf8(&extra[..extra_len]).unwrap_or(""),
                    b"Too many wrong passwords; try again later\n",
                    now,
                );
                return;
            }
        }
        let Some(method) = request.method else {
            self.respond(
                405,
                "Allow: GET, HEAD, PUT\r\n",
                b"Use GET, HEAD, or PUT\n",
                now,
            );
            return;
        };
        let target = request.target;
        let target = target
            .iter()
            .position(|b| *b == b'?')
            .map_or(target, |n| &target[..n]);
        self.path_len = match path::decode(target, &mut self.path) {
            Ok(length) => length,
            Err(status) => {
                self.respond(status, "", b"Invalid path\n", now);
                return;
            }
        };
        if request.transfer_encoding {
            self.respond(
                501,
                "",
                b"Transfer encoding is not supported; use Content-Length\n",
                now,
            );
            return;
        }
        if method != Method::Put {
            self.serve_get(now);
            return;
        }
        let length = match request.content_length {
            Some(length) => length,
            None => {
                self.respond(411, "", b"Content-Length is required for PUT\n", now);
                return;
            }
        };
        if length > MAX_UPLOAD {
            self.respond(413, "", b"Uploads are limited to 16 MiB\n", now);
            return;
        }
        let expected = length as usize;
        let extra = &self.header[request.header_len..received];
        if extra.len() > expected {
            self.respond(400, "", b"Body is longer than Content-Length\n", now);
            return;
        }
        if sdk::path_is_directory(self.path()) {
            self.respond(409, "", b"PUT cannot replace a folder\n", now);
            return;
        }
        self.existed = sdk::file_exists(self.path());
        if busy {
            self.respond(
                503,
                "Retry-After: 1\r\n",
                b"Another upload is in progress\n",
                now,
            );
            return;
        }
        let Some(mapping) = Mapping::map(expected.max(1)) else {
            self.respond(507, "", b"Could not allocate upload memory\n", now);
            return;
        };
        let mut upload = Upload {
            mapping,
            progress: UploadProgress::new(expected, extra.len()),
            since: now,
            expect: request.expect,
        };
        upload.mapping.data_mut()[..extra.len()].copy_from_slice(extra);
        self.bytes = extra.len() as u64;
        self.state = State::Upload(upload);
    }
    fn poll_upload(&mut self, now: u64) -> bool {
        let State::Upload(mut upload) = core::mem::replace(&mut self.state, State::Closed) else {
            return false;
        };
        if upload.expect {
            upload.expect = false;
            self.output[..25].copy_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
            self.state = State::Send(Send {
                len: 25,
                sent: 0,
                header_len: 25,
                offset: 0,
                remaining: 0,
                file: false,
                since: now,
                resume: Some(upload),
            });
            return self.poll_send(now);
        }
        loop {
            if upload.progress.complete() {
                self.bytes = upload.progress.received as u64;
                let written = sdk::write_file(
                    self.path(),
                    &upload.mapping.data_mut()[..upload.progress.expected],
                );
                drop(upload);
                self.respond(
                    if written {
                        if self.existed {
                            204
                        } else {
                            201
                        }
                    } else {
                        500
                    },
                    "",
                    if written {
                        b""
                    } else {
                        b"Write failed; check the name, folder, and disk space\n"
                    },
                    now,
                );
                return self.poll_send(now);
            }
            let remaining = upload.progress.expected - upload.progress.received;
            let amount = remaining.min(MAX_IO);
            match sdk::recv(
                self.fd,
                &mut upload.mapping.data_mut()
                    [upload.progress.received..upload.progress.received + amount],
            ) {
                n if n > 0 => {
                    let n = n as usize;
                    if n > amount || !upload.progress.push(n) {
                        drop(upload);
                        self.result = 0;
                        self.finish();
                        return false;
                    }
                    upload.since = now;
                    self.bytes = upload.progress.received as u64;
                }
                WOULD_BLOCK => {
                    self.state = State::Upload(upload);
                    return true;
                }
                _ => {
                    self.bytes = upload.progress.received as u64;
                    upload.progress.abort();
                    drop(upload);
                    self.result = 0;
                    self.finish();
                    return false;
                }
            }
        }
    }
    fn poll_send(&mut self, now: u64) -> bool {
        loop {
            let (len, sent, header_len, file, remaining) = match &self.state {
                State::Send(send) => (
                    send.len,
                    send.sent,
                    send.header_len,
                    send.file,
                    send.remaining,
                ),
                _ => return false,
            };
            if sent == len {
                let resume = match &mut self.state {
                    State::Send(send) => send.resume.take(),
                    _ => None,
                };
                if let Some(upload) = resume {
                    self.state = State::Upload(upload);
                    return self.poll_upload(now);
                }
                if self.head || !file || remaining == 0 {
                    self.finish();
                    return false;
                }
                let amount = remaining.min(OUTPUT_CAPACITY as u64) as usize;
                let offset = match &self.state {
                    State::Send(send) => send.offset,
                    _ => 0,
                };
                let path = self.path() as *const str;
                let read =
                    sdk::read_file_range(unsafe { &*path }, offset, &mut self.output[..amount]);
                let Some(read) = read else {
                    self.result = 2;
                    self.finish();
                    return false;
                };
                if read == 0 || read > amount {
                    self.result = 2;
                    self.finish();
                    return false;
                }
                if let State::Send(send) = &mut self.state {
                    send.len = read;
                    send.sent = 0;
                    send.header_len = 0;
                    send.offset += read as u64;
                    send.remaining -= read as u64;
                    send.since = now;
                }
                continue;
            }
            let amount = (len - sent).min(MAX_IO);
            match sdk::send(self.fd, &self.output[sent..sent + amount]) {
                n if n > 0 => {
                    let n = n as usize;
                    let end = sent + n;
                    if end > header_len {
                        self.bytes += (end - sent.max(header_len)) as u64;
                    }
                    if let State::Send(send) = &mut self.state {
                        send.sent = end;
                        send.since = now;
                    }
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.result = 0;
                    self.finish();
                    return false;
                }
            }
        }
    }
    fn respond(&mut self, status: u16, extra: &str, text: &[u8], now: u64) {
        let (length, file) = self.reply.take().unwrap_or((text.len() as u64, false));
        let content_type = if file {
            "application/octet-stream"
        } else {
            "text/plain; charset=utf-8"
        };
        let capacity = self.output.len();
        let mut writer = Writer::new(&mut self.output);
        let result = write!(writer, "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n", status, reason(status), content_type, length, extra);
        if result.is_err() || text.len() > capacity.saturating_sub(writer.len) {
            self.result = 500;
            self.finish();
            return;
        }
        let header_len = writer.len;
        self.output[header_len..header_len + text.len()].copy_from_slice(text);
        self.result = status;
        self.state = State::Send(Send {
            len: if self.head {
                header_len
            } else {
                header_len + text.len()
            },
            sent: 0,
            header_len,
            offset: 0,
            remaining: if file { length } else { 0 },
            file,
            since: now,
            resume: None,
        });
    }
    fn serve_get(&mut self, now: u64) {
        if sdk::path_is_directory(self.path()) {
            let start = OUTPUT_CAPACITY - 4096;
            let path = self.path() as *const str;
            let listed = match sdk::list_directory(unsafe { &*path }, &mut self.output[start..]) {
                Some(length) => length,
                None => {
                    self.respond(
                        500,
                        "",
                        b"Could not list this folder (4096-byte listing limit)\n",
                        now,
                    );
                    return;
                }
            };
            self.reply = Some((listed as u64, false));
            self.respond(200, "", b"", now);
            let header_len = match &self.state {
                State::Send(send) => send.len,
                _ => return,
            };
            if header_len + listed > OUTPUT_CAPACITY {
                self.result = 500;
                self.finish();
                return;
            }
            self.output.copy_within(start..start + listed, header_len);
            if let State::Send(send) = &mut self.state {
                send.len = if self.head {
                    header_len
                } else {
                    header_len + listed
                };
            }
            return;
        }
        if !sdk::file_exists(self.path()) {
            self.respond(404, "", b"File not found\n", now);
            return;
        }
        let path = self.path() as *const str;
        let Some(length) = discover_length(unsafe { &*path }, &mut self.output) else {
            self.respond(500, "", b"Could not read this file\n", now);
            return;
        };
        self.reply = Some((length, true));
        self.respond(200, "", b"", now);
    }
    fn finish(&mut self) {
        if self.logged {
            return;
        }
        self.logged = true;
        self.log();
        self.state = State::Closed;
    }
    fn log(&self) {
        let line_end = self.header[..self.header_len]
            .windows(2)
            .position(|w| w == b"\r\n")
            .unwrap_or(0);
        let line = &self.header[..line_end];
        let first = line.iter().position(|b| *b == b' ');
        let second = first.and_then(|p| {
            line[p + 1..]
                .iter()
                .position(|b| *b == b' ')
                .map(|n| p + 1 + n)
        });
        if let (Some(first), Some(second)) = (first, second) {
            sdk::write_bytes(&line[..first]);
            sdk::write_str(" ");
            sdk::write_bytes(&line[first + 1..second]);
        } else {
            sdk::write_str("- -");
        }
        sdk::write_str(" ");
        print_number(self.bytes);
        sdk::write_str(" ");
        if self.result >= 100 {
            print_number(u64::from(self.result));
        } else {
            sdk::write_str(match self.result {
                1 => "timeout",
                2 => "read failed",
                _ => "closed",
            });
        }
        sdk::write_str("\n");
    }
}
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        414 => "URI Too Long",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "Error",
    }
}
fn print_number(value: u64) {
    let mut buffer = [0u8; 32];
    let length = {
        let mut w = Writer::new(&mut buffer);
        let _ = write!(w, "{}", value);
        w.len
    };
    sdk::write_bytes(&buffer[..length]);
}
fn discover_length(path: &str, output: &mut [u8]) -> Option<u64> {
    let mut offset = 0u64;
    loop {
        let read = sdk::read_file_range(path, offset, output)?;
        if read < output.len() {
            return offset.checked_add(read as u64);
        }
        offset = offset.checked_add(read as u64)?;
    }
}
struct Server {
    password: [u8; PASSWORD_CAPACITY],
    password_len: usize,
    record: sdk::password::Record,
    login: Login,
    active: [bool; MAX_CONNECTIONS],
}
impl Server {
    fn new(record: sdk::password::Record) -> Self {
        Self {
            password: [0; PASSWORD_CAPACITY],
            password_len: 0,
            record,
            login: Login::new(),
            active: [false; MAX_CONNECTIONS],
        }
    }
    /// Checking a password takes long, but a client sends it with each request. So the
    /// last correct one is kept until the file changes.
    fn check(&mut self, header: Option<&[u8]>, now: u64) -> AuthResult {
        if self.login.locked(now) {
            return AuthResult::Locked;
        }
        let Some(header) = header else {
            return AuthResult::Unauthorized;
        };
        let Ok(record) = sdk::password::load() else {
            return AuthResult::Unauthorized;
        };
        if record != self.record {
            self.record = record;
            self.password_len = 0;
        }
        let mut decoded = [0; 512];
        let Some(password) = auth::password(header, &mut decoded) else {
            return self.login.wrong(now);
        };
        let known = self.password_len != 0
            && sdk::password::equal(password, &self.password[..self.password_len]);
        if !known {
            if !record.accepts(password) {
                return self.login.wrong(now);
            }
            self.password[..password.len()].copy_from_slice(password);
            self.password_len = password.len();
        }
        self.login.correct();
        AuthResult::Ok
    }
}

fn read_port() -> Option<u16> {
    if sdk::argument_count() < 1 {
        return Some(8080);
    }
    let mut argument = [0u8; 16];
    let length = sdk::argument(0, &mut argument)?;
    if length == 0 {
        return None;
    }
    let mut value = 0u32;
    for byte in &argument[..length] {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(*byte - b'0'))?;
        if value > u16::MAX as u32 {
            return None;
        }
    }
    (value != 0).then_some(value as u16)
}
fn open_listener(port: u16) -> Option<u64> {
    loop {
        let fd = sdk::socket();
        if fd >= 0 {
            if sdk::bind(fd as u64, port) == 0 && sdk::listen(fd as u64) == 0 {
                return Some(fd as u64);
            }
            let _ = sdk::close(fd as u64);
            return None;
        }
        if fd != WOULD_BLOCK {
            return None;
        }
        sdk::wait_event_kind(10, sdk::EVENT_NETWORK);
    }
}
pub fn main() -> u64 {
    let record = match sdk::password::load() {
        Ok(record) => record,
        Err(error) => {
            sdk::write_str("fileserver: ");
            sdk::write_str(error.message());
            sdk::write_str("\n");
            return 1;
        }
    };
    let mut server = Server::new(record);
    let Some(port) = read_port() else {
        sdk::write_str("fileserver: port must be a number from 1 to 65535\n");
        return 1;
    };
    let Some(listener) = open_listener(port) else {
        sdk::write_str(
            "fileserver: cannot listen on the requested port; it may already be in use\n",
        );
        return 1;
    };
    sdk::write_str("fileserver: listening\n");
    let connections = unsafe { &mut *core::ptr::addr_of_mut!(CONNECTIONS) };
    loop {
        let now = sdk::ticks();
        let mut busy = false;
        if let Some(index) = server.active.iter().position(|open| !*open) {
            match sdk::accept(listener) {
                fd if fd >= 0 => {
                    unsafe { connections[index].assume_init_mut() }.open(fd as u64, now);
                    server.active[index] = true;
                    busy = true;
                }
                WOULD_BLOCK => {}
                _ => {
                    sdk::wait_event_kind(100, sdk::EVENT_NETWORK);
                }
            }
        }
        for index in 0..MAX_CONNECTIONS {
            if !server.active[index] {
                continue;
            }
            let upload = (0..MAX_CONNECTIONS).any(|other| {
                other != index
                    && server.active[other]
                    && unsafe { connections[other].assume_init_ref().uploading() }
            });
            let fd = unsafe { connections[index].assume_init_ref().fd };
            let open =
                unsafe { connections[index].assume_init_mut() }.poll(&mut server, upload, now);
            if !open {
                let connection = unsafe { connections[index].assume_init_mut() };
                connection.finish();
                let _ = sdk::close(fd);
                server.active[index] = false;
                busy = true;
            }
        }
        if !busy {
            sdk::wait_event_kind(100, sdk::EVENT_NETWORK);
        }
    }
}
