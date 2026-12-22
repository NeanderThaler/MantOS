use mantos_sdk as sdk;

use crate::auth::{AuthResult, Login};
use crate::connection::{Body, ConnectionState, Stage};
use crate::path::{self, PATH_CAPACITY};
use crate::request::{self, ContentLength, Method, ParseError, Request, TransferEncoding};
use crate::upload::{UploadError, UploadState};

const MAX_CONNECTIONS: usize = 4;
const MAX_IO: usize = 2048;
const PENDING_CAPACITY: usize = 2048;
const FILE_CHUNK_CAPACITY: usize = 65536;
const LIST_CAPACITY: usize = 4096;
const TEXT_CAPACITY: usize = 256;
const RESPONSE_CAPACITY: usize = 512;
const CREDENTIAL_CAPACITY: usize = request::HEADER_CAPACITY;
const PASSWORD_CAPACITY: usize = 512;
const MAX_UPLOAD: u64 = 16 * 1024 * 1024;
const WOULD_BLOCK: i64 = -2;

static mut CONNECTIONS: [core::mem::MaybeUninit<Connection>; MAX_CONNECTIONS] =
    [const { core::mem::MaybeUninit::zeroed() }; MAX_CONNECTIONS];
static mut ACTIVE: [bool; MAX_CONNECTIONS] = [false; MAX_CONNECTIONS];
static mut LOGIN: Login = Login::new();
static mut UPLOAD: UploadState = UploadState::new();
static mut PASSWORD: [u8; PASSWORD_CAPACITY] = [0; PASSWORD_CAPACITY];
static mut PASSWORD_LEN: usize = 0;

struct Connection {
    fd: Option<u64>,
    state: ConnectionState,
    header: [u8; request::HEADER_CAPACITY],
    header_received: usize,
    request: Option<Request>,
    pending: [u8; PENDING_CAPACITY],
    pending_length: usize,
    method: Method,
    path: [u8; PATH_CAPACITY],
    path_length: usize,
    path_valid: bool,
    head: bool,
    content_length: u64,
    existed: bool,
    upload_expected: usize,
    owns_upload: bool,
    mapped_base: usize,
    mapped_length: usize,
    auth_input: [u8; CREDENTIAL_CAPACITY],
    auth_input_length: usize,
    credentials: [u8; CREDENTIAL_CAPACITY],
    response_header: [u8; RESPONSE_CAPACITY],
    response_header_length: usize,
    response_sent: usize,
    response_body: Body,
    response_head: bool,
    response_result: u16,
    log_result: u16,
    text: [u8; TEXT_CAPACITY],
    text_length: usize,
    text_sent: usize,
    directory: [u8; LIST_CAPACITY],
    directory_length: usize,
    directory_sent: usize,
    file_chunk: [u8; FILE_CHUNK_CAPACITY],
    file_chunk_length: usize,
    file_chunk_sent: usize,
    file_read_offset: u64,
    file_remaining: u64,
    logged: bool,
}

impl Connection {
    const fn new() -> Self {
        Self {
            fd: None,
            state: ConnectionState::new(),
            header: [0; request::HEADER_CAPACITY],
            header_received: 0,
            request: None,
            pending: [0; PENDING_CAPACITY],
            pending_length: 0,
            method: Method::Get,
            path: [0; PATH_CAPACITY],
            path_length: 0,
            path_valid: false,
            head: false,
            content_length: 0,
            existed: false,
            upload_expected: 0,
            owns_upload: false,
            mapped_base: 0,
            mapped_length: 0,
            auth_input: [0; CREDENTIAL_CAPACITY],
            auth_input_length: 0,
            credentials: [0; CREDENTIAL_CAPACITY],
            response_header: [0; RESPONSE_CAPACITY],
            response_header_length: 0,
            response_sent: 0,
            response_body: Body::None,
            response_head: false,
            response_result: 0,
            log_result: 0,
            text: [0; TEXT_CAPACITY],
            text_length: 0,
            text_sent: 0,
            directory: [0; LIST_CAPACITY],
            directory_length: 0,
            directory_sent: 0,
            file_chunk: [0; FILE_CHUNK_CAPACITY],
            file_chunk_length: 0,
            file_chunk_sent: 0,
            file_read_offset: 0,
            file_remaining: 0,
            logged: false,
        }
    }

