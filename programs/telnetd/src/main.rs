#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

mod path;

const TELNET_PORT: u16 = 23;
const LINE_CAPACITY: usize = 512;
const INPUT_CAPACITY: usize = 512;
const LIST_CAPACITY: usize = 4096;
const FILE_CAPACITY: usize = 65536;
const DEFAULT_SEARCH_PATH: &[u8] = b"/bin";
const WOULD_BLOCK: i64 = -2;
const MAX_SESSIONS: usize = 3;
/// Sessions without input are closed after 10 minutes.
const IDLE_TICKS: u64 = 60_000;

const IAC: u8 = 255;
const SB: u8 = 250;
const SE: u8 = 240;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;
const ECHO: u8 = 1;
const SUPPRESS_GO_AHEAD: u8 = 3;

static mut LIST_BUFFER: [u8; LIST_CAPACITY] = [0; LIST_CAPACITY];
static mut FILE_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("telnetd panic\n");
    sdk::exit(1)
}

fn list_buffer() -> &'static mut [u8; LIST_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(LIST_BUFFER) }
}

fn file_buffer() -> &'static mut [u8; FILE_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(FILE_BUFFER) }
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
            WOULD_BLOCK => {
                sdk::wait_event(10);
            }
            _ => return false,
        }
    }
    true
}

fn send_output(fd: u64, bytes: &[u8]) -> bool {
    let mut output = [0u8; 2048];
    let mut length = 0usize;
    let mut previous_cr = false;
    for &byte in bytes {
        let mut encoded = [0u8; 3];
        let encoded_length = if byte == IAC {
            encoded[0] = IAC;
            encoded[1] = IAC;
            2
        } else if byte == b'\n' {
            if previous_cr {
                encoded[0] = b'\n';
                1
            } else {
                encoded[0] = b'\r';
                encoded[1] = b'\n';
                2
            }
        } else {
            encoded[0] = byte;
            1
        };
        if length + encoded_length > output.len() {
            if !send_all(fd, &output[..length]) {
                return false;
            }
            length = 0;
        }
        output[length..length + encoded_length]
            .copy_from_slice(&encoded[..encoded_length]);
        length += encoded_length;
        previous_cr = byte == b'\r';
    }
    send_all(fd, &output[..length])
}

fn send_decimal(fd: u64, mut value: u64) -> bool {
    let mut digits = [0u8; 20];
    let mut start = digits.len();
    if value == 0 {
        start -= 1;
        digits[start] = b'0';
    } else {
        while value != 0 {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    send_all(fd, &digits[start..])
}

fn command_equals(command: &[u8], expected: &[u8]) -> bool {
    command.len() == expected.len()
        && command
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

fn command_argument<'a>(command: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if command.len() <= prefix.len() || command[..prefix.len()] != prefix[..] {
        return None;
    }
    Some(&command[prefix.len()..])
}

fn path_str(bytes: &[u8]) -> Option<&str> {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end]).ok()
}

fn resolve_path(
    session: &Session,
    argument: &[u8],
    output: &mut [u8; path::PATH_CAPACITY],
) -> Option<usize> {
    path::resolve(&session.cwd[..session.cwd_length], argument, output)
}

fn list_directory(session: &Session, argument: &[u8]) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let Some(length) = resolve_path(session, argument, &mut resolved) else {
        let _ = send_all(session.fd, b"Path too long\r\n");
        return;
    };
    let Some(path) = path_str(&resolved[..length]) else {
        let _ = send_all(session.fd, b"Invalid path\r\n");
        return;
    };
    let output = list_buffer();
    let Some(length) = sdk::list_directory(path, output) else {
        let _ = send_all(session.fd, b"Could not list directory\r\n");
        return;
    };
    let _ = send_output(session.fd, &output[..length]);
}

fn read_file(session: &Session, argument: &[u8]) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let Some(length) = resolve_path(session, argument, &mut resolved) else {
        let _ = send_all(session.fd, b"Path too long\r\n");
        return;
    };
    let Some(path) = path_str(&resolved[..length]) else {
        let _ = send_all(session.fd, b"Invalid path\r\n");
        return;
    };
    let Some(length) = sdk::read_file(path, file_buffer()) else {
        let _ = send_all(session.fd, b"Could not read file\r\n");
        return;
    };
    let _ = send_output(session.fd, &file_buffer()[..length]);
}

fn change_directory(session: &mut Session, argument: &[u8]) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let Some(length) = resolve_path(session, argument, &mut resolved) else {
        let _ = send_all(session.fd, b"Path too long\r\n");
        return;
    };
    let Some(path) = path_str(&resolved[..length]) else {
        let _ = send_all(session.fd, b"Invalid path\r\n");
        return;
    };
    if !sdk::path_is_directory(path) {
        let _ = send_all(session.fd, b"Not a directory\r\n");
        return;
    }
    session.cwd[..=length].copy_from_slice(&resolved[..=length]);
    session.cwd_length = length;
}

