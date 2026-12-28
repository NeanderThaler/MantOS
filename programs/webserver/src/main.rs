#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

mod status;

type Asset = (&'static str, &'static [u8], bool);
const ASSETS: &[Asset] = include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const HTTP_PORT: u16 = 80;
const REQUEST_CAPACITY: usize = 2048;
const FILE_CAPACITY: usize = 65536;
const PATH_CAPACITY: usize = 512;
const HEADER_CAPACITY: usize = 256;
const MAX_CONNECTIONS: usize = 4;
/// Time allowed for a complete request, and for each step of a response.
const TIMEOUT_TICKS: u64 = 1000;
const WOULD_BLOCK: i64 = -2;

static mut CONNECTIONS: [Connection; MAX_CONNECTIONS] =
    [const { Connection::new() }; MAX_CONNECTIONS];

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("webserver panic\n");
    sdk::exit(1)
}

fn request_complete(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|window| window == b"\r\n\r\n")
}

fn append_bytes(output: &mut [u8], length: &mut usize, bytes: &[u8]) -> bool {
    if *length + bytes.len() > output.len() {
        return false;
    }
    output[*length..*length + bytes.len()].copy_from_slice(bytes);
    *length += bytes.len();
    true
}

fn append_decimal(output: &mut [u8], length: &mut usize, mut value: usize) -> bool {
    let mut digits = [0u8; 20];
    let mut index = digits.len();
    if value == 0 {
        return append_bytes(output, length, b"0");
    }
    while value != 0 {
        index -= 1;
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    append_bytes(output, length, &digits[index..])
}

fn make_header(
    output: &mut [u8],
    status: &str,
    content_type: &str,
    content_length: usize,
    gzip: bool,
) -> Option<usize> {
    let mut length = 0;
    if !append_bytes(output, &mut length, b"HTTP/1.1 ")
        || !append_bytes(output, &mut length, status.as_bytes())
        || !append_bytes(output, &mut length, b"\r\nContent-Type: ")
        || !append_bytes(output, &mut length, content_type.as_bytes())
        || !append_bytes(output, &mut length, b"\r\nContent-Length: ")
        || !append_decimal(output, &mut length, content_length)
        || (gzip && !append_bytes(output, &mut length, b"\r\nContent-Encoding: gzip"))
        || !append_bytes(output, &mut length, b"\r\nConnection: close\r\n\r\n")
    {
        return None;
    }
    Some(length)
}

fn resolve_path<'a>(request: &[u8], output: &'a mut [u8; PATH_CAPACITY]) -> Option<(&'a str, bool)> {
    let line_end = request
        .windows(2)
        .position(|window| window == b"\r\n")
        .unwrap_or(request.len());
    let line = &request[..line_end];
    let first_space = line.iter().position(|byte| *byte == b' ')?;
    let second_space = line[first_space + 1..]
        .iter()
        .position(|byte| *byte == b' ')?
        + first_space
        + 1;
    let method = &line[..first_space];
    let head = method == b"HEAD";
    if !head && method != b"GET" {
        return None;
    }
    let mut target = &line[first_space + 1..second_space];
    if let Some(query) = target.iter().position(|byte| *byte == b'?') {
        target = &target[..query];
    }
    if target.is_empty() || target[0] != b'/' || target.iter().any(|byte| *byte == b'\\' || *byte < 0x20 || *byte == 0x7f) {
        return None;
    }
    if target.split(|byte| *byte == b'/').any(|part| part == b"..") {
        return None;
    }
    let mut length = 0;
    if !append_bytes(output, &mut length, b"/www") {
        return None;
    }
    if matches!(target, b"/" | b"/status/" | b"/status") {
        if !append_bytes(output, &mut length, b"/index.html") {
            return None;
        }
    } else if !append_bytes(output, &mut length, target) {
        return None;
    }
    let path = core::str::from_utf8(&output[..length]).ok()?;
    Some((path, head))
}