    fn open(&mut self, fd: u64, now: u64) {
        self.fd = Some(fd);
        self.state.open(now);
        self.header_received = 0;
        self.request = None;
        self.pending_length = 0;
        self.method = Method::Other;
        self.path_length = 0;
        self.path_valid = false;
        self.head = false;
        self.content_length = 0;
        self.existed = false;
        self.upload_expected = 0;
        self.owns_upload = false;
        self.mapped_base = 0;
        self.mapped_length = 0;
        self.auth_input_length = 0;
        self.response_header_length = 0;
        self.response_sent = 0;
        self.response_body = Body::None;
        self.response_head = false;
        self.response_result = 0;
        self.log_result = 0;
        self.text_length = 0;
        self.text_sent = 0;
        self.directory_length = 0;
        self.directory_sent = 0;
        self.file_chunk_length = 0;
        self.file_chunk_sent = 0;
        self.file_read_offset = 0;
        self.file_remaining = 0;
        self.logged = false;
    }

    fn path_str(&self) -> Option<&str> {
        if !self.path_valid {
            return None;
        }
        core::str::from_utf8(&self.path[..self.path_length]).ok()
    }


    fn poll(&mut self, fd: u64, now: u64) -> bool {
        if self.state.finished {
            return false;
        }
        if self.state.timed_out(now) {
            self.log_result = 1;
            self.state.finish();
            return false;
        }
        match self.state.stage {
            Stage::Header => self.poll_header(fd, now),
            Stage::Continue => self.poll_continue(fd, now),
            Stage::Upload => self.poll_upload(fd, now),
            Stage::Response => self.poll_response(fd, now),
        }
    }

    fn poll_header(&mut self, fd: u64, now: u64) -> bool {
        loop {
            if self.header_received == request::HEADER_CAPACITY {
                self.respond_error("431 Request Header Fields Too Large", b"Request headers exceed 4096 bytes\n", &[], false);
                return self.poll_response(fd, now);
            }
            let amount = (request::HEADER_CAPACITY - self.header_received).min(MAX_IO);
            match sdk::recv(fd, &mut self.header[self.header_received..self.header_received + amount]) {
                received if received > 0 => {
                    let received = received as usize;
                    self.header_received += received;
                    self.state.active(now);
                    if let Some(end) = find_header_end(&self.header[..self.header_received]) {
                        let extra = self.header_received - end;
                        self.pending_length = extra.min(PENDING_CAPACITY);
                        self.pending[..self.pending_length]
                            .copy_from_slice(&self.header[end..end + self.pending_length]);
                        self.header_received = end;
                        self.parse_request(now);
                        return self.poll(fd, now);
                    }
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.log_result = 0;
                    self.state.finish();
                    return false;
                }
            }
        }
    }

    fn parse_request(&mut self, now: u64) {
        let parsed = request::parse(&self.header[..self.header_received]);
        let request = match parsed {
            Ok(request) => request,
            Err(ParseError::TooLarge) => {
                self.respond_error("431 Request Header Fields Too Large", b"Request headers exceed 4096 bytes\n", &[], false);
                return;
            }
            Err(ParseError::Incomplete) => {
                self.respond_error("400 Bad Request", b"Incomplete HTTP header\n", &[], false);
                return;
            }
            Err(ParseError::BadRequest) => {
                self.respond_error("400 Bad Request", b"Malformed HTTP request\n", &[], false);
                return;
            }
        };
        self.method = request.method;
        self.head = request.method == Method::Head;
        self.request = Some(request);
        self.check_request(request, now);
    }

