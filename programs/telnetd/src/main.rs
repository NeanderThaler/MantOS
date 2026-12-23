//! A telnet server. Each authenticated client gets a terminal with its own `msh`.
//!
//! Password authentication is required; telnet does not encrypt the connection.
#![no_std]
#![cfg_attr(not(test), no_main)]

use mantos_sdk as sdk;

mod keys;
mod login;

use keys::{Decoder, Event, Key, Keymap, Scancodes};
use login::{State, Visitor};
use sdk::password::Login;

const TELNET_PORT: u16 = 23;
const WOULD_BLOCK: i64 = -2;
const TERMINAL_FULL: i64 = -3;
/// Leaves terminals for the desktop, which has four at most.
const MAX_SESSIONS: usize = 2;
/// Sessions without input and output are closed after 10 minutes.
const IDLE_TICKS: u64 = 60_000;
const MAX_VISITORS: usize = 4;
const INPUT_CAPACITY: usize = 512;
const READ_CAPACITY: usize = 1024;
const ERASE: &[u8] = b"\x08 \x08";
/// Each byte of a program becomes at most as many bytes as erasing needs.
const OUTPUT_CAPACITY: usize = READ_CAPACITY * ERASE.len();
const IAC: u8 = 255;
/// The server echoes, nobody waits for a turn, and the client reports the size
/// of its window: WILL ECHO, WILL and DO SUPPRESS-GO-AHEAD, DO NAWS.
const NEGOTIATION: [u8; 12] = [IAC, 251, 1, IAC, 251, 3, IAC, 253, 3, IAC, 253, 31];

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("telnetd panic\n");
    sdk::exit(1)
}

/// Bytes on their way to the client.
struct Output {
    bytes: [u8; OUTPUT_CAPACITY],
    sent: usize,
    length: usize,
}

impl Output {
    fn new(bytes: &[u8]) -> Self {
        let mut output = Self {
            bytes: [0; OUTPUT_CAPACITY],
            sent: 0,
            length: bytes.len(),
        };
        output.bytes[..bytes.len()].copy_from_slice(bytes);
        output
    }

    fn is_empty(&self) -> bool {
        self.sent == self.length
    }

    fn append(&mut self, bytes: &[u8]) {
        self.bytes[self.length..self.length + bytes.len()].copy_from_slice(bytes);
        self.length += bytes.len();
    }

    /// Replaces everything by the output of a program, as telnet needs it.
    fn encode(&mut self, text: &[u8]) {
        (self.sent, self.length) = (0, 0);
        for &byte in text {
            match byte {
                b'\n' => self.append(b"\r\n"),
                0x08 => self.append(ERASE),
                IAC => self.append(&[IAC, IAC]),
                byte => self.append(&[byte]),
            }
        }
    }

    /// Sends as much as possible now. Returns `false` if the client is gone.
    fn send(&mut self, fd: u64) -> bool {
        while !self.is_empty() {
            let rest = &self.bytes[self.sent..self.length];
            match sdk::send(fd, &rest[..rest.len().min(2048)]) {
                sent if sent > 0 => self.sent += sent as usize,
                WOULD_BLOCK => return true,
                _ => return false,
            }
        }
        true
    }
}

/// Bytes from the client that are not used yet.
struct Input {
    bytes: [u8; INPUT_CAPACITY],
    start: usize,
    end: usize,
}

impl Input {
    const fn new() -> Self {
        Self { bytes: [0; INPUT_CAPACITY], start: 0, end: 0 }
    }

    /// Returns the next event, nothing if the client is silent, or an error if it is gone.
    fn next(&mut self, fd: u64, decoder: &mut Decoder) -> Result<Option<Event>, ()> {
        loop {
            while self.start < self.end {
                let byte = self.bytes[self.start];
                self.start += 1;
                if let Some(event) = decoder.push(byte) {
                    return Ok(Some(event));
                }
            }
            if let Some(event) = decoder.finish() {
                return Ok(Some(event));
            }
            match sdk::recv(fd, &mut self.bytes) {
                received if received > 0 => (self.start, self.end) = (0, received as usize),
                WOULD_BLOCK => return Ok(None),
                _ => return Err(()),
            }
        }
    }
}

fn has_ended(pid: u32) -> bool {
    match sdk::find_process(u64::from(pid)) {
        Some(process) => process.state == sdk::PROCESS_EXITED,
        None => true,
    }
}

struct Session {
    fd: u64,
    terminal: u64,
    shell: u32,
    decoder: Decoder,
    keymap: Keymap,
    input: Input,
    /// Scancodes that did not fit into the terminal yet.
    keys: Option<(Scancodes, usize)>,
    output: Output,
    last_active: u64,
}

impl Session {
    /// Starts a shell for a client with the password. Returns `None` if there is no
    /// space for it.
    fn start(visitor: Visitor, now: u64) -> Option<Self> {
        let id = sdk::terminal_create();
        let name = match id {
            1 => "1",
            2 => "2",
            3 => "3",
            4 => "4",
            _ => return None,
        };
        let terminal = id as u64;
        let shell = sdk::run_with_args("/bin/msh", &[name]);
        if shell <= 0 {
            let _ = sdk::terminal_close(terminal);
            return None;
        }
        if let Some((columns, rows)) = visitor.size {
            let _ = sdk::terminal_resize(terminal, columns.into(), rows.into());
        }
        Some(Self {
            fd: visitor.fd,
            terminal,
            shell: shell as u32,
            decoder: visitor.decoder,
            keymap: Keymap::new(sdk::translate),
            input: visitor.input,
            keys: None,
            output: Output::new(&[]),
            last_active: now,
        })
    }

