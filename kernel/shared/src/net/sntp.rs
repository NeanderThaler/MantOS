//! Allocation-free SNTP client and the small DNS exchange it needs.

use super::dns;
use super::stack::Link;

pub const SERVER_PORT: u16 = 123;
pub const DNS_PORT: u16 = 53;
pub const PACKET_CAPACITY: usize = 512;
const NTP_EPOCH: i64 = 2_208_988_800;
const DAY_TICKS: u64 = 86_400 * 100;
const MAX_NAME: usize = 255;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeServer {
    bytes: [u8; MAX_NAME],
    length: usize,
}

impl TimeServer {
    pub const fn pool() -> Self {
        const POOL: &[u8; 12] = b"pool.ntp.org";
        let mut bytes = [0; MAX_NAME];
        let mut index = 0;
        while index < POOL.len() {
            bytes[index] = POOL[index];
            index += 1;
        }
        Self { bytes, length: POOL.len() }
    }

    pub fn default() -> Self {
        Self::pool()
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text == "none" {
            return Some(Self { bytes: [0; MAX_NAME], length: 0 });
        }
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_NAME || !dns::valid_name(text) {
            return None;
        }
        let mut result = Self { bytes: [0; MAX_NAME], length: bytes.len() };
        result.bytes[..bytes.len()].copy_from_slice(bytes);
        Some(result)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    pub fn numeric_address(&self) -> Option<u32> {
        let address = dns::parse_ipv4(self.as_str())?;
        let first = address >> 24;
        (address != 0 && first != 127 && first < 224).then_some(address)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Idle,
    Dns,
    Ntp,
    Ready,
}

#[derive(Clone, Copy)]
pub struct Outbound<'a> {
    pub destination_ip: u32,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Received {
    Ignored,
    Address(u32),
    Date(u64),
    Error,
}

/// One internal UDP endpoint, bound to port 123 for both DNS and SNTP.
pub struct TimeClient {
    server: Option<TimeServer>,
    link_up: bool,
    state: State,
    dns_server: u32,
    ntp_server: u32,
    query: [u8; PACKET_CAPACITY],
    query_len: usize,
    request: [u8; 48],
    token: u64,
    pending: bool,
    unsent: bool,
    last_send: u64,
    next_attempt: u64,
    next_refresh: u64,
    failures: u8,
}

impl TimeClient {
    pub const fn new() -> Self {
        Self {
            server: None,
            link_up: false,
            state: State::Idle,
            dns_server: 0,
            ntp_server: 0,
            query: [0; PACKET_CAPACITY],
            query_len: 0,
            request: [0; 48],
            token: 0,
            pending: false,
            unsent: false,
            last_send: 0,
            next_attempt: 0,
            next_refresh: 0,
            failures: 0,
        }
    }

    pub const fn enabled(&self) -> bool {
        match self.server {
            Some(server) => server.length != 0,
            None => false,
        }
    }

    pub fn configure(&mut self, server: Option<TimeServer>, link_up: bool, now: u64) {
        self.server = server;
        self.link_up = link_up;
        self.state = State::Idle;
        self.pending = false;
        self.unsent = false;
        self.failures = 0;
        self.next_attempt = now;
        self.next_refresh = 0;
    }

    pub fn set_link(&mut self, up: bool, now: u64) {
        if self.link_up == up {
            return;
        }
        self.link_up = up;
        self.state = State::Idle;
        self.pending = false;
        self.unsent = false;
        self.next_attempt = now;
    }

    fn delay(failures: u8) -> u64 {
        100u64.checked_shl(u32::from(failures.min(6))).unwrap_or(u64::MAX)
    }

    fn start(&mut self, now: u64, id: Option<u16>, token: u64) {
        let Some(server) = self.server else {
            self.next_attempt = now + DAY_TICKS;
            return;
        };
        if server.length == 0 {
            self.next_attempt = now + DAY_TICKS;
            return;
        }
        self.token = token;
        if let Some(address) = server.numeric_address() {
            self.begin_ntp(address, now);
            return;
        }
        let Some(id) = id else {
            self.failures = self.failures.saturating_add(1);
            self.next_attempt = now + Self::delay(self.failures);
            return;
        };
        if self.dns_server == 0 {
            self.failures = self.failures.saturating_add(1);
            self.next_attempt = now + Self::delay(self.failures);
            return;
        }
        let Ok(length) = dns::build_query(server.as_str(), id, &mut self.query) else {
            self.failures = self.failures.saturating_add(1);
            self.next_attempt = now + Self::delay(self.failures);
            return;
        };
        self.query_len = length;
        self.state = State::Dns;
        self.pending = true;
        self.unsent = true;
        self.last_send = now;
    }

    fn begin_ntp(&mut self, address: u32, now: u64) {
        self.ntp_server = address;
        self.request.fill(0);
        self.request[0] = 0x23; // NTP version 4, client mode.
        self.request[40..48].copy_from_slice(&self.token.to_be_bytes());
        self.state = State::Ntp;
        self.pending = true;
        self.unsent = true;
        self.last_send = now;
    }

    pub fn needs_request(&self, now: u64, link: Link) -> bool {
        if !self.enabled() || link != Link::Up {
            return false;
        }
        match self.state {
            State::Idle => now >= self.next_attempt,
            State::Ready => now >= self.next_refresh,
            State::Dns | State::Ntp => false,
        }
    }

    pub fn poll(&mut self, now: u64, dns_server: u32, link: Link, id: Option<u16>, token: u64) {
        self.dns_server = dns_server;
        if !self.enabled() || link != Link::Up {
            return;
        }
        if self.state == State::Ready {
            if now >= self.next_refresh {
                self.state = State::Idle;
                self.next_attempt = now;
            } else {
                return;
            }
        }
        if self.state == State::Idle {
            if now < self.next_attempt {
                return;
            }
            self.start(now, id, token);
            return;
        }
        if self.pending && now.wrapping_sub(self.last_send) >= Self::delay(self.failures) {
            self.failures = self.failures.saturating_add(1);
            self.state = State::Idle;
            self.pending = false;
            self.unsent = false;
            self.next_attempt = now + Self::delay(self.failures);
        }
    }

    pub fn outbound(&self) -> Option<Outbound<'_>> {
        if !self.pending || !self.unsent {
            return None;
        }
        match self.state {
            State::Dns => Some(Outbound {
                destination_ip: self.dns_server,
                destination_port: DNS_PORT,
                payload: &self.query[..self.query_len],
            }),
            State::Ntp => Some(Outbound {
                destination_ip: self.ntp_server,
                destination_port: SERVER_PORT,
                payload: &self.request,
            }),
            _ => None,
        }
    }

    pub fn sent(&mut self) {
        self.unsent = false;
    }

    pub fn receive(
        &mut self,
        source_ip: u32,
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
        now: u64,
    ) -> Received {
        if destination_port != SERVER_PORT || !self.pending {
            return Received::Ignored;
        }
        match self.state {
            State::Dns => {
                if source_ip != self.dns_server || source_port != DNS_PORT {
                    return Received::Ignored;
                }
                let mut addresses = [0u32; 1];
                match dns::parse_answer(payload, &self.query[..self.query_len], &mut addresses) {
                    Ok(1) => {
                        let address = addresses[0];
                        self.pending = false;
                        self.begin_ntp(address, now);
                        Received::Ignored
                    }
                    Ok(_) => Received::Error,
                    Err(_) => Received::Ignored,
                }
            }
            State::Ntp => {
                if source_ip != self.ntp_server || source_port != SERVER_PORT || payload.len() < 48 {
                    return Received::Ignored;
                }
                if payload[0] & 7 != 4 || payload[1] == 0 || payload[24..32] != self.token.to_be_bytes() {
                    return Received::Ignored;
                }
                let ntp_seconds = u64::from(u32::from_be_bytes([
                    payload[40], payload[41], payload[42], payload[43],
                ]));
                if ntp_seconds < NTP_EPOCH as u64 {
                    return Received::Error;
                }
                let seconds = ntp_seconds - NTP_EPOCH as u64;
                self.pending = false;
                self.state = State::Ready;
                self.failures = 0;
                self.next_refresh = now.saturating_add(DAY_TICKS);
                Received::Date(seconds)
            }
            _ => Received::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> TimeServer {
        TimeServer::parse("10.0.2.2").unwrap()
    }

    fn request(token: u64) -> [u8; 48] {
        let mut client = TimeClient::new();
        client.configure(Some(server()), true, 0);
        client.poll(0, 0, Link::Up, Some(1), token);
        let outbound = client.outbound().unwrap();
        let mut packet = [0; 48];
        packet.copy_from_slice(outbound.payload);
        packet
    }

    #[test]
    fn errors_back_off_without_losing_the_request() {
        let mut client = TimeClient::new();
        client.configure(Some(server()), true, 0);
        client.poll(0, 0, Link::Up, Some(1), 7);
        assert!(client.outbound().is_some());
        client.sent();
        assert!(client.outbound().is_none());
        client.poll(99, 0, Link::Up, Some(2), 8);
        assert!(client.outbound().is_none());
        client.poll(100, 0, Link::Up, Some(3), 9);
        client.poll(299, 0, Link::Up, Some(4), 10);
        assert!(client.outbound().is_none());
        client.poll(300, 0, Link::Up, Some(5), 11);
        assert!(client.outbound().is_some());
    }

    #[test]
    fn sntp_checks_mode_stratum_origin_and_sender() {
        let token = 0x0102_0304_0506_0708;
        let packet = request(token);
        let mut client = TimeClient::new();
        client.configure(Some(server()), true, 0);
        client.poll(0, 0, Link::Up, Some(1), token);
        let mut answer = [0; 48];
        answer[0] = 0x24;
        answer[1] = 2;
        answer[24..32].copy_from_slice(&token.to_be_bytes());
        answer[40..44].copy_from_slice(&(NTP_EPOCH as u32 + 1_800_000_000).to_be_bytes());
        client.sent();
        assert!(client.outbound().is_none());
        assert_eq!(client.receive(0x0a00_0202, 123, 123, &answer, 100), Received::Date(1_800_000_000));
        let mut wrong = answer;
        wrong[24] ^= 1;
        assert_eq!(client.receive(0x0a00_0202, 123, 123, &wrong, 100), Received::Ignored);
        assert_eq!(packet[0], 0x23);
    }
}