    fn check_request(&mut self, request: Request, now: u64) {
        let login = unsafe { &mut *core::ptr::addr_of_mut!(LOGIN) };
        let password_length = unsafe { PASSWORD_LEN };
        let password = unsafe { &PASSWORD[..password_length] };
        self.auth_input_length = 0;
        let mut authorization_too_long = false;
        if let Some(slice) = request.authorization {
            let value = slice.get(&self.header);
            if value.len() <= CREDENTIAL_CAPACITY {
                self.auth_input_length = value.len();
                self.auth_input[..value.len()].copy_from_slice(value);
            } else {
                authorization_too_long = true;
            }
        }
        let authorization = if authorization_too_long {
            Some(&self.auth_input[..0])
        } else if request.authorization.is_some() {
            Some(&self.auth_input[..self.auth_input_length])
        } else {
            None
        };
        match login.check(authorization, password, &mut self.credentials, now) {
            AuthResult::Ok => {}
            AuthResult::Unauthorized => {
                self.respond_error("401 Unauthorized", b"Authentication required\n", b"WWW-Authenticate: Basic realm=\"fileserver\"\r\n", self.head);
                return;
            }
            AuthResult::Locked => {
                let retry = login.retry_after(now);
                let (extra, extra_length) = retry_header(retry);
                self.respond_error("429 Too Many Requests", b"Too many wrong passwords; try again later\n", &extra[..extra_length], self.head);
                return;
            }
        }
        if request.method == Method::Other {
            self.respond_error("405 Method Not Allowed", b"Use GET, HEAD, or PUT\n", b"Allow: GET, HEAD, PUT\r\n", self.head);
            return;
        }
        let target = request.target.get(&self.header);
        let target = match target.iter().position(|byte| *byte == b'?') {
            Some(query) => &target[..query],
            None => target,
        };
        let path_length = match path::decode(target, &mut self.path) {
            Ok(length) => length,
            Err(path::PathError::TooLong) => {
                self.respond_error("414 URI Too Long", b"Path exceeds 511 bytes\n", &[], self.head);
                return;
            }
            Err(_) => {
                self.respond_error("400 Bad Request", b"Invalid path\n", &[], self.head);
                return;
            }
        };
        self.path_length = path_length;
        self.path_valid = true;
        if request.transfer_encoding != TransferEncoding::None {
            let text: &[u8] = if request.transfer_encoding == TransferEncoding::Chunked {
                b"Chunked transfer encoding is not supported; use Content-Length\n"
            } else {
                b"Unsupported transfer encoding; use Content-Length\n"
            };
            self.respond_error("400 Bad Request", text, &[], self.head);
            return;
        }
        if request.method != Method::Put {
            match request.content_length {
                ContentLength::Missing | ContentLength::Valid(_) => {}
                ContentLength::Duplicate => {
                    self.respond_error("400 Bad Request", b"Duplicate Content-Length\n", &[], self.head);
                    return;
                }
                ContentLength::Invalid => {
                    self.respond_error("400 Bad Request", b"Invalid Content-Length\n", &[], self.head);
                    return;
                }
                ContentLength::Overflow => {
                    self.respond_error("400 Bad Request", b"Content-Length is too large\n", &[], self.head);
                    return;
                }
            }
            self.serve_get(request.method == Method::Head);
            return;
        }
        let length = match request.content_length {
            ContentLength::Missing => {
                self.respond_error("411 Length Required", b"Content-Length is required for PUT\n", &[], false);
                return;
            }
            ContentLength::Valid(length) => length,
            ContentLength::Duplicate => {
                self.respond_error("400 Bad Request", b"Duplicate Content-Length\n", &[], false);
                return;
            }
            ContentLength::Invalid => {
                self.respond_error("400 Bad Request", b"Invalid Content-Length\n", &[], false);
                return;
            }
            ContentLength::Overflow => {
                self.respond_error("400 Bad Request", b"Content-Length is too large\n", &[], false);
                return;
            }
        };
        if length > MAX_UPLOAD {
            self.respond_error("413 Content Too Large", b"Uploads are limited to 16 MiB\n", &[], false);
            return;
        }
        let expected = match usize::try_from(length) {
            Ok(length) => length,
            Err(_) => {
                self.respond_error("413 Content Too Large", b"Upload is too large for this system\n", &[], false);
                return;
            }
        };
        if self.pending_length > expected {
            self.respond_error("400 Bad Request", b"Body is longer than Content-Length\n", &[], false);
            return;
        }
        let Some(path_str) = self.path_str() else {
            self.respond_error("400 Bad Request", b"Invalid path\n", &[], false);
            return;
        };
        if sdk::path_is_directory(path_str) {
            self.respond_error("409 Conflict", b"PUT cannot replace a folder\n", &[], false);
            return;
        }
        let existed = sdk::file_exists(path_str);
        if !existed && !path::new_file_name_valid(path_str) {
            self.respond_error("400 Bad Request", b"New files need an 8.3 name: at most 8 name bytes and 3 extension bytes\n", &[], false);
            return;
        }
        self.existed = existed;
        if unsafe { (&mut *core::ptr::addr_of_mut!(UPLOAD)).busy() } {
            self.respond_error("503 Service Unavailable", b"Another upload is in progress\n", b"Retry-After: 1\r\n", false);
            return;
        }
        let upload_result = {
            let upload = unsafe { &mut *core::ptr::addr_of_mut!(UPLOAD) };
            self.start_upload(expected, upload)
        };
        if let Err(error) = upload_result {
            match error {
                UploadError::Busy => self.respond_error("503 Service Unavailable", b"Another upload is in progress\n", b"Retry-After: 1\r\n", false),
                UploadError::TooMuch => self.respond_error("400 Bad Request", b"Invalid upload length\n", &[], false),
                UploadError::NoMemory => self.respond_error("507 Insufficient Storage", b"Could not allocate upload memory\n", &[], false),
            }
            return;
        }
        self.content_length = length;
        self.upload_expected = expected;
        self.copy_initial_body();
        if request.expect_continue {
            self.state.stage = Stage::Continue;
            self.response_header_length = 25;
            self.response_header[..25].copy_from_slice(b"HTTP/1.1 100 Continue\r\n\r\n");
            self.response_sent = 0;
            self.response_body = Body::None;
            self.response_head = false;
        } else if unsafe { (&mut *core::ptr::addr_of_mut!(UPLOAD)).push(0).unwrap_or(false) } {
            self.complete_upload();
        } else {
            self.state.stage = Stage::Upload;
        }
    }

