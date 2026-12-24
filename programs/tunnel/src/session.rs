//! One SSH connection, from the name lookup until it breaks.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use mantos_sdk as sdk;
use sunset::ed25519_dalek::SigningKey;
use sunset::{
    ChanData, ChanHandle, CliEvent, DisconnectReason, Event, PubKey, Runner, SignKey,
};

use crate::config::Config;
use crate::report;

/// An SSH packet can be this large.
const PACKET_CAPACITY: usize = 36_000;
/// The largest piece the system takes or gives at once.
const IO_CAPACITY: usize = 2048;
/// As many as `sunset` has channels.
const LINKS: usize = 4;
const WOULD_BLOCK: i64 = -2;
/// The server must forward the port within a minute.
const SETUP_TICKS: u64 = 6_000;
/// Asks a silent server for an answer this often.
const PROBE_TICKS: u64 = 3_000;
/// Without any answer for this long, the connection is dead.
const DEAD_TICKS: u64 = 9_000;
/// After the server has ended its side, the local program may still answer.
const LINGER_TICKS: u64 = 500;
const LOOPBACK: &str = "127.0.0.1";

static mut INPUT: [u8; PACKET_CAPACITY] = [0; PACKET_CAPACITY];
static mut OUTPUT: [u8; PACKET_CAPACITY] = [0; PACKET_CAPACITY];
static mut RECEIVED: Buffer = Buffer::EMPTY;
static mut CONNECTIONS: [Option<Link>; LINKS] = [const { None }; LINKS];

/// Why a connection ended.
pub struct Failure {
    bytes: [u8; 120],
    length: usize,
}

impl Failure {
    fn new(text: &str) -> Self {
        let mut failure = Self { bytes: [0; 120], length: 0 };
        let _ = failure.write_str(text);
        failure
    }