fn print_working_directory(session: &Session) {
    let _ = send_all(session.fd, &session.cwd[..session.cwd_length]);
    let _ = send_all(session.fd, b"\r\n");
}

fn process_state_name(state: u64) -> &'static str {
    match state {
        sdk::PROCESS_READY => "ready",
        sdk::PROCESS_RUNNING => "running",
        sdk::PROCESS_BLOCKED => "blocked",
        sdk::PROCESS_EXITED => "exited",
        _ => "unknown",
    }
}

fn print_processes(session: &Session) {
    let mut snapshot = sdk::ProcessSnapshot::EMPTY;
    if !sdk::processes(&mut snapshot) {
        let _ = send_all(session.fd, b"Could not list processes\r\n");
        return;
    }
    for process in snapshot.processes.iter() {
        if process.id == 0 || process.state == sdk::PROCESS_EMPTY {
            continue;
        }
        let _ = send_all(session.fd, b"pid=");
        let _ = send_decimal(session.fd, process.id);
        let _ = send_all(session.fd, b" state=");
        let _ = send_all(session.fd, process_state_name(process.state).as_bytes());
        let _ = send_all(session.fd, b"\r\n");
    }
}

fn start_executable(session: &Session, command: &[u8]) -> Option<u32> {
    let mut parts = command.split(|byte| *byte == b' ');
    let executable = parts.next().unwrap_or(command);
    let mut argument_buffers = [[0u8; path::PATH_CAPACITY]; 4];
    let mut argument_lengths = [0usize; 4];
    let mut argument_count = 0usize;
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if argument_count == argument_buffers.len() || part.len() >= path::PATH_CAPACITY {
            let _ = send_all(session.fd, b"Too many arguments\r\n");
            return None;
        }
        argument_buffers[argument_count][..part.len()].copy_from_slice(part);
        argument_lengths[argument_count] = part.len();
        argument_count += 1;
    }
    let mut arguments = [""; 4];
    for index in 0..argument_count {
        arguments[index] = path_str(&argument_buffers[index][..argument_lengths[index]])?;
    }

    let mut resolved = [0u8; path::PATH_CAPACITY];
    let length = match path::resolve_executable(
        &session.cwd[..session.cwd_length],
        &session.search_path[..session.search_path_length],
        executable,
        &mut resolved,
        |candidate| path_str(candidate).map(sdk::file_exists).unwrap_or(false),
    ) {
        Some(length) => length,
        None => {
            let _ = send_all(session.fd, b"Executable not found\r\n");
            return None;
        }
    };
    let path = path_str(&resolved[..length])?;
    let pid = if argument_count == 0 {
        sdk::run(path)
    } else {
        sdk::run_with_args(path, &arguments[..argument_count])
    };
    if pid <= 0 || pid > u32::MAX as i64 {
        let _ = send_all(session.fd, b"Could not run executable\r\n");
        return None;
    }
    Some(pid as u32)
}

/// A process that a session is waiting for while others continue.
#[derive(Clone, Copy)]
struct Child {
    pid: u32,
    /// Started by this session rather than named in a `wait` command.
    foreground: bool,
}

fn has_ended(pid: u32) -> bool {
    let mut snapshot = sdk::ProcessSnapshot::EMPTY;
    !sdk::processes(&mut snapshot)
        || !snapshot
            .processes
            .iter()
            .any(|process| process.id == u64::from(pid) && process.state != sdk::PROCESS_EXITED)
}

fn run_executable(session: &mut Session, command: &[u8]) {
    session.child = start_executable(session, command).map(|pid| Child {
        pid,
        foreground: true,
    });
}

fn spawn_executable(session: &Session, command: &[u8]) {
    if let Some(pid) = start_executable(session, command) {
        let _ = send_all(session.fd, b"pid=");
        let _ = send_decimal(session.fd, u64::from(pid));
        let _ = send_all(session.fd, b"\r\n");
    }
}

fn parse_pid(argument: &[u8]) -> Option<u32> {
    if argument.is_empty() || argument.len() > 10 {
        return None;
    }
    let mut pid = 0u32;
    for byte in argument {
        if !byte.is_ascii_digit() {
            return None;
        }
        pid = pid
            .checked_mul(10)?
            .checked_add((byte - b'0') as u32)?;
    }
    if pid == 0 { None } else { Some(pid) }
}

fn wait_executable(session: &mut Session, argument: &[u8]) {
    let Some(pid) = parse_pid(argument) else {
        let _ = send_all(session.fd, b"Usage: wait <pid>\r\n");
        return;
    };
    if pid == sdk::getpid() {
        let _ = send_all(session.fd, b"Could not wait for process\r\n");
        return;
    }
    session.child = Some(Child {
        pid,
        foreground: false,
    });
}