    fn start_upload(&mut self, expected: usize, upload: &mut UploadState) -> Result<(), UploadError> {
        upload.start(expected)?;
        let map_length = expected.max(1);
        let base = sdk::memory_map(map_length);
        if base <= 0 {
            upload.abort();
            return Err(UploadError::NoMemory);
        }
        self.mapped_base = base as usize;
        self.mapped_length = map_length;
        self.owns_upload = true;
        Ok(())
    }

    fn copy_initial_body(&mut self) {
        let count = self.pending_length.min(self.upload_expected);
        if count == 0 {
                return;
        }
        unsafe {
            let output = core::slice::from_raw_parts_mut(self.mapped_base as *mut u8, count);
            output.copy_from_slice(&self.pending[..count]);
        }
        self.pending_length = 0;
        let upload = unsafe { &mut *core::ptr::addr_of_mut!(UPLOAD) };
        let _ = upload.push(count);
        self.state.bytes_sent = upload.received() as u64;
    }

    fn poll_continue(&mut self, fd: u64, now: u64) -> bool {
        if !self.send_header(fd, now) {
            return false;
        }
        if self.response_sent == self.response_header_length {
            self.response_header_length = 0;
            self.response_sent = 0;
            self.state.stage = Stage::Upload;
            self.state.active(now);
            let upload = unsafe { &mut *core::ptr::addr_of_mut!(UPLOAD) };
            if upload.push(0).unwrap_or(false) {
                self.complete_upload();
            }
            return self.poll(fd, now);
        }
        true
    }