fn content_type(path: &str) -> &'static str {
    if path.ends_with(".html") || path.ends_with(".htm") || path == "/www/docs/" {
        "text/html; charset=utf-8"
    } else if path.ends_with(".md") {
        "text/markdown; charset=utf-8"
    } else if path.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if path.starts_with("/www/api/") {
        "application/json; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

struct Connection {
    fd: Option<u64>,
    since: u64,
    request: [u8; REQUEST_CAPACITY],
    request_length: usize,
    header: [u8; HEADER_CAPACITY],
    header_length: usize,
    body: [u8; FILE_CAPACITY],
    // A nullable reference keeps the four large buffers zero-initialized in BSS.
    asset: Option<&'static Asset>,
    body_length: usize,
    sent: usize,
}

impl Connection {
    const fn new() -> Self {
        Self {
            fd: None,
            since: 0,
            request: [0; REQUEST_CAPACITY],
            request_length: 0,
            header: [0; HEADER_CAPACITY],
            header_length: 0,
            body: [0; FILE_CAPACITY],
            asset: None,
            body_length: 0,
            sent: 0,
        }
    }

    fn open(&mut self, fd: u64, now: u64) {
        self.fd = Some(fd);
        self.since = now;
        self.request_length = 0;
        self.header_length = 0;
        self.asset = None;
        self.body_length = 0;
        self.sent = 0;
    }

    fn request_ready(&self) -> bool {
        self.request_length == REQUEST_CAPACITY
            || request_complete(&self.request[..self.request_length])
    }

    fn timed_out(&self, now: u64) -> bool {
        now.wrapping_sub(self.since) >= TIMEOUT_TICKS
    }

    /// Does whatever is possible without waiting. Returns `false` once the
    /// connection is finished or has failed.
    fn poll(&mut self, fd: u64, now: u64, status: &mut status::Status) -> bool {
        while self.header_length == 0 {
            if self.request_ready() {
                self.since = now;
                if !self.respond(status, now) {
                    return false;
                }
                break;
            }
            match sdk::recv(fd, &mut self.request[self.request_length..]) {
                received if received > 0 => self.request_length += received as usize,
                WOULD_BLOCK => return !self.timed_out(now),
                _ => return false,
            }
        }
        loop {
            let unsent = self.unsent();
            if unsent.is_empty() {
                return false;
            }
            match sdk::send(fd, &unsent[..unsent.len().min(2048)]) {
                sent if sent > 0 => {
                    self.sent += sent as usize;
                    self.since = now;
                }
                WOULD_BLOCK => return !self.timed_out(now),
                _ => return false,
            }
        }
    }

    fn unsent(&self) -> &[u8] {
        match self.sent.checked_sub(self.header_length) {
            Some(sent) => {
                let body = self.asset.map_or(&self.body[..], |asset| asset.1);
                &body[sent..self.body_length]
            }
            None => &self.header[self.sent..self.header_length],
        }
    }

    fn respond(&mut self, status: &mut status::Status, now: u64) -> bool {
        let mut path_buffer = [0u8; PATH_CAPACITY];
        let Some((path, head)) =
            resolve_path(&self.request[..self.request_length], &mut path_buffer)
        else {
            return self.respond_with_text("400 Bad Request", b"Bad request\n", false);
        };
        if path == "/www/api/status" {
            let data = status.json(now);
            self.body[..data.len()].copy_from_slice(data);
            return self.finish_response("200 OK", content_type(path), data.len(), head);
        }
        if let Some(asset) = ASSETS.iter().find(|(name, _, _)| *name == path) {
            self.asset = Some(asset);
            return self.finish_response("200 OK", content_type(path), asset.1.len(), head);
        }
        if path.starts_with("/www/docs/") || path.starts_with("/www/api/") {
            return self.respond_with_text("404 Not Found", b"Not found\n", head);
        }
        let Some(length) = sdk::read_file(path, &mut self.body) else {
            return self.respond_with_text("404 Not Found", b"Not found\n", head);
        };
        self.finish_response("200 OK", content_type(path), length, head)
    }

    fn respond_with_text(&mut self, status: &str, text: &[u8], head: bool) -> bool {
        self.body[..text.len()].copy_from_slice(text);
        self.finish_response(status, "text/plain; charset=utf-8", text.len(), head)
    }

    fn finish_response(
        &mut self,
        status: &str,
        content_type: &str,
        length: usize,
        head: bool,
    ) -> bool {
        self.body_length = if head { 0 } else { length };
        let gzip = self.asset.is_some_and(|asset| asset.2);
        match make_header(&mut self.header, status, content_type, length, gzip) {
            Some(header_length) => {
                self.header_length = header_length;
                true
            }
            None => false,
        }
    }
}

fn open_listener() -> Option<u64> {
    loop {
        let fd = sdk::socket();
        if fd >= 0 {
            if sdk::bind(fd as u64, HTTP_PORT) == 0 && sdk::listen(fd as u64) == 0 {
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

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut status = status::Status::new();
    let mut announced = false;
    let connections = unsafe { &mut *core::ptr::addr_of_mut!(CONNECTIONS) };
    loop {
        let Some(listener) = open_listener() else {
            sdk::write_str("webserver: cannot listen on port 80; it may already be in use\n");
            return 1;
        };
        if !announced {
            let address = sdk::AddressText::new(sdk::network_info().ip);
            sdk::write_line(&[b"webserver: listening on ", address.as_bytes(), b":80"]);
            announced = true;
        }
        loop {
            let now = sdk::ticks();
            let mut busy = false;
            if let Some(free) = connections.iter_mut().find(|connection| connection.fd.is_none()) {
                match sdk::accept(listener) {
                    fd if fd >= 0 => {
                        free.open(fd as u64, now);
                        busy = true;
                    }
                    WOULD_BLOCK => {}
                    _ => break,
                }
            }
            for connection in connections.iter_mut() {
                if let Some(fd) = connection.fd {
                    if !connection.poll(fd, now, &mut status) {
                        connection.fd = None;
                        let _ = sdk::close(fd);
                        busy = true;
                    }
                }
            }
            // Another client may be waiting after progress. Otherwise only
            // timeouts need attention without an event.
            if !busy {
                sdk::wait_event_kind(100, sdk::EVENT_NETWORK);
            }
        }
        let _ = sdk::close(listener);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_index_and_rejects_traversal() {
        let mut output = [0u8; PATH_CAPACITY];
        let (path, head) = resolve_path(b"GET / HTTP/1.1\r\n\r\n", &mut output).unwrap();
        assert_eq!(path, "/www/index.html");
        assert!(!head);
        assert!(resolve_path(b"GET /../secret HTTP/1.1\r\n\r\n", &mut output).is_none());
    }

    #[test]
    fn status_uses_the_site_and_docs_serve_only_packaged_sources() {
        let mut path = [0; PATH_CAPACITY];
        assert_eq!(resolve_path(b"GET /status/ HTTP/1.1", &mut path), Some(("/www/index.html", false)));
        let mut connection = Connection::new();
        let mut status = status::Status::new();
        for (url, expected) in [
            ("/docs/programs/webserver.md", "text/markdown"),
            ("/docs/", "text/html"),
            ("/api/documents", "Content-Encoding: gzip"),
            ("/docs/viewer/viewer.js", "404 Not Found"),
        ] {
            connection.open(1, 0);
            let mut length = 0;
            for part in ["GET ", url, " HTTP/1.1\r\n\r\n"] {
                assert!(append_bytes(&mut connection.request, &mut length, part.as_bytes()));
            }
            connection.request_length = length;
            assert!(connection.respond(&mut status, 0));
            let header = core::str::from_utf8(connection.unsent()).unwrap();
            assert!(header.contains(expected));
            connection.sent = connection.header_length;
            if url.ends_with(".md") {
                assert_eq!(connection.unsent(), include_bytes!("../../../#documentation/programs/webserver.md"));
            }
        }
    }

    #[test]
    fn unsent_data_continues_from_the_header_into_the_body() {
        let mut connection = Connection::new();
        assert!(connection.respond_with_text("404 Not Found", b"Not found\n", false));
        let header_length = connection.header_length;
        assert_eq!(connection.unsent().len(), header_length);
        connection.sent = header_length - 2;
        assert_eq!(connection.unsent(), b"\r\n");
        connection.sent = header_length + 4;
        assert_eq!(connection.unsent(), b"found\n");
        connection.sent = header_length + 10;
        assert!(connection.unsent().is_empty());
    }

    #[test]
    fn head_responses_have_no_body() {
        let mut connection = Connection::new();
        assert!(connection.respond_with_text("404 Not Found", b"Not found\n", true));
        assert_eq!(connection.body_length, 0);
        assert!(connection.header.windows(18).any(|window| window == b"Content-Length: 10"));
    }

    #[test]
    fn header_contains_content_length() {
        let mut output = [0u8; 256];
        let length = make_header(&mut output, "200 OK", "text/plain", 12, false).unwrap();
        let header = core::str::from_utf8(&output[..length]).unwrap();
        assert!(header.contains("Content-Length: 12"));
    }
}
