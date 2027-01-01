//! Allocation-free DHCP client state machine.
//!
//! Times are ticks at 100 ticks per second. The caller supplies link events and
//! received UDP datagrams, and transmits the payload returned by `outbound` or
//! `take_outbound`. DHCP uses UDP port 68 to port 67; the caller remains
//! responsible for Ethernet and IP/UDP headers and checksums.

pub const TICK_RATE: u64 = 100;
pub const SERVER_PORT: u16 = 67;
pub const CLIENT_PORT: u16 = 68;
pub const BROADCAST_IP: u32 = u32::MAX;

const FIXED_LEN: usize = 236;
const COOKIE_LEN: usize = 240;
const MAX_OUTBOUND: usize = 300;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
const DEFAULT_LEASE: u32 = 3600;
/// Requests without an answer before the client looks for a server again.
const MAX_REQUESTS: u8 = 4;
const PARAMETER_REQUEST: [u8; 6] = [1, 3, 6, 51, 58, 59];

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Off,
    Discovering,
    Requesting,
    Bound,
    Renewing,
    Rebinding,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    pub ip: u32,
    pub netmask: u32,
    pub gateway: u32,
    /// First DNS server, or zero when none was supplied.
    pub dns: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Datagram<'a> {
    pub source_ip: u32,
    pub source_port: u16,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Outbound<'a> {
    pub source_ip: u32,
    pub destination_ip: u32,
    pub source_port: u16,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct DhcpClient {
    mac: [u8; 6],
    unicast_reply: bool,
    state: State,
    link_up: bool,
    xid: u32,
    sequence: u64,
    attempts: u8,
    last_send: u64,
    lease_start: u64,
    ip: u32,
    netmask: u32,
    gateway: u32,
    dns: u32,
    server_id: u32,
    lease_seconds: u32,
    lease_ticks: u64,
    t1_ticks: u64,
    t2_ticks: u64,
    packet: [u8; MAX_OUTBOUND],
    packet_len: usize,
    pending: bool,
    send_source_ip: u32,
    send_destination_ip: u32,
}

const _: () = assert!(core::mem::size_of::<DhcpClient>() < 16 * 1024);

impl DhcpClient {
    pub const fn new(mac: [u8; 6]) -> Self {
        Self {
            mac,
            unicast_reply: false,
            state: State::Off,
            link_up: false,
            xid: 0,
            sequence: 0,
            attempts: 0,
            last_send: 0,
            lease_start: 0,
            ip: 0,
            netmask: 0,
            gateway: 0,
            dns: 0,
            server_id: 0,
            lease_seconds: 0,
            lease_ticks: 0,
            t1_ticks: 0,
            t2_ticks: 0,
            packet: [0; MAX_OUTBOUND],
            packet_len: 0,
            pending: false,
            send_source_ip: 0,
            send_destination_ip: 0,
        }
    }

    /// Allow the server to unicast its reply before the lease is configured.
    pub const fn with_unicast_replies(mut self) -> Self {
        self.unicast_reply = true;
        self
    }

    pub const fn state(&self) -> State {
        self.state
    }

    pub const fn is_link_up(&self) -> bool {
        self.link_up
    }

    /// The active address configuration, or `None` while not bound.
    pub fn config(&self) -> Option<Config> {
        match self.state {
            State::Bound | State::Renewing | State::Rebinding => Some(Config {
                ip: self.ip,
                netmask: self.netmask,
                gateway: self.gateway,
                dns: self.dns,
            }),
            _ => None,
        }
    }

    pub fn lease_seconds(&self) -> Option<u32> {
        self.config().map(|_| self.lease_seconds)
    }

    /// The server selected by the current offer or lease.
    pub fn server(&self) -> Option<u32> {
        matches!(
            self.state,
            State::Requesting | State::Bound | State::Renewing | State::Rebinding
        )
        .then_some(self.server_id)
    }

    /// Changes link state. Going up starts discovery; going down forgets the
    /// lease and suppresses all pending output.
    pub fn set_link(&mut self, up: bool, tick: u64) {
        if up == self.link_up {
            return;
        }
        self.link_up = up;
        if up {
            self.start_discovery(tick);
        } else {
            self.state = State::Off;
            self.clear_lease();
            self.pending = false;
        }
    }

    /// Receives one UDP payload. Ports other than 67 -> 68 are ignored here as
    /// well as by the network stack.
    pub fn receive(
        &mut self,
        source_ip: u32,
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
        tick: u64,
    ) {
        self.receive_datagram(
            Datagram {
                source_ip,
                source_port,
                destination_port,
                payload,
            },
            tick,
        );
    }

    pub fn receive_datagram(&mut self, datagram: Datagram<'_>, tick: u64) {
        if !self.link_up
            || datagram.source_port != SERVER_PORT
            || datagram.destination_port != CLIENT_PORT
        {
            return;
        }
        let Some(reply) = parse_reply(datagram.payload, self.xid, self.mac) else {
            return;
        };
        if matches!(self.state, State::Requesting | State::Renewing)
            && reply.server_id != self.server_id
        {
            return;
        }
        match (self.state, reply.kind) {
            (State::Discovering, 2) => self.accept_offer(&reply, tick),
            (State::Requesting | State::Renewing | State::Rebinding, 5) => {
                self.accept_ack(&reply, tick);
            }
            (State::Requesting, 6) => {
                self.start_discovery(tick);
                // Wait before the first message: a server that offers and then
                // refuses would otherwise keep the network busy.
                self.pending = false;
            }
            (State::Renewing | State::Rebinding, 6) => self.start_discovery(tick),
            _ => {}
        }
    }