    fn poll_upload(&mut self, fd: u64, now: u64) -> bool {
        loop {
            let received = unsafe { (&*core::ptr::addr_of!(UPLOAD)).received() };
            let remaining = self.upload_expected.saturating_sub(received);
            if remaining == 0 {
                self.complete_upload();
                return self.poll_response(fd, now);
            }
            let amount = remaining.min(MAX_IO);
            let output = unsafe {
                core::slice::from_raw_parts_mut(
                    (self.mapped_base + received) as *mut u8,
                    amount,
                )
            };
            match sdk::recv(fd, output) {
                received if received > 0 => {
                    let received = received as usize;
                    self.state.active(now);
                    let upload = unsafe { &mut *core::ptr::addr_of_mut!(UPLOAD) };
                    match upload.push(received) {
                        Ok(true) => {
                            self.complete_upload();
                            return self.poll_response(fd, now);
                        }
                        Ok(false) => self.state.bytes_sent = upload.received() as u64,
                        Err(_) => {
                            self.state.bytes_sent = upload.received() as u64;
                            self.log_result = 4;
                            self.abort_upload();
                            self.state.finish();
                            return false;
                        }
                    }
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.state.bytes_sent = unsafe { (&*core::ptr::addr_of!(UPLOAD)).received() } as u64;
                    self.log_result = 0;
                    self.state.finish();
                    return false;
                }
            }
        }
    }

    fn complete_upload(&mut self) {
        let upload = unsafe { &mut *core::ptr::addr_of_mut!(UPLOAD) };
        if !upload.write_ready() {
            return;
        }
        let received = upload.received();
        self.state.bytes_sent = received as u64;
        let Some(path) = self.path_str() else {
            self.abort_upload();
            self.respond_error("400 Bad Request", b"Invalid path\n", &[], false);
            return;
        };
        let data = unsafe { core::slice::from_raw_parts(self.mapped_base as *const u8, received) };
        let written = sdk::write_file(path, data);
        self.release_mapping();
        upload.write_done();
        self.owns_upload = false;
        if written {
            let status = if self.existed { "204 No Content" } else { "201 Created" };
            self.respond_empty(status);
        } else {
            self.respond_error("500 Internal Server Error", b"Write failed; check the 8.3 name, path, and disk space\n", &[], false);
        }
    }

    fn abort_upload(&mut self) {
        if self.owns_upload {
            let upload = unsafe { &mut *core::ptr::addr_of_mut!(UPLOAD) };
            upload.abort();
            self.owns_upload = false;
        }
        self.release_mapping();
    }

    fn release_mapping(&mut self) {
        if self.mapped_base != 0 {
            let _ = sdk::memory_unmap(self.mapped_base, self.mapped_length);
            self.mapped_base = 0;
            self.mapped_length = 0;
        }
    }

    fn serve_get(&mut self, head: bool) {
        let mut path_buffer = [0u8; PATH_CAPACITY];
        path_buffer[..self.path_length].copy_from_slice(&self.path[..self.path_length]);
        let Ok(path) = core::str::from_utf8(&path_buffer[..self.path_length]) else {
            self.respond_error("400 Bad Request", b"Invalid path\n", &[], head);
            return;
        };
        if sdk::path_is_directory(path) {
            match sdk::list_directory(path, &mut self.directory) {
                Some(length) => {
                    self.directory_length = length;
                    self.directory_sent = 0;
                    self.response_body = Body::Directory;
                    self.response_head = head;
                    self.response_result = 200;
                    self.make_response("200 OK", "text/plain; charset=utf-8", length as u64, &[]);
                    self.state.stage = Stage::Response;
                }
                None => self.respond_error("500 Internal Server Error", b"Could not list this folder (4096-byte listing limit)\n", &[], head),
            }
            return;
        }
        if !sdk::file_exists(path) {
            self.respond_error("404 Not Found", b"File not found\n", &[], head);
            return;
        }
        let length = match discover_length(path, &mut self.file_chunk) {
            Some(length) => length,
            None => {
                self.respond_error("500 Internal Server Error", b"Could not read this file\n", &[], head);
                return;
            }
        };
        self.file_read_offset = 0;
        self.file_remaining = length;
        self.file_chunk_length = 0;
        self.file_chunk_sent = 0;
        self.response_body = Body::File;
        self.response_head = head;
        self.response_result = 200;
        self.make_response("200 OK", "application/octet-stream", length, &[]);
        self.state.stage = Stage::Response;
    }