    fn end(self) {
        let _ = sdk::kill(self.shell);
        let _ = sdk::wait(self.shell);
        let _ = sdk::terminal_close(self.terminal);
        let _ = sdk::close(self.fd);
    }

    /// Does whatever is possible without waiting. Returns `false` when the
    /// session is over.
    fn poll(&mut self, now: u64) -> bool {
        // Ask first: a shell that has ended writes nothing more.
        let ended = has_ended(self.shell);
        if !self.move_output(now) || !self.move_input(now) {
            return false;
        }
        !(ended && self.output.is_empty()) && now.wrapping_sub(self.last_active) < IDLE_TICKS
    }

    fn move_output(&mut self, now: u64) -> bool {
        let mut text = [0; READ_CAPACITY];
        loop {
            if !self.output.send(self.fd) {
                return false;
            }
            if !self.output.is_empty() {
                return true;
            }
            let length = sdk::terminal_recv(self.terminal, &mut text);
            if length <= 0 {
                return length == 0;
            }
            self.output.encode(&text[..length as usize]);
            self.last_active = now;
        }
    }

    fn move_input(&mut self, now: u64) -> bool {
        while self.send_keys() {
            match self.input.next(self.fd, &mut self.decoder) {
                Ok(Some(event)) => {
                    self.last_active = now;
                    self.handle(event);
                }
                Ok(None) => return true,
                Err(()) => return false,
            }
        }
        true
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Size(columns, rows) => {
                let _ = sdk::terminal_resize(self.terminal, columns.into(), rows.into());
            }
            // Ctrl+C ends the running program. The shell sees it if there is none.
            Event::Key(Key::Control('c')) if sdk::terminal_interrupt(self.terminal) == 0 => {}
            Event::Key(key) => self.keys = self.keymap.scancodes(key).map(|codes| (codes, 0)),
        }
    }

    /// Returns `false` if the terminal is full. It reports when it has space.
    fn send_keys(&mut self) -> bool {
        if let Some((codes, sent)) = &mut self.keys {
            for &code in &codes.as_bytes()[*sent..] {
                if sdk::terminal_send(self.terminal, code) == TERMINAL_FULL {
                    return false;
                }
                *sent += 1;
            }
        }
        self.keys = None;
        true
    }
}

fn refuse(fd: u64, message: &[u8]) {
    let _ = sdk::send(fd, message);
    let _ = sdk::close(fd);
}

/// Asks clients for the password, and gives those a shell that know it. Returns whether
/// something has changed.
fn serve_visitors(
    visitors: &mut [Option<Visitor>],
    sessions: &mut [Option<Session>],
    login: &mut Login,
    now: u64,
) -> bool {
    let mut changed = false;
    for place in visitors {
        let Some(visitor) = place else {
            continue;
        };
        let fd = visitor.fd;
        match visitor.poll(now, login) {
            State::Waiting => continue,
            State::Closed => {
                let _ = sdk::close(fd);
                *place = None;
            }
            State::Accepted => {
                let visitor = place.take();
                match sessions.iter_mut().find(|session| session.is_none()) {
                    None => refuse(fd, b"Too many sessions\r\n"),
                    Some(free) => {
                        *free = visitor.and_then(|visitor| Session::start(visitor, now));
                        if free.is_none() {
                            refuse(fd, b"Could not start a shell\r\n");
                        }
                    }
                }
            }
        }
        changed = true;
    }
    changed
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
        sdk::wait_event_kind(10, sdk::EVENT_NETWORK | sdk::EVENT_KEY | sdk::EVENT_PROCESS);
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    if let Err(error) = sdk::password::load() {
        sdk::write_str("telnetd: ");
        sdk::write_str(error.message());
        sdk::write_str("\n");
        return 1;
    }
    let mut announced = false;
    let mut sessions: [Option<Session>; MAX_SESSIONS] = [const { None }; MAX_SESSIONS];
    // Clients without the password do not take a place from those that have it.
    let mut visitors: [Option<Visitor>; MAX_VISITORS] = [const { None }; MAX_VISITORS];
    let mut login = Login::new();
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
                    match visitors.iter_mut().find(|visitor| visitor.is_none()) {
                        Some(free) => *free = Some(Visitor::new(fd as u64, now)),
                        None => refuse(fd as u64, b"Too many clients\r\n"),
                    }
                    busy = true;
                }
                WOULD_BLOCK => {}
                _ => break,
            }
            for place in &mut sessions {
                if place.as_mut().is_some_and(|session| !session.poll(now)) {
                    if let Some(session) = place.take() {
                        session.end();
                    }
                }
            }
            busy |= serve_visitors(&mut visitors, &mut sessions, &mut login, now);
            // Another client may be waiting after one was accepted. Otherwise only
            // timeouts need attention without an event.
            if !busy {
                sdk::wait_event_kind(100, sdk::EVENT_NETWORK | sdk::EVENT_KEY | sdk::EVENT_PROCESS);
            }
        }
        let _ = sdk::close(listener);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_encoded_for_telnet() {
        let mut output = Output::new(b"");
        output.encode(b"a\nb\x08\xff");
        assert_eq!(output.bytes[..output.length], *b"a\r\nb\x08 \x08\xff\xff");
        output.encode(&[0x08; READ_CAPACITY]);
        assert_eq!(output.length, OUTPUT_CAPACITY);
        assert!(!output.is_empty());
    }
}