    /// Advances timers. Call at 100 Hz, or with the current tick on any later
    /// poll; large time jumps are handled without absolute deadline arithmetic.
    pub fn tick(&mut self, tick: u64) {
        if !self.link_up {
            return;
        }
        match self.state {
            State::Off => {}
            State::Discovering | State::Requesting => self.retransmit(tick),
            State::Bound | State::Renewing | State::Rebinding => self.lease_tick(tick),
        }
    }

    /// Borrows the next message without consuming it. Call `sent` after the
    /// caller has queued it, or use `take_outbound` to consume it directly.
    pub fn outbound(&self) -> Option<Outbound<'_>> {
        if !self.pending {
            return None;
        }
        Some(Outbound {
            source_ip: self.send_source_ip,
            destination_ip: self.send_destination_ip,
            source_port: CLIENT_PORT,
            destination_port: SERVER_PORT,
            payload: &self.packet[..self.packet_len],
        })
    }

    pub fn take_outbound(&mut self) -> Option<Outbound<'_>> {
        if !self.pending {
            return None;
        }
        self.pending = false;
        Some(Outbound {
            source_ip: self.send_source_ip,
            destination_ip: self.send_destination_ip,
            source_port: CLIENT_PORT,
            destination_port: SERVER_PORT,
            payload: &self.packet[..self.packet_len],
        })
    }

    pub fn sent(&mut self) {
        self.pending = false;
    }

    fn clear_lease(&mut self) {
        self.ip = 0;
        self.netmask = 0;
        self.gateway = 0;
        self.dns = 0;
        self.server_id = 0;
        self.lease_seconds = 0;
        self.lease_ticks = 0;
        self.t1_ticks = 0;
        self.t2_ticks = 0;
    }

    fn start_discovery(&mut self, tick: u64) {
        self.state = State::Discovering;
        self.clear_lease();
        self.attempts = 0;
        self.next_xid(tick);
        self.send_current(tick);
    }

    fn start_request(&mut self, tick: u64) {
        self.state = State::Requesting;
        self.attempts = 0;
        self.send_current(tick);
    }

    fn enter_renewing(&mut self, tick: u64) {
        self.state = State::Renewing;
        self.attempts = 0;
        self.next_xid(tick);
        self.send_current(tick);
    }

    fn enter_rebinding(&mut self, tick: u64) {
        self.state = State::Rebinding;
        self.attempts = 0;
        self.next_xid(tick);
        self.send_current(tick);
    }

    fn next_xid(&mut self, tick: u64) {
        self.sequence = self.sequence.saturating_add(1);
        let mac_word = u32::from(self.mac[0]) << 24
            | u32::from(self.mac[1]) << 16
            | u32::from(self.mac[2]) << 8
            | u32::from(self.mac[3]);
        let time_low = tick as u32;
        let time_high = (tick >> 32) as u32;
        let sequence_low = self.sequence as u32;
        let sequence_high = (self.sequence >> 32) as u32;
        let mut value = mac_word
            ^ time_low.rotate_left(17)
            ^ time_high.rotate_left(31)
            ^ sequence_low.rotate_left(9)
            ^ sequence_high.rotate_left(23)
            ^ self.xid.rotate_left(11);
        if value == self.xid {
            value ^= 0x9e37_79b9;
        }
        self.xid = value;
    }

    fn send_current(&mut self, tick: u64) {
        if !self.link_up || self.state == State::Off {
            return;
        }
        let (source_ip, destination_ip) = match self.state {
            State::Discovering => (0, BROADCAST_IP),
            State::Requesting => (0, BROADCAST_IP),
            State::Renewing => (self.ip, self.server_id),
            State::Rebinding => (self.ip, BROADCAST_IP),
            State::Off | State::Bound => return,
        };
        if self.encode_current().is_none() {
            return;
        }
        self.send_source_ip = source_ip;
        self.send_destination_ip = destination_ip;
        self.last_send = tick;
        self.attempts = self.attempts.saturating_add(1);
        self.pending = true;
    }

    fn encode_current(&mut self) -> Option<()> {
        let mac = self.mac;
        let xid = self.xid;
        let state = self.state;
        let ip = self.ip;
        let requested_ip = if state == State::Requesting {
            self.ip
        } else {
            0
        };
        let server_id = if state == State::Requesting {
            self.server_id
        } else {
            0
        };
        let ciaddr = if matches!(state, State::Renewing | State::Rebinding) {
            ip
        } else {
            0
        };
        let message_type = if state == State::Discovering { 1 } else { 3 };
        let buffer = self.packet.get_mut(..MAX_OUTBOUND)?;
        buffer[..COOKIE_LEN].fill(0);
        buffer[0] = 1; // BOOTREQUEST
        buffer[1] = 1; // Ethernet
        buffer[2] = 6;
        put32(buffer, 4, xid)?;
        put16(buffer, 10, if self.unicast_reply { 0 } else { 0x8000 })?;
        put32(buffer, 12, ciaddr)?;
        buffer[28..34].copy_from_slice(&mac);
        buffer[COOKIE_LEN - 4..COOKIE_LEN].copy_from_slice(&COOKIE);
        let mut length = COOKIE_LEN;
        write_option(buffer, &mut length, 53, &[message_type])?;
        if state == State::Requesting {
            write_option(buffer, &mut length, 50, &requested_ip.to_be_bytes())?;
            write_option(buffer, &mut length, 54, &server_id.to_be_bytes())?;
        }
        write_option(buffer, &mut length, 55, &PARAMETER_REQUEST)?;
        let mut client_id = [0u8; 7];
        client_id[0] = 1;
        client_id[1..].copy_from_slice(&mac);
        write_option(buffer, &mut length, 61, &client_id)?;
        while length < MAX_OUTBOUND - 1 {
            buffer[length] = 0; // PAD, before END.
            length += 1;
        }
        if length >= MAX_OUTBOUND {
            return None;
        }
        buffer[length] = 255;
        length += 1;
        self.packet_len = length;
        Some(())
    }

    fn retransmit(&mut self, tick: u64) {
        if self.pending {
            return;
        }
        if self.attempts == 0 {
            self.send_current(tick);
            return;
        }
        let index = self.attempts.saturating_sub(1);
        let base = match index {
            0 => 4 * TICK_RATE,
            1 => 8 * TICK_RATE,
            2 => 16 * TICK_RATE,
            3 => 32 * TICK_RATE,
            _ => 64 * TICK_RATE,
        };
        let delay = base.saturating_add(self.jitter());
        if elapsed(tick, self.last_send) >= delay {
            if self.state == State::Requesting && self.attempts >= MAX_REQUESTS {
                self.start_discovery(tick);
            } else {
                self.send_current(tick);
            }
        }
    }

    fn jitter(&self) -> u64 {
        let time_low = self.last_send as u32;
        let time_high = (self.last_send >> 32) as u32;
        let mac_word = u32::from(self.mac[4]) << 24
            | u32::from(self.mac[5]) << 16
            | u32::from(self.xid) & 0xffff;
        (time_low.rotate_left(7) ^ time_high.rotate_left(19) ^ mac_word) as u64 % 100
    }

    fn lease_tick(&mut self, tick: u64) {
        if self.lease_seconds == u32::MAX && self.t1_ticks == u64::MAX && self.t2_ticks == u64::MAX
        {
            return;
        }
        let since_lease = elapsed(tick, self.lease_start);
        if self.lease_seconds != u32::MAX && since_lease >= self.lease_ticks {
            self.start_discovery(tick);
            return;
        }
        match self.state {
            State::Bound => {
                if since_lease >= self.t2_ticks {
                    self.enter_rebinding(tick);
                } else if since_lease >= self.t1_ticks {
                    self.enter_renewing(tick);
                }
            }
            State::Renewing => {
                if since_lease >= self.t2_ticks {
                    self.enter_rebinding(tick);
                } else {
                    self.retransmit(tick);
                }
            }
            State::Rebinding => self.retransmit(tick),
            _ => {}
        }
    }

    fn accept_offer(&mut self, reply: &Reply, tick: u64) {
        if !valid_address(reply.yiaddr) {
            return;
        }
        let mask = if reply.subnet_present {
            reply.subnet
        } else {
            classful_mask(reply.yiaddr)
        };
        if mask_prefix(mask).is_none() || !valid_host(reply.yiaddr, mask) {
            return;
        }
        let lease = if reply.lease_present {
            if reply.lease == 0 {
                return;
            }
            reply.lease
        } else {
            DEFAULT_LEASE
        };
        let (t1, t2) = make_timers(lease, reply.t1, reply.t2);
        self.ip = reply.yiaddr;
        self.netmask = mask;
        self.gateway = gateway(reply.router, reply.router_present, self.ip, mask);
        self.dns = if reply.dns_present && valid_address(reply.dns) {
            reply.dns
        } else {
            0
        };
        self.server_id = reply.server_id;
        self.lease_seconds = lease;
        self.lease_ticks = seconds_to_ticks(lease);
        self.t1_ticks = t1;
        self.t2_ticks = t2;
        self.start_request(tick);
    }

    fn accept_ack(&mut self, reply: &Reply, tick: u64) {
        if reply.yiaddr != self.ip
            || (self.state != State::Rebinding && reply.server_id != self.server_id)
        {
            return;
        }
        let mask = if reply.subnet_present {
            reply.subnet
        } else {
            self.netmask
        };
        if mask_prefix(mask).is_none()
            || !valid_host(reply.yiaddr, mask)
            || !reply.lease_present
            || reply.lease == 0
        {
            return;
        }
        let (t1, t2) = make_timers(reply.lease, reply.t1, reply.t2);
        self.netmask = mask;
        self.gateway = gateway(reply.router, reply.router_present, self.ip, mask);
        if reply.dns_present {
            self.dns = if valid_address(reply.dns) {
                reply.dns
            } else {
                0
            };
        }
        self.server_id = reply.server_id;
        self.lease_seconds = reply.lease;
        self.lease_ticks = seconds_to_ticks(reply.lease);
        self.t1_ticks = t1;
        self.t2_ticks = t2;
        self.state = State::Bound;
        self.lease_start = self.last_send;
        self.last_send = tick;
        self.attempts = 0;
        self.pending = false;
    }
}