    fn respond_error(&mut self, status: &'static str, text: &[u8], extra: &[u8], head: bool) {
        let length = text.len().min(TEXT_CAPACITY);
        self.text[..length].copy_from_slice(&text[..length]);
        self.text_length = length;
        self.text_sent = 0;
        self.response_body = Body::Text;
        self.response_head = head;
        self.response_result = status_code(status);
        self.make_response(status, "text/plain; charset=utf-8", length as u64, extra);
        self.state.stage = Stage::Response;
    }

    fn respond_empty(&mut self, status: &'static str) {
        self.response_body = Body::None;
        self.response_head = false;
        self.response_result = status_code(status);
        self.make_response(status, "text/plain; charset=utf-8", 0, &[]);
        self.state.stage = Stage::Response;
    }

    fn make_response(&mut self, status: &str, content_type: &str, length: u64, extra: &[u8]) {
        self.response_header_length = make_header(
            &mut self.response_header,
            status,
            content_type,
            length,
            extra,
        )
        .unwrap_or(0);
        self.response_sent = 0;
        if self.response_header_length == 0 {
            self.log_result = 3;
            self.state.finish();
        }
    }

    fn send_header(&mut self, fd: u64, now: u64) -> bool {
        while self.response_sent < self.response_header_length {
            let rest = &self.response_header[self.response_sent..self.response_header_length];
            match sdk::send(fd, &rest[..rest.len().min(MAX_IO)]) {
                sent if sent > 0 => {
                    self.response_sent += sent as usize;
                    self.state.active(now);
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.log_result = 0;
                    self.state.finish();
                    return false;
                }
            }
        }
        true
    }

    fn poll_response(&mut self, fd: u64, now: u64) -> bool {
        if self.state.finished {
            return false;
        }
        if !self.send_header(fd, now) {
            return false;
        }
        if self.response_sent != self.response_header_length {
            return true;
        }
        if self.response_head || self.response_body == Body::None {
            self.log_result = self.response_result;
            self.state.finish();
            return false;
        }
        match self.response_body {
            Body::Text => self.send_text(fd, now),
            Body::Directory => self.send_directory(fd, now),
            Body::File => self.send_file(fd, now),
            Body::None => true,
        }
    }

    fn send_text(&mut self, fd: u64, now: u64) -> bool {
        while self.text_sent < self.text_length {
            let rest = &self.text[self.text_sent..self.text_length];
            match sdk::send(fd, &rest[..rest.len().min(MAX_IO)]) {
                sent if sent > 0 => {
                    self.text_sent += sent as usize;
                    self.state.bytes_sent += sent as u64;
                    self.state.active(now);
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.log_result = 0;
                    self.state.finish();
                    return false;
                }
            }
        }
        self.log_result = self.response_result;
        self.state.finish();
        false
    }

    fn send_directory(&mut self, fd: u64, now: u64) -> bool {
        while self.directory_sent < self.directory_length {
            let rest = &self.directory[self.directory_sent..self.directory_length];
            match sdk::send(fd, &rest[..rest.len().min(MAX_IO)]) {
                sent if sent > 0 => {
                    self.directory_sent += sent as usize;
                    self.state.bytes_sent += sent as u64;
                    self.state.active(now);
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.log_result = 0;
                    self.state.finish();
                    return false;
                }
            }
        }
        self.log_result = self.response_result;
        self.state.finish();
        false
    }