fn handle_command(session: &mut Session, command: &[u8]) -> bool {
    if command.is_empty() {
        return false;
    }
    if command_equals(command, b"exit") {
        return true;
    }
    if command_equals(command, b"help") {
        let _ = send_all(
            session.fd,
            b"Commands: help, exit, ls [path], cat <path>, cd [path], pwd, ps, spawn <executable>, wait <pid>, [executable]\r\n",
        );
        return false;
    }
    if command_equals(command, b"pwd") {
        print_working_directory(session);
        return false;
    }
    if command_equals(command, b"ps") {
        print_processes(session);
        return false;
    }
    if command_equals(command, b"ls") {
        list_directory(session, b"");
        return false;
    }
    if let Some(argument) = command_argument(command, b"ls ") {
        list_directory(session, argument);
        return false;
    }
    if command_equals(command, b"cd") {
        change_directory(session, b"/");
        return false;
    }
    if let Some(argument) = command_argument(command, b"cd ") {
        change_directory(session, argument);
        return false;
    }
    if command_equals(command, b"cat") {
        let _ = send_all(session.fd, b"Usage: cat <path>\r\n");
        return false;
    }
    if let Some(argument) = command_argument(command, b"cat ") {
        read_file(session, argument);
        return false;
    }
    if let Some(argument) = command_argument(command, b"spawn ") {
        spawn_executable(session, argument);
        return false;
    }
    if let Some(argument) = command_argument(command, b"wait ") {
        wait_executable(session, argument);
        return false;
    }
    run_executable(session, command);
    false
}

struct Session {
    fd: u64,
    line: [u8; LINE_CAPACITY],
    line_length: usize,
    cwd: [u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: [u8; path::PATH_CAPACITY],
    search_path_length: usize,
    telnet_state: u8,
    skip_lf: bool,
    input: [u8; INPUT_CAPACITY],
    input_start: usize,
    input_end: usize,
    last_input: u64,
    child: Option<Child>,
    /// Made progress since the main loop last looked.
    busy: bool,
}

impl Session {
    fn new(fd: u64, now: u64) -> Self {
        let mut cwd = [0u8; path::PATH_CAPACITY];
        cwd[0] = b'/';
        let mut search_path = [0u8; path::PATH_CAPACITY];
        search_path[..DEFAULT_SEARCH_PATH.len()].copy_from_slice(DEFAULT_SEARCH_PATH);
        Self {
            fd,
            line: [0; LINE_CAPACITY],
            line_length: 0,
            cwd,
            cwd_length: 1,
            search_path,
            search_path_length: DEFAULT_SEARCH_PATH.len(),
            telnet_state: 0,
            skip_lf: false,
            input: [0; INPUT_CAPACITY],
            input_start: 0,
            input_end: 0,
            last_input: now,
            child: None,
            busy: false,
        }
    }

    fn prompt(&self) -> bool {
        send_all(self.fd, b"mantos> ")
    }

    fn finish_line(&mut self) -> bool {
        if !send_all(self.fd, b"\r\n") {
            return false;
        }
        let mut command = [0u8; LINE_CAPACITY];
        command[..self.line_length].copy_from_slice(&self.line[..self.line_length]);
        let length = self.line_length;
        self.line_length = 0;
        if handle_command(self, &command[..length]) {
            return false;
        }
        self.child.is_some() || self.prompt()
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self.skip_lf {
            self.skip_lf = false;
            if byte == b'\n' {
                return true;
            }
        }
        match self.telnet_state {
            1 => {
                if byte == IAC {
                    self.telnet_state = 0;
                } else if byte == SB {
                    self.telnet_state = 3;
                } else if byte == WILL || byte == WONT || byte == DO || byte == DONT {
                    self.telnet_state = 2;
                } else {
                    self.telnet_state = 0;
                }
                return true;
            }
            2 => {
                self.telnet_state = 0;
                return true;
            }
            3 => {
                if byte == IAC {
                    self.telnet_state = 4;
                }
                return true;
            }
            4 => {
                self.telnet_state = if byte == SE { 0 } else { 3 };
                return true;
            }
            _ => {}
        }
        if byte == IAC {
            self.telnet_state = 1;
            return true;
        }
        match byte {
            b'\r' => {
                self.skip_lf = true;
                if !self.finish_line() {
                    return false;
                }
            }
            b'\n' => {
                if !self.finish_line() {
                    return false;
                }
            }
            8 | 127 => {
                if self.line_length > 0 {
                    self.line_length -= 1;
                    let _ = send_all(self.fd, b"\x08 \x08");
                }
            }
            32..=126 => {
                if self.line_length < LINE_CAPACITY {
                    self.line[self.line_length] = byte;
                    self.line_length += 1;
                    let _ = send_all(self.fd, &[byte]);
                }
            }
            _ => {}
        }
        true
    }