fn put16(buffer: &mut [u8], offset: usize, value: u16) -> Option<()> {
    let end = offset.checked_add(2)?;
    buffer
        .get_mut(offset..end)?
        .copy_from_slice(&value.to_be_bytes());
    Some(())
}

fn put32(buffer: &mut [u8], offset: usize, value: u32) -> Option<()> {
    let end = offset.checked_add(4)?;
    buffer
        .get_mut(offset..end)?
        .copy_from_slice(&value.to_be_bytes());
    Some(())
}

fn write_option(buffer: &mut [u8], length: &mut usize, code: u8, value: &[u8]) -> Option<()> {
    let header_end = length.checked_add(2)?;
    let end = header_end.checked_add(value.len())?;
    let output = buffer.get_mut(..end)?;
    output[*length] = code;
    output[*length + 1] = value.len().try_into().ok()?;
    output[header_end..end].copy_from_slice(value);
    *length = end;
    Some(())
}

fn read32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn valid_address(address: u32) -> bool {
    if address == 0 || address == BROADCAST_IP {
        return false;
    }
    let first = (address >> 24) as u8;
    first != 0 && first != 127 && first < 224
}

fn valid_host(address: u32, mask: u32) -> bool {
    valid_address(address) && address & mask != address && (address | !mask) != BROADCAST_IP
}