    fn send_file(&mut self, fd: u64, now: u64) -> bool {
        let mut path_buffer = [0u8; PATH_CAPACITY];
        path_buffer[..self.path_length].copy_from_slice(&self.path[..self.path_length]);
        let path = core::str::from_utf8(&path_buffer[..self.path_length]).unwrap_or("");
        loop {
            if self.file_remaining == 0 {
                self.log_result = self.response_result;
                self.state.finish();
                return false;
            }
            if self.file_chunk_sent == self.file_chunk_length {
                let amount = self.file_remaining.min(FILE_CHUNK_CAPACITY as u64) as usize;
                let Some(read) = sdk::read_file_range(
                    path,
                    self.file_read_offset,
                    &mut self.file_chunk[..amount],
                ) else {
                    self.log_result = 2;
                    self.state.finish();
                    return false;
                };
                if read == 0 || read > amount {
                    self.log_result = 2;
                    self.state.finish();
                    return false;
                }
                self.file_chunk_length = read;
                self.file_chunk_sent = 0;
                self.file_read_offset += read as u64;
            }
            let rest = &self.file_chunk[self.file_chunk_sent..self.file_chunk_length];
            match sdk::send(fd, &rest[..rest.len().min(MAX_IO)]) {
                sent if sent > 0 => {
                    let sent = sent as usize;
                    self.file_chunk_sent += sent;
                    self.file_remaining -= sent as u64;
                    self.state.bytes_sent += sent as u64;
                    self.state.active(now);
                }
                WOULD_BLOCK => return true,
                _ => {
                    self.log_result = 0;
                    self.state.finish();
                    return false;
                }
            }
        }
    }

    fn finish(&mut self) {
        if self.logged {
            return;
        }
        self.logged = true;
        self.abort_upload();
        if let Some(request) = self.request {
            sdk::write_bytes(request.method_name.get(&self.header));
            sdk::write_str(" ");
            sdk::write_bytes(request.target.get(&self.header));
        } else {
            sdk::write_str("OTHER -");
        }
        sdk::write_str(" ");
        print_number(self.state.bytes_sent);
        sdk::write_str(" ");
        if self.log_result >= 100 {
            print_number(u64::from(self.log_result));
        } else {
            match self.log_result {
                1 => sdk::write_str("timeout"),
                2 => sdk::write_str("read failed"),
                3 => sdk::write_str("response error"),
                4 => sdk::write_str("upload error"),
                _ => sdk::write_str("closed"),
            }
        }
        sdk::write_str("\n");
    }
}

fn print_number(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut index = digits.len();
    if value == 0 {
        sdk::write_char(b'0');
        return;
    }
    while value != 0 {
        index -= 1;
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    sdk::write_bytes(&digits[index..]);
}

fn status_code(status: &str) -> u16 {
    let mut value = 0u16;
    for byte in status.as_bytes().iter().take(3) {
        if byte.is_ascii_digit() {
            value = value * 10 + u16::from(*byte - b'0');
        }
    }
    value
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n").map(|p| p + 4)
}

fn discover_length(path: &str, buffer: &mut [u8]) -> Option<u64> {
    let mut offset = 0u64;
    loop {
        let read = sdk::read_file_range(path, offset, buffer)?;
        if read < buffer.len() {
            return offset.checked_add(read as u64);
        }
        offset = offset.checked_add(read as u64)?;
    }
}

fn append_bytes(output: &mut [u8], length: &mut usize, bytes: &[u8]) -> bool {
    let Some(end) = length.checked_add(bytes.len()) else {
        return false;
    };
    if end > output.len() {
        return false;
    }
    output[*length..end].copy_from_slice(bytes);
    *length = end;
    true
}

fn append_decimal(output: &mut [u8], length: &mut usize, mut value: u64) -> bool {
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

fn make_header(output: &mut [u8], status: &str, content_type: &str, length: u64, extra: &[u8]) -> Option<usize> {
    let mut written = 0;
    if !append_bytes(output, &mut written, b"HTTP/1.1 ")
        || !append_bytes(output, &mut written, status.as_bytes())
        || !append_bytes(output, &mut written, b"\r\nContent-Type: ")
        || !append_bytes(output, &mut written, content_type.as_bytes())
        || !append_bytes(output, &mut written, b"\r\nContent-Length: ")
        || !append_decimal(output, &mut written, length)
        || !append_bytes(output, &mut written, b"\r\n")
        || !append_bytes(output, &mut written, extra)
        || !append_bytes(output, &mut written, b"Connection: close\r\n\r\n")
    {
        return None;
    }
    Some(written)
}

fn retry_header(seconds: u64) -> ([u8; 32], usize) {
    let mut output = [0u8; 32];
    let mut length = 0;
    let _ = append_bytes(&mut output, &mut length, b"Retry-After: ");
    let _ = append_decimal(&mut output, &mut length, seconds);
    let _ = append_bytes(&mut output, &mut length, b"\r\n");
    (output, length)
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
        sdk::wait_event(10);
    }
}

fn read_password() -> bool {
    let mut argument = [0u8; PASSWORD_CAPACITY];
    let count = sdk::argument_count();
    if count > 0 {
        if let Some(length) = sdk::argument(0, &mut argument) {
            if (8..PASSWORD_CAPACITY).contains(&length) {
                unsafe {
                    PASSWORD[..length].copy_from_slice(&argument[..length]);
                    PASSWORD_LEN = length;
                }
                return true;
            }
        }
    } else {
        let mut config = [0u8; PASSWORD_CAPACITY];
        if let Some(length) = sdk::read_file_range("/fileserver.conf", 0, &mut config) {
            let line_end = config[..length]
                .iter()
                .position(|byte| *byte == b'\n')
                .unwrap_or(length);
            let line_end = if line_end > 0 && config[line_end - 1] == b'\r' {
                line_end - 1
            } else {
                line_end
            };
            if (8..PASSWORD_CAPACITY).contains(&line_end) {
                unsafe {
                    PASSWORD[..line_end].copy_from_slice(&config[..line_end]);
                    PASSWORD_LEN = line_end;
                }
                return true;
            }
        }
    }
    sdk::write_str("fileserver: supply a password of at least 8 characters as argument 0 or the first line of /fileserver.conf\n");
    false
}

fn read_port() -> Option<u16> {
    if sdk::argument_count() < 2 {
        return Some(8080);
    }
    let mut argument = [0u8; 16];
    let length = sdk::argument(1, &mut argument)?;
    if length == 0 {
        return None;
    }
    let mut value = 0u32;
    for byte in &argument[..length] {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(*byte - b'0'))?;
        if value > u16::MAX as u32 {
            return None;
        }
    }
    (value != 0).then_some(value as u16)
}

