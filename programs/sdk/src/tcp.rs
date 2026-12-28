//! Blocking convenience for a nonblocking TCP connection.

pub use crate::{CONNECT_CONNECTED, CONNECT_NO_ROUTE, CONNECT_REFUSED, CONNECT_TIMEOUT,
    CONNECT_WOULD_BLOCK};
use crate::{close, connect, dns, socket, ticks, wait_event_kind, EVENT_NETWORK};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectError {
    Dns(dns::DnsError),
    Socket,
    Invalid,
    Refused,
    Timeout,
    NoRoute,
}

impl ConnectError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Dns(error) => error.message(),
            Self::Socket => "no TCP socket is available",
            Self::Invalid => "invalid TCP connection",
            Self::Refused => "connection refused",
            Self::Timeout => "connection timed out",
            Self::NoRoute => "no route or network address",
        }
    }
}

impl From<dns::DnsError> for ConnectError {
    fn from(error: dns::DnsError) -> Self {
        Self::Dns(error)
    }
}

/// Resolves `host`, opens a socket and waits for the connection to be established.
pub fn open(host: &str, port: u16) -> Result<u64, ConnectError> {
    if port == 0 {
        return Err(ConnectError::Invalid);
    }
    if let Some(literal) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return open6(literal.parse().map_err(|_| ConnectError::Invalid)?, port);
    }
    let ip = dns::resolve(host)?;
    open_with(|fd| connect(fd, ip, port))
}

/// Open a TCP connection to a numeric on-link IPv6 destination.
pub fn open6(ip: core::net::Ipv6Addr, port: u16) -> Result<u64, ConnectError> {
    if port == 0 {
        return Err(ConnectError::Invalid);
    }
    open_with(|fd| crate::connect6(fd, ip, port))
}

fn open_with(poll: impl Fn(u64) -> i64) -> Result<u64, ConnectError> {
    let fd = socket();
    if fd < 0 {
        return Err(ConnectError::Socket);
    }
    let result = (|| {
        let start = ticks();
        loop {
            match poll(fd as u64) {
                CONNECT_CONNECTED => return Ok(fd as u64),
                CONNECT_WOULD_BLOCK => {
                    if ticks().wrapping_sub(start) >= 1200 {
                        return Err(ConnectError::Timeout);
                    }
                    wait_event_kind(10, EVENT_NETWORK);
                }
                CONNECT_REFUSED => return Err(ConnectError::Refused),
                CONNECT_TIMEOUT => return Err(ConnectError::Timeout),
                CONNECT_NO_ROUTE => return Err(ConnectError::NoRoute),
                _ => return Err(ConnectError::Invalid),
            }
        }
    })();
    if result.is_err() {
        close(fd as u64);
    }
    result
}
