#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

const HTTP_PORT: u16 = 80;
const REQUEST_CAPACITY: usize = 2048;
const FILE_CAPACITY: usize = 65536;
const PATH_CAPACITY: usize = 512;
const WOULD_BLOCK: i64 = -2;

static mut REQUEST_BUFFER: [u8; REQUEST_CAPACITY] = [0; REQUEST_CAPACITY];
static mut FILE_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("webserver panic\n");
    sdk::exit(1)
}

fn request_buffer() -> &'static mut [u8; REQUEST_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(REQUEST_BUFFER) }
}

fn file_buffer() -> &'static mut [u8; FILE_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(FILE_BUFFER) }
}

fn request_complete(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|window| window == b"\r\n\r\n")
}

fn read_request(fd: u64, length: &mut usize) -> bool {
    loop {
        if request_complete(&request_buffer()[..*length]) || *length == REQUEST_CAPACITY {
            return true;
        }
        let mut chunk = [0u8; 512];
        match sdk::recv(fd, &mut chunk) {
            received if received > 0 => {
                let received = received as usize;
                if received > chunk.len() || *length + received > REQUEST_CAPACITY {
                    return false;
                }
                request_buffer()[*length..*length + received]
                    .copy_from_slice(&chunk[..received]);
                *length += received;
            }
            0 => return false,
            WOULD_BLOCK => sdk::yield_now(),
            _ => return false,
        }
    }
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
) -> Option<usize> {
    let mut length = 0;
    if !append_bytes(output, &mut length, b"HTTP/1.1 ")
        || !append_bytes(output, &mut length, status.as_bytes())
        || !append_bytes(output, &mut length, b"\r\nContent-Type: ")
        || !append_bytes(output, &mut length, content_type.as_bytes())
        || !append_bytes(output, &mut length, b"\r\nContent-Length: ")
        || !append_decimal(output, &mut length, content_length)
        || !append_bytes(output, &mut length, b"\r\nConnection: close\r\n\r\n")
    {
        return None;
    }
    Some(length)
}

fn send_all(fd: u64, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let length = bytes.len().min(2048);
        match sdk::send(fd, &bytes[..length]) {
            sent if sent > 0 => {
                let sent = sent as usize;
                if sent > length {
                    return false;
                }
                bytes = &bytes[sent..];
            }
            WOULD_BLOCK => sdk::yield_now(),
            _ => return false,
        }
    }
    true
}

fn send_response(fd: u64, status: &str, content_type: &str, body: &[u8], head: bool) {
    let mut header = [0u8; 256];
    let Some(header_length) = make_header(&mut header, status, content_type, body.len()) else {
        return;
    };
    if !send_all(fd, &header[..header_length]) || head {
        return;
    }
    let _ = send_all(fd, body);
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
    if target == b"/" {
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
    if path.ends_with(".html") || path.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".txt") {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn handle_connection(fd: u64) {
    let mut request_length = 0;
    if !read_request(fd, &mut request_length) {
        return;
    }
    let mut path_buffer = [0u8; PATH_CAPACITY];
    let Some((path, head)) = resolve_path(&request_buffer()[..request_length], &mut path_buffer) else {
        send_response(fd, "400 Bad Request", "text/plain; charset=utf-8", b"Bad request\n", false);
        return;
    };
    let Some(file_length) = sdk::read_file(path, file_buffer()) else {
        send_response(fd, "404 Not Found", "text/plain; charset=utf-8", b"Not found\n", head);
        return;
    };
    let file_length = file_length.min(FILE_CAPACITY);
    send_response(
        fd,
        "200 OK",
        content_type(path),
        &file_buffer()[..file_length],
        head,
    );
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
        sdk::yield_now();
    }
}

fn wait_for_connection(fd: u64) -> bool {
    loop {
        match sdk::accept(fd) {
            0 => return true,
            WOULD_BLOCK => sdk::yield_now(),
            _ => return false,
        }
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    sdk::write_str("webserver: listening on 10.0.2.15:80\n");
    loop {
        let Some(fd) = open_listener() else {
            sdk::yield_now();
            continue;
        };
        if wait_for_connection(fd) {
            handle_connection(fd);
        }
        let _ = sdk::close(fd);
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
    fn header_contains_content_length() {
        let mut output = [0u8; 256];
        let length = make_header(&mut output, "200 OK", "text/plain", 12).unwrap();
        let header = core::str::from_utf8(&output[..length]).unwrap();
        assert!(header.contains("Content-Length: 12"));
    }
}