pub fn main() -> u64 {
    if !read_password() {
        return 1;
    }
    let Some(port) = read_port() else {
        sdk::write_str("fileserver: port must be a number from 1 to 65535\n");
        return 1;
    };
    let listener = match open_listener(port) {
        Some(listener) => listener,
        None => {
            sdk::write_str("fileserver: cannot listen on the requested port; it may already be in use\n");
            return 1;
        }
    };
    sdk::write_str("fileserver: listening on ");
    sdk::write_bytes(sdk::AddressText::new(sdk::network_info().ip).as_bytes());
    sdk::write_str(": ");
    let mut port_text = [0u8; 5];
    let mut port_value = port as usize;
    let mut index = port_text.len();
    while port_value != 0 {
        index -= 1;
        port_text[index] = b'0' + (port_value % 10) as u8;
        port_value /= 10;
    }
    sdk::write_bytes(&port_text[index..]);
    sdk::write_str("\n");
    let connections = unsafe { &mut *core::ptr::addr_of_mut!(CONNECTIONS) };
    let active = unsafe { &mut *core::ptr::addr_of_mut!(ACTIVE) };
    loop {
        let now = sdk::ticks();
        let mut busy = false;
        if let Some(index) = active.iter().position(|active| !active) {
            match sdk::accept(listener) {
                fd if fd >= 0 => {
                    connections[index].write(Connection::new());
                    let connection = unsafe { &mut *connections[index].as_mut_ptr() };
                    connection.open(fd as u64, now);
                    active[index] = true;
                    busy = true;
                }
                WOULD_BLOCK => {}
                _ => {
                    sdk::wait_event(100);
                }
            }
        }
        for index in 0..MAX_CONNECTIONS {
            if !active[index] {
                continue;
            }
            let connection = unsafe { &mut *connections[index].as_mut_ptr() };
            if let Some(fd) = connection.fd {
                if !connection.poll(fd, now) {
                    connection.finish();
                    let _ = sdk::close(fd);
                    connection.fd = None;
                    active[index] = false;
                    busy = true;
                }
            }
        }
        if !busy {
            sdk::wait_event(100);
        }
    }
}