fn inside_subnet(address: u32, ip: u32, mask: u32) -> bool {
    address & mask == ip & mask
}

fn gateway(candidate: u32, present: bool, ip: u32, mask: u32) -> u32 {
    if present
        && valid_host(candidate, mask)
        && candidate != ip
        && inside_subnet(candidate, ip, mask)
    {
        candidate
    } else {
        0
    }
}

fn mask_prefix(mask: u32) -> Option<u32> {
    let prefix = mask.leading_ones();
    if !(1..=30).contains(&prefix) {
        return None;
    }
    let expected = u32::MAX.checked_shl(32 - prefix)?;
    (mask == expected).then_some(prefix)
}

fn classful_mask(ip: u32) -> u32 {
    let first = (ip >> 24) as u8;
    let prefix = if first < 128 {
        8
    } else if first < 192 {
        16
    } else {
        24
    };
    u32::MAX << (32 - prefix)
}

fn seconds_to_ticks(seconds: u32) -> u64 {
    u64::from(seconds).saturating_mul(TICK_RATE)
}

/// When to renew a lease, and when to ask any server. Times of the server that make
/// no sense are replaced by the usual ones.
fn make_timers(lease: u32, t1: Option<u32>, t2: Option<u32>) -> (u64, u64) {
    if lease == u32::MAX {
        return (u64::MAX, u64::MAX);
    }
    let lease_ticks = seconds_to_ticks(lease);
    let defaults = (lease_ticks / 2, lease_ticks * 7 / 8);
    let times = (
        t1.map_or(defaults.0, seconds_to_ticks),
        t2.map_or(defaults.1, seconds_to_ticks),
    );
    if 0 < times.0 && times.0 < times.1 && times.1 < lease_ticks {
        times
    } else {
        defaults
    }
}

/// Elapsed time on a wrapping u64 tick clock, without overflowing at either end.
fn elapsed(now: u64, then: u64) -> u64 {
    now.checked_sub(then).unwrap_or_else(|| {
        u64::MAX
            .saturating_sub(then)
            .saturating_add(now)
            .saturating_add(1)
    })
}

#[derive(Clone, Copy)]
struct Reply {
    kind: u8,
    yiaddr: u32,
    server_id: u32,
    subnet: u32,
    subnet_present: bool,
    router: u32,
    router_present: bool,
    dns: u32,
    dns_present: bool,
    lease: u32,
    lease_present: bool,
    t1: Option<u32>,
    t2: Option<u32>,
}

impl Reply {
    const fn empty() -> Self {
        Self {
            kind: 0,
            yiaddr: 0,
            server_id: 0,
            subnet: 0,
            subnet_present: false,
            router: 0,
            router_present: false,
            dns: 0,
            dns_present: false,
            lease: 0,
            lease_present: false,
            t1: None,
            t2: None,
        }
    }
}

const SEEN_TYPE: u32 = 1 << 0;
const SEEN_SERVER: u32 = 1 << 1;
const SEEN_REQUESTED: u32 = 1 << 2;
const SEEN_SUBNET: u32 = 1 << 3;
const SEEN_ROUTER: u32 = 1 << 4;
const SEEN_DNS: u32 = 1 << 5;
const SEEN_LEASE: u32 = 1 << 6;
const SEEN_T1: u32 = 1 << 7;
const SEEN_T2: u32 = 1 << 8;
const SEEN_OVERLOAD: u32 = 1 << 9;