    fn report(&self, child: Child) {
        let status = sdk::wait(child.pid);
        if status < 0 {
            let _ = send_all(self.fd, b"Could not wait for process\r\n");
        } else if !child.foreground {
            let _ = send_all(self.fd, b"exit status=");
            let _ = send_decimal(self.fd, status as u64);
            let _ = send_all(self.fd, b"\r\n");
        } else if status != 0 {
            let _ = send_all(self.fd, b"Executable exited with an error\r\n");
        }
    }

    /// Does whatever is possible without waiting for input or for a child.
    /// Returns `false` when the session is over.
    fn poll(&mut self, now: u64) -> bool {
        if let Some(child) = self.child {
            if !has_ended(child.pid) {
                // An empty read reports whether the client is still connected.
                return sdk::recv(self.fd, &mut []) == WOULD_BLOCK;
            }
            self.child = None;
            self.busy = true;
            self.report(child);
            self.last_input = now;
            if !self.prompt() {
                return false;
            }
        }
        if self.input_start == self.input_end {
            match sdk::recv(self.fd, &mut self.input) {
                received if received > 0 => {
                    self.input_start = 0;
                    self.input_end = received as usize;
                    self.busy = true;
                    self.last_input = now;
                }
                WOULD_BLOCK => return now.wrapping_sub(self.last_input) < IDLE_TICKS,
                _ => return false,
            }
        }
        // Input after a command that is still running stays queued.
        while self.child.is_none() && self.input_start < self.input_end {
            let byte = self.input[self.input_start];
            self.input_start += 1;
            if !self.consume(byte) {
                return false;
            }
        }
        true
    }

    fn end(self) {
        let _ = sdk::close(self.fd);
        if let Some(Child { pid, foreground: true }) = self.child {
            // A process that has already ended still needs to be reaped.
            if sdk::kill(pid) != 0 {
                let _ = sdk::wait(pid);
            }
        }
    }
}

fn negotiate(fd: u64) {
    let _ = send_all(
        fd,
        &[
            IAC,
            WILL,
            ECHO,
            IAC,
            WILL,
            SUPPRESS_GO_AHEAD,
            IAC,
            DO,
            SUPPRESS_GO_AHEAD,
        ],
    );
}

fn admit(sessions: &mut [Option<Session>], fd: u64, now: u64) {
    let Some(free) = sessions.iter_mut().find(|session| session.is_none()) else {
        let _ = send_all(fd, b"Too many sessions\r\n");
        let _ = sdk::close(fd);
        return;
    };
    let session = Session::new(fd, now);
    negotiate(fd);
    session.prompt();
    *free = Some(session);
}

fn open_listener() -> Option<u64> {
    loop {
        let fd = sdk::socket();
        if fd >= 0 {
            if sdk::bind(fd as u64, TELNET_PORT) == 0 && sdk::listen(fd as u64) == 0 {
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

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut announced = false;
    let mut sessions: [Option<Session>; MAX_SESSIONS] = [const { None }; MAX_SESSIONS];
    loop {
        let Some(listener) = open_listener() else {
            sdk::write_str("telnetd: cannot listen on port 23; it may already be in use\n");
            return 1;
        };
        if !announced {
            sdk::write_str("telnetd: listening on ");
            sdk::write_bytes(sdk::AddressText::new(sdk::network_info().ip).as_bytes());
            sdk::write_str(":23\n");
            announced = true;
        }
        loop {
            let now = sdk::ticks();
            let mut busy = false;
            match sdk::accept(listener) {
                fd if fd >= 0 => {
                    admit(&mut sessions, fd as u64, now);
                    busy = true;
                }
                WOULD_BLOCK => {}
                _ => break,
            }
            for slot in sessions.iter_mut() {
                if slot.as_mut().is_some_and(|session| !session.poll(now)) {
                    if let Some(session) = slot.take() {
                        session.end();
                    }
                }
            }
            for session in sessions.iter_mut().flatten() {
                busy |= core::mem::take(&mut session.busy);
            }
            // More input may be waiting after progress. Otherwise only timeouts
            // need attention without an event.
            if !busy {
                sdk::wait_event(100);
            }
        }
        let _ = sdk::close(listener);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_process_ids() {
        assert_eq!(parse_pid(b"12"), Some(12));
        assert_eq!(parse_pid(b"0"), None);
        assert_eq!(parse_pid(b"x"), None);
    }

    #[test]
    fn recognizes_command_arguments() {
        assert!(command_equals(b"help", b"help"));
        assert_eq!(command_argument(b"cat /hello.txt", b"cat "), Some(&b"/hello.txt"[..]));
    }
}