    pub fn text(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

impl Write for Failure {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let part = &text.as_bytes()[..text.len().min(self.bytes.len() - self.length)];
        self.bytes[self.length..self.length + part.len()].copy_from_slice(part);
        self.length += part.len();
        Ok(())
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<sunset::Error> for Failure {
    fn from(error: sunset::Error) -> Self {
        if matches!(error, sunset::Error::NoAuthMethods) {
            return Self::new("the server does not accept the key; see: tunnel key");
        }
        let mut failure = Self::new("SSH: ");
        let _ = write!(failure, "{error}");
        failure
    }
}

pub struct Outcome {
    /// `Ok` if the user has stopped the program.
    pub result: Result<(), Failure>,
    /// The server has listened for us, so the settings are right.
    pub forwarded: bool,
}

struct Buffer {
    bytes: [u8; IO_CAPACITY],
    start: usize,
    end: usize,
}

impl Buffer {
    const EMPTY: Self = Self { bytes: [0; IO_CAPACITY], start: 0, end: 0 };

    fn is_empty(&self) -> bool {
        self.start == self.end
    }

    fn pending(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    fn filled(&mut self, length: usize) {
        (self.start, self.end) = (0, length);
    }
}

/// A connection that someone made on the server, and ours to the local port for it.
struct Link {
    channel: ChanHandle,
    fd: u64,
    connected: bool,
    to_local: Buffer,
    to_server: Buffer,
    /// When the server has ended its side and nothing has happened since.
    ended: Option<u64>,
}

impl Link {
    fn new(channel: ChanHandle, fd: u64) -> Self {
        Self {
            channel,
            fd,
            connected: false,
            to_local: Buffer::EMPTY,
            to_server: Buffer::EMPTY,
            ended: None,
        }
    }

    /// Moves what can be moved now. Returns whether something has moved, or `None`
    /// when the connection is over.
    fn poll(
        &mut self,
        runner: &mut Runner<'_, sunset::Client>,
        now: u64,
        ip: u32,
        port: u16,
    ) -> Option<bool> {
        let mut moved = false;
        if !self.connected {
            match sdk::connect(self.fd, ip, port) {
                sdk::CONNECT_CONNECTED => self.connected = true,
                sdk::CONNECT_WOULD_BLOCK => {
                    return (!runner.is_channel_closed(&self.channel)).then_some(false);
                }
                _ => {
                    report(&[b"nothing listens on the local port"]);
                    return None;
                }
            }
        }

        if self.to_local.is_empty() && self.ended.is_none() {
            match runner.read_channel(&self.channel, ChanData::Normal, &mut self.to_local.bytes) {
                Ok(0) => {}
                Ok(length) => self.to_local.filled(length),
                Err(_) => self.ended = Some(now),
            }
        }
        while !self.to_local.is_empty() {
            match sdk::send(self.fd, self.to_local.pending()) {
                sent if sent > 0 => {
                    self.to_local.start += sent as usize;
                    moved = true;
                }
                WOULD_BLOCK => break,
                _ => return None,
            }
        }

        // Only when everything is sent: then a closed connection loses nothing.
        if self.to_server.is_empty() {
            match sdk::recv(self.fd, &mut self.to_server.bytes) {
                length if length > 0 => self.to_server.filled(length as usize),
                WOULD_BLOCK => {}
                _ => return None,
            }
        }
        if !self.to_server.is_empty() {
            let pending = self.to_server.pending();
            match runner.write_channel(&self.channel, ChanData::Normal, pending) {
                Ok(0) => {}
                Ok(length) => {
                    self.to_server.start += length;
                    self.ended = self.ended.map(|_| now);
                    moved = true;
                }
                Err(_) => return None,
            }
        }

        let quiet = self.ended.is_some_and(|since| now.wrapping_sub(since) >= LINGER_TICKS);
        let over = (quiet || runner.is_channel_closed(&self.channel))
            && self.to_local.is_empty()
            && self.to_server.is_empty();
        (!over).then_some(moved)
    }

    fn end(self, runner: &mut Runner<'_, sunset::Client>) -> sunset::Result<()> {
        let _ = sdk::close(self.fd);
        runner.channel_done(self.channel)
    }
}

struct Session<'a> {
    runner: Runner<'a, sunset::Client>,
    fd: u64,
    received: &'a mut Buffer,
    links: &'a mut [Option<Link>; LINKS],
    offered_key: bool,
    authenticated: bool,
    requested: bool,
    forwarded: bool,
    started: u64,
    last_received: u64,
    last_probe: u64,
}

impl Session<'_> {
    fn send_output(&mut self) -> Result<bool, Failure> {
        let mut moved = false;
        loop {
            let output = self.runner.output_buf();
            if output.is_empty() {
                return Ok(moved);
            }
            let length = output.len().min(IO_CAPACITY);
            match sdk::send(self.fd, &output[..length]) {
                sent if sent > 0 => self.runner.consume_output(sent as usize),
                WOULD_BLOCK => return Ok(moved),
                _ => return Err("the connection was lost".into()),
            }
            moved = true;
        }
    }

    fn receive_input(&mut self, now: u64) -> Result<bool, Failure> {
        if self.received.is_empty() {
            match sdk::recv(self.fd, &mut self.received.bytes) {
                length if length > 0 => {
                    self.received.filled(length as usize);
                    self.last_received = now;
                }
                WOULD_BLOCK => {}
                _ => return Err("the server closed the connection".into()),
            }
        }
        if self.received.is_empty() {
            return Ok(false);
        }
        let used = self.runner.input(self.received.pending())?;
        self.received.start += used;
        Ok(used > 0)
    }

    fn handle_events(&mut self, config: &Config, seed: &[u8; 32]) -> Result<bool, Failure> {
        let mut handled = false;
        loop {
            match self.runner.progress()? {
                Event::None => break,
                Event::Cli(event) => match event {
                    CliEvent::Hostkey(check) => {
                        let known = matches!(
                            check.hostkey()?,
                            PubKey::Ed25519(key) if config.accepts_host(&key.key.0)
                        );
                        if !known {
                            return Err("the server has another host key than in tunnel.yml".into());
                        }
                        check.accept()?;
                    }
                    CliEvent::Username(request) => request.username(config.user)?,
                    CliEvent::Password(request) => request.skip()?,
                    CliEvent::Pubkey(request) => {
                        // Asked again, the key was not accepted.
                        if core::mem::replace(&mut self.offered_key, true) {
                            request.skip()?;
                        } else {
                            let key = SigningKey::from_bytes(seed);
                            request.pubkey(SignKey::Ed25519(key))?;
                        }
                    }
                    CliEvent::AgentSign(request) => request.skip()?,
                    CliEvent::Authenticated => self.authenticated = true,
                    CliEvent::RemoteForward { success, .. } => {
                        if !success {
                            return Err("the server refuses to listen on the remote port".into());
                        }
                        self.forwarded = true;
                        report(&[b"connected; the server listens on its loopback address"]);
                    }
                    CliEvent::ForwardedTcpip(connection) => {
                        // Without a free place it is not accepted, which refuses it.
                        if let Some(free) = self.links.iter_mut().find(|link| link.is_none()) {
                            let fd = sdk::socket();
                            if fd >= 0 {
                                *free = Some(Link::new(connection.accept()?, fd as u64));
                            }
                        }
                    }
                    CliEvent::Disconnected(_) => {
                        return Err("the server has ended the connection".into());
                    }
                    CliEvent::Defunct => return Err("the SSH connection is over".into()),
                    CliEvent::Banner(_)
                    | CliEvent::SessionOpened(_)
                    | CliEvent::SessionExit(_)
                    | CliEvent::PollAgain => {}
                },
                Event::Serv(_) | Event::Progressed => {}
            }
            handled = true;
        }
        if self.authenticated && !self.requested {
            match self.runner.remote_forward(LOOPBACK, config.remote_port) {
                Ok(()) => (self.requested, handled) = (true, true),
                // Not possible during a key exchange; try again later.
                Err(sunset::Error::BusySend { .. } | sunset::Error::NoRoom { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(handled)
    }

    fn move_links(&mut self, now: u64, config: &Config) -> Result<bool, Failure> {
        let ip = sdk::network_info().ip;
        let mut moved = false;
        for place in self.links.iter_mut() {
            let Some(link) = place else {
                continue;
            };
            match link.poll(&mut self.runner, now, ip, config.local_port) {
                Some(progress) => moved |= progress,
                None => {
                    if let Some(link) = place.take() {
                        link.end(&mut self.runner)?;
                    }
                    moved = true;
                }
            }
        }
        Ok(moved)
    }

    /// Notices a server that does not answer. `sunset` has no keepalive of its own, but
    /// a server has to answer the request to cancel a forwarding, even one that does
    /// not exist.
    fn watch(&mut self, now: u64) -> Result<(), Failure> {
        if !self.forwarded {
            if now.wrapping_sub(self.started) >= SETUP_TICKS {
                return Err("the server did not answer in time".into());
            }
            return Ok(());
        }
        if self.received.is_empty() && now.wrapping_sub(self.last_received) >= DEAD_TICKS {
            return Err("the server has stopped answering".into());
        }
        if now.wrapping_sub(self.last_probe) >= PROBE_TICKS {
            self.last_probe = now;
            let _ = self.runner.cancel_remote_forward(LOOPBACK, 1);
        }
        Ok(())
    }

    fn serve(&mut self, config: &Config, seed: &[u8; 32]) -> Result<(), Failure> {
        loop {
            if sdk::interrupted() {
                let reason = DisconnectReason::SSH_DISCONNECT_BY_APPLICATION;
                let _ = self.runner.disconnect(reason, "stopped");
                let _ = self.send_output();
                return Ok(());
            }
            let now = sdk::ticks();
            let mut moved = self.send_output()?;
            moved |= self.receive_input(now)?;
            moved |= self.handle_events(config, seed)?;
            moved |= self.move_links(now, config)?;
            self.watch(now)?;
            if !moved {
                sdk::wait_event(100);
            }
        }
    }
}

/// Connects to the server. Returns `None` if the user stops waiting.
fn dial(config: &Config) -> Result<Option<u64>, Failure> {
    let ip = sdk::dns::resolve(config.server).map_err(|error| Failure::new(error.message()))?;
    let fd = sdk::socket();
    if fd < 0 {
        return Err("the network is not ready".into());
    }
    let fd = fd as u64;
    loop {
        let message = match sdk::connect(fd, ip, config.port) {
            sdk::CONNECT_CONNECTED => return Ok(Some(fd)),
            sdk::CONNECT_WOULD_BLOCK if !sdk::interrupted() => {
                sdk::wait_event(10);
                continue;
            }
            sdk::CONNECT_WOULD_BLOCK => {
                let _ = sdk::close(fd);
                return Ok(None);
            }
            sdk::CONNECT_REFUSED => "the server refused the connection",
            sdk::CONNECT_TIMEOUT => "the server did not answer",
            sdk::CONNECT_NO_ROUTE => "there is no route to the server",
            _ => "cannot connect to the server",
        };
        let _ = sdk::close(fd);
        return Err(message.into());
    }
}

/// Keeps one connection until it breaks or the user stops it.
pub fn run(config: &Config, seed: &[u8; 32]) -> Outcome {
    let fd = match dial(config) {
        Ok(Some(fd)) => fd,
        Ok(None) => return Outcome { result: Ok(()), forwarded: false },
        Err(failure) => return Outcome { result: Err(failure), forwarded: false },
    };
    // Only one connection exists at a time, and the program has one thread.
    let (input, output, received, links) = unsafe {
        (
            &mut *addr_of_mut!(INPUT),
            &mut *addr_of_mut!(OUTPUT),
            &mut *addr_of_mut!(RECEIVED),
            &mut *addr_of_mut!(CONNECTIONS),
        )
    };
    received.filled(0);
    let now = sdk::ticks();
    let mut session = Session {
        runner: Runner::new_client(input, output),
        fd,
        received,
        links,
        offered_key: false,
        authenticated: false,
        requested: false,
        forwarded: false,
        started: now,
        last_received: now,
        last_probe: now,
    };
    let result = session.serve(config, seed);
    for place in session.links.iter_mut() {
        if let Some(link) = place.take() {
            let _ = sdk::close(link.fd);
        }
    }
    let _ = sdk::close(fd);
    Outcome { result, forwarded: session.forwarded }
}