fn mark(seen: &mut u32, bit: u32) -> Option<()> {
    if *seen & bit != 0 {
        return None;
    }
    *seen |= bit;
    Some(())
}

fn parse_reply(packet: &[u8], expected_xid: u32, mac: [u8; 6]) -> Option<Reply> {
    if packet.len() < COOKIE_LEN
        || packet[0] != 2
        || packet[1] != 1
        || packet[2] != 6
        || read32(packet, 4) != expected_xid
        || packet[FIXED_LEN..COOKIE_LEN] != COOKIE
    {
        return None;
    }
    let mut expected_chaddr = [0u8; 16];
    expected_chaddr[..6].copy_from_slice(&mac);
    if packet[28..44] != expected_chaddr {
        return None;
    }

    let mut reply = Reply::empty();
    reply.yiaddr = read32(packet, 16);
    if reply.yiaddr != 0 && !valid_address(reply.yiaddr) {
        return None;
    }
    let mut seen = 0u32;
    let mut offset = COOKIE_LEN;
    let mut ended = false;
    while offset < packet.len() {
        let code = packet[offset];
        offset += 1;
        if code == 0 {
            continue;
        }
        if code == 255 {
            ended = true;
            break;
        }
        let length = usize::from(*packet.get(offset)?);
        offset += 1;
        let end = offset.checked_add(length)?;
        let value = packet.get(offset..end)?;
        offset = end;
        match code {
            53 => {
                mark(&mut seen, SEEN_TYPE)?;
                if value.len() != 1 || !matches!(value[0], 2 | 5 | 6) {
                    return None;
                }
                reply.kind = value[0];
            }
            54 => {
                mark(&mut seen, SEEN_SERVER)?;
                if value.len() != 4 {
                    return None;
                }
                reply.server_id = read32(value, 0);
                if !valid_address(reply.server_id) {
                    return None;
                }
            }
            50 => {
                mark(&mut seen, SEEN_REQUESTED)?;
                if value.len() != 4
                    || !valid_address(read32(value, 0))
                    || read32(value, 0) != reply.yiaddr
                {
                    return None;
                }
            }
            1 => {
                mark(&mut seen, SEEN_SUBNET)?;
                if value.len() != 4 {
                    return None;
                }
                reply.subnet = read32(value, 0);
                if mask_prefix(reply.subnet).is_none() {
                    return None;
                }
                reply.subnet_present = true;
            }
            3 => {
                if value.len() < 4 || value.len() % 4 != 0 {
                    return None;
                }
                if seen & SEEN_ROUTER == 0 {
                    reply.router = read32(value, 0);
                    reply.router_present = true;
                    seen |= SEEN_ROUTER;
                }
            }
            6 => {
                if value.len() < 4 || value.len() % 4 != 0 {
                    return None;
                }
                if seen & SEEN_DNS == 0 {
                    reply.dns = read32(value, 0);
                    reply.dns_present = true;
                    seen |= SEEN_DNS;
                }
            }
            51 => {
                mark(&mut seen, SEEN_LEASE)?;
                if value.len() != 4 {
                    return None;
                }
                reply.lease = read32(value, 0);
                reply.lease_present = true;
            }
            58 => {
                mark(&mut seen, SEEN_T1)?;
                if value.len() != 4 {
                    return None;
                }
                reply.t1 = Some(read32(value, 0));
            }
            59 => {
                mark(&mut seen, SEEN_T2)?;
                if value.len() != 4 {
                    return None;
                }
                reply.t2 = Some(read32(value, 0));
            }
            52 => {
                // Option overload only describes sname/file. Those fields are
                // deliberately not interpreted; the ordinary options continue.
                mark(&mut seen, SEEN_OVERLOAD)?;
                if value.len() != 1 || !matches!(value[0], 1 | 2 | 3) {
                    return None;
                }
            }
            _ => {}
        }
    }
    if !ended || seen & (SEEN_TYPE | SEEN_SERVER) != SEEN_TYPE | SEEN_SERVER {
        return None;
    }
    Some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const SERVER: u32 = 0xc0a8_0101;
    const OTHER_SERVER: u32 = 0xc0a8_0102;
    const IP: u32 = 0xc0a8_010a;
    const DNS: u32 = 0xc0a8_0135;

    fn client_at(tick: u64) -> DhcpClient {
        let mut client = DhcpClient::new(MAC);
        client.set_link(true, tick);
        client
    }

    #[test]
    fn unicast_reply_preference_keeps_discover_and_request_broadcast() {
        assert_eq!(&client_at(0).outbound().unwrap().payload[10..12], &[0x80, 0]);
        let mut client = DhcpClient::new(MAC).with_unicast_replies();
        client.set_link(true, 0);
        let discover = client.take_outbound().unwrap();
        assert_eq!(discover.destination_ip, BROADCAST_IP);
        assert_eq!(&discover.payload[10..12], &[0, 0]);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 1);
        assert_eq!(client.state(), State::Requesting);
        let request = client.outbound().unwrap();
        assert_eq!(request.destination_ip, BROADCAST_IP);
        assert_eq!(&request.payload[10..12], &[0, 0]);
    }

    fn option(output: &mut [u8], at: &mut usize, code: u8, value: &[u8]) {
        output[*at] = code;
        output[*at + 1] = value.len() as u8;
        output[*at + 2..*at + 2 + value.len()].copy_from_slice(value);
        *at += value.len() + 2;
    }

    fn reply(client: &DhcpClient, kind: u8, ip: u32, server: u32) -> ([u8; 512], usize) {
        let mut packet = [0u8; 512];
        packet[0] = 2;
        packet[1] = 1;
        packet[2] = 6;
        packet[4..8].copy_from_slice(&client.xid.to_be_bytes());
        packet[16..20].copy_from_slice(&ip.to_be_bytes());
        packet[28..34].copy_from_slice(&MAC);
        packet[236..240].copy_from_slice(&COOKIE);
        let mut at = COOKIE_LEN;
        option(&mut packet, &mut at, 53, &[kind]);
        option(&mut packet, &mut at, 54, &server.to_be_bytes());
        if ip != 0 {
            option(&mut packet, &mut at, 50, &ip.to_be_bytes());
        }
        option(&mut packet, &mut at, 1, &0xffff_ff00u32.to_be_bytes());
        option(&mut packet, &mut at, 3, &SERVER.to_be_bytes());
        option(&mut packet, &mut at, 6, &DNS.to_be_bytes());
        option(&mut packet, &mut at, 51, &100u32.to_be_bytes());
        option(&mut packet, &mut at, 58, &50u32.to_be_bytes());
        option(&mut packet, &mut at, 59, &80u32.to_be_bytes());
        option(&mut packet, &mut at, 52, &[1]);
        packet[at] = 255;
        at += 1;
        (packet, at)
    }

    fn deliver(client: &mut DhcpClient, packet: &[u8], length: usize, tick: u64) {
        client.receive(SERVER, SERVER_PORT, CLIENT_PORT, &packet[..length], tick);
    }

    fn append_option(packet: &mut [u8], length: &mut usize, code: u8, value: &[u8]) {
        let mut at = COOKIE_LEN;
        while packet[at] != 255 {
            at += 2 + usize::from(packet[at + 1]);
        }
        let inserted = value.len() + 2;
        packet.copy_within(at..*length, at + inserted);
        option(packet, &mut at, code, value);
        *length += inserted;
    }

    fn remove_option(packet: &mut [u8], length: &mut usize, wanted: u8) {
        let mut at = COOKIE_LEN;
        while at < *length {
            if packet[at] == 255 {
                break;
            }
            if packet[at] == 0 {
                at += 1;
                continue;
            }
            let size = usize::from(packet[at + 1]) + 2;
            if packet[at] == wanted {
                packet.copy_within(at + size..*length, at);
                *length -= size;
                return;
            }
            at += size;
        }
        panic!("missing test option");
    }

    fn has_option(packet: &[u8], wanted: u8) -> bool {
        let mut at = COOKIE_LEN;
        while at < packet.len() {
            let code = packet[at];
            at += 1;
            if code == 255 {
                return false;
            }
            if code == 0 {
                continue;
            }
            let length = usize::from(packet[at]);
            at += 1;
            if code == wanted {
                return true;
            }
            at += length;
        }
        false
    }

    #[test]
    fn whole_exchange_and_request_options() {
        let mut client = client_at(0);
        assert_eq!(client.state(), State::Discovering);
        let discover = client.outbound().unwrap();
        assert_eq!(
            (discover.source_ip, discover.destination_ip),
            (0, BROADCAST_IP)
        );
        assert_eq!(discover.payload[0], 1);
        assert!(has_option(discover.payload, 55));
        assert!(has_option(discover.payload, 61));
        client.sent();
        let xid = client.xid;

        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 100);
        assert_eq!(client.state(), State::Requesting);
        assert_eq!(client.xid, xid);
        let request = client.take_outbound().unwrap();
        assert_eq!(request.destination_ip, BROADCAST_IP);
        assert!(has_option(request.payload, 50));
        assert!(has_option(request.payload, 54));
        assert!(has_option(request.payload, 61));

        let (ack, length) = reply(&client, 5, IP, SERVER);
        deliver(&mut client, &ack, length, 200);
        assert_eq!(client.state(), State::Bound);
        assert_eq!(
            client.config(),
            Some(Config {
                ip: IP,
                netmask: 0xffff_ff00,
                gateway: SERVER,
                dns: DNS
            })
        );
        assert_eq!(client.lease_seconds(), Some(100));
        assert!(client.outbound().is_none());
    }

    #[test]
    fn selecting_request_and_its_retransmissions_reuse_the_offer_xid() {
        let mut client = client_at(0);
        let discover_xid = client.xid;
        client.take_outbound().unwrap();
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        assert_eq!(client.xid, discover_xid);
        let request = client.take_outbound().unwrap();
        assert_eq!(read32(request.payload, 4), discover_xid);

        client.tick(1_000);
        let retransmission = client.take_outbound().unwrap();
        assert_eq!(read32(retransmission.payload, 4), discover_xid);
        assert_eq!(client.xid, discover_xid);

        let (nak, length) = reply(&client, 6, 0, SERVER);
        deliver(&mut client, &nak, length, 1_100);
        assert_eq!(client.state(), State::Discovering);
        assert_ne!(client.xid, discover_xid);
    }

    #[test]
    fn loss_retransmits_the_same_transaction() {
        let mut client = client_at(0);
        let first = client.xid;
        client.take_outbound().unwrap();
        client.tick(1_000);
        assert_eq!(client.xid, first);
        client.take_outbound().unwrap();
        client.tick(3_000);
        assert_eq!(client.xid, first);
        client.take_outbound().unwrap();
        client.tick(6_000);
        client.take_outbound().unwrap();
        assert_eq!(client.xid, first);
        assert_ne!(client.state(), State::Off);
    }

    #[test]
    fn nak_restarts_discovery() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();
        let (nak, length) = reply(&client, 6, 0, SERVER);
        deliver(&mut client, &nak, length, 20);
        assert_eq!(client.state(), State::Discovering);
        assert_eq!(client.config(), None);
        assert!(client.outbound().is_none(), "no answer at once");
        client.tick(20 + 5 * TICK_RATE);
        assert_eq!(client.outbound().unwrap().payload[0], 1);
    }

    #[test]
    fn a_silent_server_is_given_up() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        let mut requests = 0;
        for tick in (10..100 * TICK_RATE).step_by(100) {
            client.tick(tick);
            if client.state() != State::Requesting {
                break;
            }
            requests += usize::from(client.take_outbound().is_some());
        }
        assert_eq!((client.state(), requests), (State::Discovering, 4));
        assert_eq!(client.outbound().unwrap().destination_ip, BROADCAST_IP);
    }

    #[test]
    fn senseless_renewal_times_are_replaced() {
        for (t1, t2) in [(0, 80), (80, 50), (50, 200), (60, 60), (u32::MAX, u32::MAX)] {
            assert_eq!(make_timers(100, Some(t1), Some(t2)), (5_000, 8_750), "{t1} {t2}");
        }
        assert_eq!(make_timers(100, Some(20), Some(30)), (2_000, 3_000));
        assert_eq!(make_timers(1, None, None), (50, 87));
    }

    #[test]
    fn renew_rebind_and_expiry_follow_lease_timers() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();
        let (ack, length) = reply(&client, 5, IP, SERVER);
        deliver(&mut client, &ack, length, 20);
        client.tick(5_010);
        assert_eq!(client.state(), State::Renewing);
        assert!(has_option(client.outbound().unwrap().payload, 53));
        client.tick(8_010);
        assert_eq!(client.state(), State::Rebinding);
        client.tick(10_010);
        assert_eq!(client.state(), State::Discovering);
        assert_eq!(client.config(), None);
    }

    #[test]
    fn link_down_forgets_and_up_restarts() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();
        let (ack, length) = reply(&client, 5, IP, SERVER);
        deliver(&mut client, &ack, length, 20);
        client.set_link(false, 30);
        assert_eq!(client.state(), State::Off);
        assert_eq!(client.config(), None);
        assert!(client.outbound().is_none());
        client.set_link(true, 40);
        assert_eq!(client.state(), State::Discovering);
        assert!(client.outbound().is_some());
    }

    #[test]
    fn relayed_replies_can_use_a_different_udp_source() {
        let relay = 0xc0a8_0201;
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        client.receive(relay, SERVER_PORT, CLIENT_PORT, &offer[..length], 10);
        assert_eq!(client.state(), State::Requesting);
        client.take_outbound().unwrap();

        let (ack, length) = reply(&client, 5, IP, SERVER);
        client.receive(relay, SERVER_PORT, CLIENT_PORT, &ack[..length], 20);
        assert_eq!(client.state(), State::Bound);
        assert_eq!(client.server(), Some(SERVER));
    }

    #[test]
    fn repeated_router_and_dns_lists_keep_the_first_entry() {
        let mut client = client_at(0);
        let (mut offer, mut length) = reply(&client, 2, IP, SERVER);
        append_option(&mut offer, &mut length, 3, &OTHER_SERVER.to_be_bytes());
        append_option(&mut offer, &mut length, 6, &OTHER_SERVER.to_be_bytes());
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();

        let (mut ack, mut length) = reply(&client, 5, IP, SERVER);
        append_option(&mut ack, &mut length, 3, &OTHER_SERVER.to_be_bytes());
        append_option(&mut ack, &mut length, 6, &OTHER_SERVER.to_be_bytes());
        deliver(&mut client, &ack, length, 20);
        assert_eq!(client.state(), State::Bound);
        assert_eq!(
            client.config(),
            Some(Config {
                ip: IP,
                netmask: 0xffff_ff00,
                gateway: SERVER,
                dns: DNS,
            })
        );
    }

    #[test]
    fn two_servers_cannot_mix_identifiers() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, OTHER_SERVER);
        client.receive(OTHER_SERVER, SERVER_PORT, CLIENT_PORT, &offer[..length], 10);
        assert_eq!(client.outbound().unwrap().destination_ip, BROADCAST_IP);
        client.take_outbound().unwrap();
        let (wrong_ack, length) = reply(&client, 5, IP, SERVER);
        deliver(&mut client, &wrong_ack, length, 20);
        assert_eq!(client.state(), State::Requesting);
        let (ack, length) = reply(&client, 5, IP, OTHER_SERVER);
        client.receive(OTHER_SERVER, SERVER_PORT, CLIENT_PORT, &ack[..length], 30);
        assert_eq!(client.state(), State::Bound);
    }

    #[test]
    fn rebinding_accepts_an_ack_from_another_server() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();
        let (ack, length) = reply(&client, 5, IP, SERVER);
        deliver(&mut client, &ack, length, 20);
        client.tick(8_020);
        assert_eq!(client.state(), State::Rebinding);
        let request = client.take_outbound().unwrap();
        assert_eq!(request.destination_ip, BROADCAST_IP);

        let (ack, length) = reply(&client, 5, IP, OTHER_SERVER);
        client.receive(
            OTHER_SERVER,
            SERVER_PORT,
            CLIENT_PORT,
            &ack[..length],
            8_030,
        );
        assert_eq!(client.state(), State::Bound);
        client.tick(13_020);
        assert_eq!(client.state(), State::Renewing);
        assert_eq!(client.outbound().unwrap().destination_ip, OTHER_SERVER);
    }

    #[test]
    fn bad_udp_ports_and_wrong_state_replies_are_ignored() {
        let mut client = client_at(0);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        client.receive(SERVER, 68, CLIENT_PORT, &offer[..length], 10);
        client.receive(SERVER, SERVER_PORT, 67, &offer[..length], 10);
        assert_eq!(client.state(), State::Discovering);
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();
        let (offer2, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer2, length, 20);
        assert_eq!(client.state(), State::Requesting);
    }

    #[test]
    fn truncation_and_byte_flips_never_panic() {
        let mut base = client_at(0);
        let (packet, length) = reply(&base, 2, IP, SERVER);
        for end in 0..length {
            let mut client = client_at(0);
            client.receive(SERVER, SERVER_PORT, CLIENT_PORT, &packet[..end], 1);
        }
        for index in 0..length {
            let mut client = client_at(0);
            let (mut changed, length) = reply(&client, 2, IP, SERVER);
            changed[index] ^= 1;
            client.receive(SERVER, SERVER_PORT, CLIENT_PORT, &changed[..length], 1);
        }
        base.sent();
    }

    #[test]
    fn zero_network_addresses_are_rejected() {
        let zero_network = 0x0000_0001;
        for (ip, server) in [(zero_network, SERVER), (IP, zero_network)] {
            let mut client = client_at(0);
            let (offer, length) = reply(&client, 2, ip, server);
            deliver(&mut client, &offer, length, 10);
            assert_eq!(client.state(), State::Discovering);
        }
        assert!(!valid_address(0x0000_0001));
        assert!(!valid_address(0x00ff_ffff));
    }

    #[test]
    fn invalid_addresses_masks_and_leases_are_rejected() {
        let mut client = client_at(0);
        let (mut offer, length) = reply(&client, 2, 0, SERVER);
        deliver(&mut client, &offer, length, 10);
        assert_eq!(client.state(), State::Discovering);
        offer = reply(&client, 2, IP, SERVER).0;
        let (_, length) = reply(&client, 2, IP, SERVER);
        // A non-contiguous mask is rejected without disturbing discovery.
        let mut at = COOKIE_LEN;
        while at < length {
            if offer[at] == 1 {
                offer[at + 2..at + 6].copy_from_slice(&0xffff_00ffu32.to_be_bytes());
                break;
            }
            at += 2 + usize::from(offer[at + 1]);
        }
        deliver(&mut client, &offer, length, 10);
        assert_eq!(client.state(), State::Discovering);

        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, 10);
        client.take_outbound().unwrap();
        let (mut ack, length) = reply(&client, 5, IP, SERVER);
        let mut at = COOKIE_LEN;
        while at < length {
            if ack[at] == 51 {
                ack[at + 2..at + 6].fill(0);
                break;
            }
            at += 2 + usize::from(ack[at + 1]);
        }
        deliver(&mut client, &ack, length, 20);
        assert_eq!(client.state(), State::Requesting);
    }

    #[test]
    fn infinite_lease_and_wrapping_time_are_safe() {
        let start = u64::MAX - 50;
        let mut client = client_at(start);
        let (offer, length) = reply(&client, 2, IP, SERVER);
        deliver(&mut client, &offer, length, u64::MAX);
        client.take_outbound().unwrap();
        let (mut ack, length) = reply(&client, 5, IP, SERVER);
        let mut at = COOKIE_LEN;
        while at < length {
            if ack[at] == 51 {
                ack[at + 2..at + 6].copy_from_slice(&u32::MAX.to_be_bytes());
                break;
            }
            at += 2 + usize::from(ack[at + 1]);
        }
        let mut length = length;
        remove_option(&mut ack, &mut length, 58);
        remove_option(&mut ack, &mut length, 59);
        deliver(&mut client, &ack, length, 0);
        assert_eq!(client.state(), State::Bound);
        client.tick(u64::MAX);
        assert_eq!(client.state(), State::Bound);
        client.tick(100);
        assert_eq!(client.state(), State::Bound);
    }
}
