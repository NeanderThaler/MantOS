//! The network of a machine: ARP, ping, TCP and UDP for its programs.
//!
//! [`Stack`] never touches hardware. The target hands it received frames and the
//! time, and sends the frames that it queues. It must call every method with
//! interrupts disabled, because programs and the network driver both use it.

use core::ops::Range;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[path = "ipv6.rs"]
mod ipv6;
const EMPTY_IP: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
fn v4(ip: u32) -> IpAddr { Ipv4Addr::from(ip).into() }

use super::dhcp::{self, DhcpClient};
use super::frame::{self, Endpoint};
use super::ipv4::{parse_ipv4, parse_udp};
use super::{checksum, sntp, udp};
use crate::time::WallClock;

pub use mantos_abi::config::{Config, NetworkConfig};

/// Whether the machine can reach others.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Link {
    /// There is no working adapter.
    Missing = 0,
    /// The cable is not connected.
    Down = 1,
    Up = 2,
}

/// The same bytes on every target.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Info {
    pub ip: u32,
    pub netmask: u32,
    pub gateway: u32,
    pub link: u32,
    /// Frames since the start.
    pub received: u64,
    pub sent: u64,
}

const ETHERNET_HEADER: usize = 14;
const IPV4_HEADER: usize = 20;
const TCP_HEADER: usize = 20;
const MAX_TCP_PAYLOAD: usize = 1460;
/// The longest frame without its checksum.
pub const MAX_FRAME: usize = 1514;
const SEND_CAPACITY: usize = 16 * 1024;
const RECEIVE_CAPACITY: usize = 16 * 1024;
const NEIGHBORS: usize = 8;
const MAX_SOCKETS: usize = 12;
/// Programs that may have ping requests outstanding.
pub const MAX_PING: usize = 8;
/// Requests and answers retained for one program.
const PING_REQUESTS: usize = 16;
/// Bytes after the ICMP header in every request made by this interface.
pub const PING_PAYLOAD: usize = 32;
const PING_FREE: u8 = 0;
const PING_WAITING: u8 = 1;
const PING_ANSWERED: u8 = 2;
/// Connections per listener that may be waiting for `accept`.
const MAX_PENDING: usize = 4;
/// UDP descriptors follow those of TCP.
pub const UDP_FD_BASE: u64 = MAX_SOCKETS as u64;
const QUEUE_LENGTH: usize = 16;
/// Frames that the machine sends to itself in one step.
const LOCAL_BURST: usize = 2 * QUEUE_LENGTH;
/// The most data that one call can send or receive.
pub const MAX_IO: usize = 2048;

// Times in ticks, 100 per second.
const RETRANSMIT_TICKS: u64 = 50;
/// Unanswered retransmissions before the peer is considered gone (10 seconds).
const MAX_RETRANSMITS: u8 = 20;
/// How long a closed descriptor's connection may take to finish (10 seconds).
const LINGER_TICKS: u64 = 1000;
/// Repeated confirmations that mean a segment was lost, not only overtaken.
const DUPLICATES: u8 = 3;

const TCP_FIN: u8 = 1 << 0;
const TCP_SYN: u8 = 1 << 1;
const TCP_RST: u8 = 1 << 2;
const TCP_PSH: u8 = 1 << 3;
const TCP_ACK: u8 = 1 << 4;

const PROTOCOL_ICMP: u8 = 1;
const PROTOCOL_TCP: u8 = 6;
const PROTOCOL_UDP: u8 = 17;
const DEFAULT_TCP_MSS: usize = 536;
const PORT_BASE: u16 = 49152;
const PORT_RANGE: u16 = 16384;

pub const ERROR: i64 = -1;
pub const WOULD_BLOCK: i64 = -2;
pub const INVALID: i64 = -3;
pub const CONNECT_REFUSED: i64 = -4;
pub const CONNECT_TIMEOUT: i64 = -5;
pub const CONNECT_NO_ROUTE: i64 = -6;

pub const NETWORK_APPLY_INVALID: i64 = -1;
pub const NETWORK_APPLY_BUSY: i64 = -2;
pub const NETWORK_CONFIRM_MISSING: i64 = -3;
pub const NETWORK_CONFIRM_STALE: i64 = -4;
pub const NETWORK_CONFIRM_EXPIRED: i64 = -5;
pub const NETWORK_APPLY_UNAVAILABLE: i64 = -6;

/// Network ticks are 100 per second, so confirmation lasts one minute.
const NETWORK_APPLY_TICKS: u64 = 60 * 100;

#[derive(Clone, Copy)]
struct PendingNetworkApply {
    previous: NetworkConfig,
    previous_config: Config,
    previous_dhcp: DhcpClient,
    previous_dhcp_bound: bool,
    previous_fallback_start: u64,
    adapter: [u8; 6],
    token: u32,
    started: u64,
    pending: bool,
    expired: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TcpState {
    Closed,
    Listening,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    LastAck,
}

/// What is sent again if the peer does not answer.
#[derive(Clone, Copy, Eq, PartialEq)]
enum LastPacket {
    None,
    Arp,
    Syn,
    SynAck,
    Data,
    Fin,
}

#[derive(Clone, Copy)]
struct Socket {
    /// Process holding the descriptor. `None` with an open state means that the
    /// descriptor was closed but the connection is still shutting down.
    owner: Option<u32>,
    /// Listener whose `accept` has not returned this connection yet.
    pending: Option<usize>,
    closed_tick: u64,
    connect_started: u64,
    state: TcpState,
    local_port: u16,
    peer_ip: IpAddr,
    peer_mac: [u8; 6],
    peer_port: u16,
    peer_mss: usize,
    connect_result: i64,
    send_unacked: u32,
    send_next: u32,
    receive_next: u32,
    /// The end of the data that the peer may send, as it was last told.
    window_end: u32,
    send_buffer: [u8; SEND_CAPACITY],
    send_len: usize,
    /// Bytes at the start of the send buffer that are sent but not confirmed.
    in_flight: usize,
    /// How much the peer has space for.
    peer_window: usize,
    /// How much may be on its way, so that a slow network is not flooded.
    congestion: usize,
    /// After a loss, everything before this number is sent again when needed.
    recover: Option<u32>,
    duplicates: u8,
    receive_buffer: [u8; RECEIVE_CAPACITY],
    receive_len: usize,
    close_pending: bool,
    peer_closed: bool,
    address_lost: bool,
    last_packet: LastPacket,
    last_tick: u64,
    retransmits: u8,
}

impl Socket {
    const EMPTY: Self = Self {
        owner: None,
        pending: None,
        closed_tick: 0,
        connect_started: 0,
        state: TcpState::Closed,
        local_port: 0,
        peer_ip: EMPTY_IP,
        peer_mac: [0; 6],
        peer_port: 0,
        peer_mss: 0,
        connect_result: 0,
        send_unacked: 0,
        send_next: 0,
        receive_next: 0,
        window_end: 0,
        send_buffer: [0; SEND_CAPACITY],
        send_len: 0,
        in_flight: 0,
        peer_window: 0,
        congestion: 0,
        recover: None,
        duplicates: 0,
        receive_buffer: [0; RECEIVE_CAPACITY],
        receive_len: 0,
        close_pending: false,
        peer_closed: false,
        address_lost: false,
        last_packet: LastPacket::None,
        last_tick: 0,
        retransmits: 0,
    };

    /// Whether the slot can be reused. A connection that ends before `accept`
    /// has no descriptor that anyone could close.
    fn is_free(&self) -> bool {
        self.state == TcpState::Closed && (self.owner.is_none() || self.pending.is_some())
    }

    /// Forgets the connection. The buffers are large, and their contents beyond
    /// the lengths are unused.
    fn clear(&mut self) {
        self.local_port = 0;
        self.peer_ip = EMPTY_IP;
        self.peer_mac = [0; 6];
        self.peer_port = 0;
        self.peer_mss = 0;
        self.connect_result = 0;
        self.send_unacked = 0;
        self.send_next = 0;
        self.receive_next = 0;
        self.window_end = 0;
        self.send_len = 0;
        self.in_flight = 0;
        self.peer_window = 0;
        self.congestion = 0;
        self.recover = None;
        self.duplicates = 0;
        self.receive_len = 0;
        self.close_pending = false;
        self.peer_closed = false;
        self.address_lost = false;
        self.last_packet = LastPacket::None;
        self.last_tick = 0;
        self.retransmits = 0;
    }

    fn mss(&self) -> usize {
        if self.peer_mss == 0 {
            DEFAULT_TCP_MSS
        } else {
            self.peer_mss.min(if self.peer_ip.is_ipv6() { 1440 } else { MAX_TCP_PAYLOAD })
        }
    }

    fn has_sent_all(&self) -> bool {
        self.send_len == 0
    }

    fn establish(&mut self, window: usize) {
        self.state = TcpState::Established;
        self.last_packet = LastPacket::None;
        self.retransmits = 0;
        self.peer_window = window;
        self.congestion = 4 * self.mss();
    }

    /// The length of the next segment, or zero if it must wait.
    fn sendable(&self, now: u64) -> usize {
        let waiting = self.send_len - self.in_flight;
        let segment = waiting.min(self.mss());
        let space = self.peer_window.min(self.congestion).saturating_sub(self.in_flight);
        if space >= segment {
            segment
        } else if self.in_flight != 0 {
            // A confirmation will make space for a full segment.
            0
        } else if space == 0 && now.wrapping_sub(self.last_tick) >= RETRANSMIT_TICKS {
            // One byte asks a peer without space whether that has changed.
            1
        } else {
            space
        }
    }

    /// Removes what the peer has received from the send buffer. Returns whether
    /// the first segment that is still missing must be sent again.
    fn acknowledge(&mut self, acknowledgment: u32, window: usize, only: bool, now: u64) -> bool {
        let acknowledged = acknowledgment.wrapping_sub(self.send_unacked) as usize;
        if acknowledged > self.in_flight {
            return false;
        }
        let previous = core::mem::replace(&mut self.peer_window, window);
        if acknowledged == 0 {
            if self.in_flight == 0 {
                self.last_tick = now;
                return false;
            }
            if window == 0 {
                // It answers, so it is not gone.
                self.retransmits = 0;
                return false;
            }
            if previous == 0 {
                return true;
            }
            if !only || window != previous || self.recover.is_some() {
                return false;
            }
            self.duplicates += 1;
            if self.duplicates < DUPLICATES {
                return false;
            }
            self.recover = Some(self.send_next);
            self.congestion = (self.in_flight / 2).max(2 * self.mss());
            return true;
        }
        self.send_unacked = acknowledgment;
        self.last_tick = now;
        self.retransmits = 0;
        self.duplicates = 0;
        self.send_buffer.copy_within(acknowledged..self.send_len, 0);
        self.send_len -= acknowledged;
        self.in_flight -= acknowledged;
        self.congestion = (self.congestion + acknowledged).min(SEND_CAPACITY);
        if self.in_flight == 0 {
            self.last_packet = LastPacket::None;
        }
        self.recover = self.recover.filter(|end| end.wrapping_sub(acknowledgment) as i32 > 0);
        self.recover.is_some()
    }

    fn window(&self) -> usize {
        RECEIVE_CAPACITY - self.receive_len
    }

    /// Whether much more space is free than the peer knows. Telling it about
    /// every small part would only cause small segments.
    fn has_new_space(&self) -> bool {
        let known = self.window_end.wrapping_sub(self.receive_next) as usize;
        self.state == TcpState::Established
            && !self.peer_closed
            && self.window() >= known + RECEIVE_CAPACITY / 2
    }

    /// Stores new data. Data that does not fit is ignored and sent again later.
    fn store(&mut self, sequence: u32, payload: &[u8]) {
        let known = self.receive_next.wrapping_sub(sequence) as usize;
        let Some(new) = payload.get(known..) else {
            return;
        };
        let end = self.receive_len + new.len();
        if let Some(free) = self.receive_buffer.get_mut(self.receive_len..end) {
            free.copy_from_slice(new);
            self.receive_len = end;
            self.receive_next = self.receive_next.wrapping_add(new.len() as u32);
        }
    }
}

fn claim_socket(table: &mut [Socket], pid: u32) -> Option<usize> {
    let index = table.iter().position(Socket::is_free)?;
    let socket = &mut table[index];
    socket.clear();
    socket.owner = Some(pid);
    socket.pending = None;
    socket.closed_tick = 0;
    socket.connect_started = 0;
    socket.local_port = 0;
    Some(index)
}

/// Reserves a socket for a new connection to whichever process listens on `port`.
fn claim_for_listener(table: &mut [Socket], port: u16, v6: bool) -> Option<usize> {
    let listener = table
        .iter()
        .position(|socket| socket.state == TcpState::Listening && socket.local_port == port && socket.peer_ip.is_ipv6() == v6)?;
    let waiting = table
        .iter()
        .filter(|socket| socket.pending == Some(listener) && socket.state != TcpState::Closed)
        .count();
    if waiting >= MAX_PENDING {
        return None;
    }
    let owner = table[listener].owner?;
    let index = claim_socket(table, owner)?;
    table[index].pending = Some(listener);
    table[index].local_port = port;
    Some(index)
}

fn take_pending(table: &mut [Socket], listener: usize) -> Option<usize> {
    let index = table.iter().position(|socket| {
        socket.pending == Some(listener)
            && matches!(socket.state, TcpState::Established | TcpState::LastAck)
    })?;
    table[index].pending = None;
    Some(index)
}

fn port_held_by_other(table: &[Socket], port: u16, pid: u32) -> bool {
    table.iter().any(|socket| {
        socket.local_port == port && socket.owner.is_some_and(|owner| owner != pid)
    })
}

#[derive(Clone, Copy)]
struct Neighbor {
    /// Zero for an unused place.
    ip: u32,
    mac: [u8; 6],
}

/// Frames on their way to the driver.
struct Queue {
    frames: [[u8; MAX_FRAME]; QUEUE_LENGTH],
    lengths: [usize; QUEUE_LENGTH],
    first: usize,
    count: usize,
}

impl Queue {
    const EMPTY: Self = Self {
        frames: [[0; MAX_FRAME]; QUEUE_LENGTH],
        lengths: [0; QUEUE_LENGTH],
        first: 0,
        count: 0,
    };

    /// Lets the caller write one frame and return its length. Returns `false`
    /// if the queue is full or the caller could not write it.
    fn push(&mut self, write: impl FnOnce(&mut [u8; MAX_FRAME]) -> Option<usize>) -> bool {
        if self.count == QUEUE_LENGTH {
            return false;
        }
        let index = (self.first + self.count) % QUEUE_LENGTH;
        let Some(length) = write(&mut self.frames[index]) else {
            return false;
        };
        self.lengths[index] = length;
        self.count += 1;
        true
    }

    /// Removes the oldest frame. The queue must not be empty.
    fn pop(&mut self) {
        self.first = (self.first + 1) % QUEUE_LENGTH;
        self.count -= 1;
    }

    fn clear(&mut self) {
        self.first = 0;
        self.count = 0;
    }
}

fn get16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn get32(bytes: &[u8], offset: usize) -> u32 {
    u32::from(get16(bytes, offset)) << 16 | u32::from(get16(bytes, offset + 2))
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn mac_at(bytes: &[u8], offset: usize) -> [u8; 6] {
    core::array::from_fn(|index| bytes[offset + index])
}

fn tcp_mss(segment: &[u8], header_length: usize) -> Option<usize> {
    let mut mss = DEFAULT_TCP_MSS;
    let mut at = TCP_HEADER;
    while at < header_length {
        match segment[at] {
            0 => break,
            1 => at += 1,
            kind => {
                let length = usize::from(*segment.get(at + 1)?);
                if length < 2 || at + length > header_length {
                    return None;
                }
                if kind == 2 && length == 4 {
                    let value = usize::from(get16(segment, at + 2));
                    if value != 0 {
                        mss = value.min(MAX_TCP_PAYLOAD);
                    }
                }
                at += length;
            }
        }
    }
    Some(mss)
}

#[derive(Clone, Copy)]
struct PingRequest {
    sequence: u16,
    state: u8,
}

impl PingRequest {
    const EMPTY: Self = Self { sequence: 0, state: PING_FREE };
}

#[derive(Clone, Copy)]
struct PingEntry {
    in_use: bool,
    owner: u32,
    identifier: u16,
    address: IpAddr,
    requests: [PingRequest; PING_REQUESTS],
    next_request: usize,
    answers: [u16; PING_REQUESTS],
    answer_head: usize,
    answer_count: usize,
}

impl PingEntry {
    const EMPTY: Self = Self {
        in_use: false,
        owner: 0,
        identifier: 0,
        address: EMPTY_IP,
        requests: [PingRequest::EMPTY; PING_REQUESTS],
        next_request: 0,
        answers: [0; PING_REQUESTS],
        answer_head: 0,
        answer_count: 0,
    };

    fn start(&mut self, owner: u32, address: IpAddr, identifier: u16) {
        *self = Self::EMPTY;
        self.in_use = true;
        self.owner = owner;
        self.address = address;
        self.identifier = identifier;
    }

    /// Keeps retries of one sequence in the same slot. If the ring is full,
    /// a waiting request is forgotten; answered requests stay queued.
    fn request(&mut self, sequence: u16) -> Option<usize> {
        if let Some(index) = self
            .requests
            .iter()
            .position(|request| request.state != PING_FREE && request.sequence == sequence)
        {
            return Some(index);
        }
        let free = self.requests.iter().position(|request| request.state == PING_FREE);
        let index = free.or_else(|| {
            (0..PING_REQUESTS)
                .map(|offset| (self.next_request + offset) % PING_REQUESTS)
                .find(|&index| self.requests[index].state == PING_WAITING)
        })?;
        self.requests[index] = PingRequest { sequence, state: PING_WAITING };
        self.next_request = (index + 1) % PING_REQUESTS;
        Some(index)
    }

    fn answer(&mut self, sequence: u16, payload: &[u8]) -> bool {
        let expected = ping_payload(self.identifier, sequence);
        if payload != expected.as_slice() || self.answer_count == PING_REQUESTS {
            return false;
        }
        let Some(index) = self
            .requests
            .iter()
            .position(|request| request.state == PING_WAITING && request.sequence == sequence)
        else {
            return false;
        };
        self.requests[index].state = PING_ANSWERED;
        let tail = (self.answer_head + self.answer_count) % PING_REQUESTS;
        self.answers[tail] = sequence;
        self.answer_count += 1;
        true
    }

    fn take_answer(&mut self) -> Option<u16> {
        if self.answer_count == 0 {
            return None;
        }
        let sequence = self.answers[self.answer_head];
        self.answer_head = (self.answer_head + 1) % PING_REQUESTS;
        self.answer_count -= 1;
        if let Some(request) = self
            .requests
            .iter_mut()
            .find(|request| request.state == PING_ANSWERED && request.sequence == sequence)
        {
            request.state = PING_FREE;
        }
        Some(sequence)
    }
}

fn ping_payload(identifier: u16, sequence: u16) -> [u8; PING_PAYLOAD] {
    let mut payload = [0; PING_PAYLOAD];
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte = (identifier as u8)
            .wrapping_add((sequence as u8).wrapping_mul(17))
            .wrapping_add(index as u8);
    }
    payload
}

fn ping_message(identifier: u16, sequence: u16, reply: bool) -> [u8; 8 + PING_PAYLOAD] {
    let mut message = [0; 8 + PING_PAYLOAD];
    message[0] = if reply { 0 } else { 8 };
    put16(&mut message, 4, identifier);
    put16(&mut message, 6, sequence);
    message[8..].copy_from_slice(&ping_payload(identifier, sequence));
    let sum = checksum::ipv4(&message);
    put16(&mut message, 2, sum);
    message
}

/// All zero at the start, so that it needs no space in the kernel image.
pub struct Stack {
    v6: ipv6::Interface,
    config: Config,
    sockets: [Socket; MAX_SOCKETS],
    udp_sockets: [udp::Socket; udp::MAX_SOCKETS],
    pings: [PingEntry; MAX_PING],
    ping_identifier: u16,
    neighbors: [Neighbor; NEIGHBORS],
    /// The place that the next unknown neighbor takes.
    next_neighbor: usize,
    packet_id: u16,
    secret: u64,
    random_source: Option<fn() -> Option<u32>>,
    next_port: u16,
    now: u64,
    event: bool,
    link: Link,
    received: u64,
    sent: u64,
    queue: Queue,
    dhcp: DhcpClient,
    time: sntp::TimeClient,
    /// When the time client may ask for its neighbor's address again.
    next_time_arp: u64,
    automatic: bool,
    fallback: Option<Config>,
    dns: u32,
    fallback_start: u64,
    dhcp_bound: bool,
    wall: WallClock,
    wall_now: u64,
    settings: NetworkConfig,
    pending_apply: PendingNetworkApply,
    next_apply_token: u32,
    settings_generation: u64,
}

impl Stack {
    pub const fn new() -> Self {
        Self {
            config: Config::EMPTY,
            v6: ipv6::Interface::EMPTY,
            sockets: [Socket::EMPTY; MAX_SOCKETS],
            udp_sockets: [udp::Socket::EMPTY; udp::MAX_SOCKETS],
            pings: [PingEntry::EMPTY; MAX_PING],
            ping_identifier: 0,
            neighbors: [Neighbor { ip: 0, mac: [0; 6] }; NEIGHBORS],
            next_neighbor: 0,
            packet_id: 0,
            secret: 0,
            random_source: None,
            next_port: 0,
            now: 0,
            event: false,
            link: Link::Missing,
            received: 0,
            sent: 0,
            queue: Queue::EMPTY,
            dhcp: DhcpClient::new([0; 6]),
            time: sntp::TimeClient::new(),
            next_time_arp: 0,
            automatic: false,
            fallback: None,
            dns: 0,
            fallback_start: 0,
            dhcp_bound: false,
            wall: WallClock::new(),
            wall_now: 0,
            // All-zero is a valid empty configuration and keeps the static image zeroed.
            settings: unsafe { core::mem::zeroed() },
            pending_apply: unsafe { core::mem::zeroed() },
            next_apply_token: 0,
            settings_generation: 0,
        }
    }

    fn lose_address(&mut self) {
        if self.config.ip != 0 {
            self.drop_connections();
            self.neighbors.fill(Neighbor { ip: 0, mac: [0; 6] });
        }
        self.config.ip = 0;
        self.config.netmask = 0;
        self.config.gateway = 0;
        self.queue.clear();
        self.v6.queue_cleared();
        self.fallback_start = self.now;
        self.dhcp_bound = false;
    }

    fn drop_connections(&mut self) {
        let down = self.link != Link::Up;
        self.drop_matching(|ip| down || ip.is_ipv4());
    }

    fn drop_matching(&mut self, lost: impl Fn(IpAddr) -> bool) {
        for socket in &mut self.sockets {
            if !lost(socket.peer_ip) {
                continue;
            }
            if !matches!(socket.state, TcpState::Closed | TcpState::Listening) {
                let pending = socket.pending.is_some();
                let connecting = socket.state == TcpState::SynSent;
                let peer = (socket.peer_ip, socket.peer_port);
                socket.state = TcpState::Closed;
                socket.clear();
                if connecting {
                    (socket.peer_ip, socket.peer_port) = peer;
                }
                socket.pending = None;
                socket.local_port = 0;
                socket.closed_tick = self.now;
                socket.connect_result = CONNECT_NO_ROUTE;
                socket.address_lost = true;
                if pending {
                    socket.owner = None;
                }
                self.event = true;
            }
        }
    }

    fn sync_dhcp(&mut self) {
        let leased = self.dhcp.config();
        if leased.is_some() != self.dhcp_bound {
            if leased.is_none() {
                self.lose_address();
            } else {
                self.neighbors.fill(Neighbor { ip: 0, mac: [0; 6] });
            }
            self.dhcp_bound = leased.is_some();
        }
        if let Some(lease) = leased {
            let next = Config {
                mac: self.config.mac,
                ip: lease.ip,
                netmask: lease.netmask,
                gateway: lease.gateway,
            };
            if next.ip != self.config.ip
                || next.netmask != self.config.netmask
                || next.gateway != self.config.gateway
            {
                self.drop_connections();
                self.neighbors.fill(Neighbor { ip: 0, mac: [0; 6] });
                self.queue.clear();
                self.v6.queue_cleared();
            }
            self.config = next;
            return;
        }
        if let Some(fallback) = self.fallback {
            if self.link == Link::Up
                && self.config.ip == 0
                && self.now.wrapping_sub(self.fallback_start) >= 10 * dhcp::TICK_RATE
            {
                self.config = fallback;
            }
        } else if self.config.ip != 0 {
            self.lose_address();
        }
    }

    fn send_dhcp(&mut self) {
        if !self.automatic || self.link != Link::Up {
            return;
        }
        let Some(message) = self.dhcp.outbound() else {
            return;
        };
        let (source_ip, destination_ip, payload) = (
            message.source_ip,
            message.destination_ip,
            message.payload,
        );
        let mut bytes = [0; 300];
        if payload.len() > bytes.len() {
            return;
        }
        bytes[..payload.len()].copy_from_slice(payload);
        let payload = &bytes[..payload.len()];
        let destination_mac = if destination_ip == dhcp::BROADCAST_IP {
            [0xff; 6]
        } else {
            let Some(mac) = self.resolve(destination_ip) else {
                // This has asked for the address. The next attempt will know it.
                self.dhcp.sent();
                return;
            };
            mac
        };
        let source = Endpoint { mac: self.config.mac, ip: source_ip, port: dhcp::CLIENT_PORT };
        let destination = Endpoint { mac: destination_mac, ip: destination_ip, port: dhcp::SERVER_PORT };
        let id = self.next_packet_id();
        let queued = self.queue.push(|frame| frame::encode_udp(frame, source, destination, id, payload));
        if queued {
            self.dhcp.sent();
        }
    }

    pub fn configure(&mut self, config: Config) {
        self.configure_network(NetworkConfig::fixed(config));
    }

    /// Switch adapters without carrying routes, queued frames or connections over.
    /// A pending trial belongs to the old adapter and is discarded.
    pub fn replace_adapter(&mut self, settings: NetworkConfig) {
        self.set_link(Link::Down);
        self.lose_address();
        self.configure_network(settings);
    }

    pub fn configure_network(&mut self, settings: NetworkConfig) {
        let cancelled = self.pending_apply.pending || self.pending_apply.expired;
        self.pending_apply.expired = false;
        if cancelled {
            self.pending_apply.pending = false;
            self.end_connections();
        }
        self.configure_network_inner(settings, cancelled);
    }

    fn configure_network_inner(&mut self, settings: NetworkConfig, preserve_queue: bool) {
        let config = settings.config;
        self.v6 = ipv6::Interface::new(config.mac, settings.address6);
        self.automatic = settings.automatic;
        self.fallback = settings.fallback;
        self.dns = settings.dns;
        self.dhcp = DhcpClient::new(config.mac);
        self.time.configure(settings.time, self.link == Link::Up, self.now);
        self.next_time_arp = self.now;
        self.dhcp_bound = false;
        self.fallback_start = self.now;
        if !preserve_queue {
            self.queue.clear();
        }
        if settings.automatic {
            self.config = Config { mac: config.mac, ..Config::EMPTY };
            self.neighbors.fill(Neighbor { ip: 0, mac: [0; 6] });
            self.dhcp.set_link(self.link == Link::Up, self.now);
        } else {
            self.config = config;
        }
        self.settings = settings;
        self.settings_generation = self.settings_generation.wrapping_add(1);
    }

    fn end_connections(&mut self) {
        self.queue.clear();
        self.neighbors.fill(Neighbor { ip: 0, mac: [0; 6] });
        self.v6.queue_cleared();
        for index in 0..MAX_SOCKETS {
            self.abort(index);
            self.sockets[index].owner = None;
            self.sockets[index].pending = None;
        }
        self.udp_sockets.fill(udp::Socket::EMPTY);
        for entry in &mut self.pings {
            *entry = PingEntry::EMPTY;
        }
        self.event = true;
    }

    /// Applies a complete candidate and returns its confirmation token.
    pub fn apply_network(&mut self, text: &str) -> i64 {
        if self.pending_apply.pending {
            return NETWORK_APPLY_BUSY;
        }
        if self.settings.config.mac == [0; 6] {
            return NETWORK_APPLY_UNAVAILABLE;
        }
        let Ok(candidate) = NetworkConfig::parse(text, self.settings.config.mac)
            .map(NetworkConfig::with_default_time)
        else {
            return NETWORK_APPLY_INVALID;
        };
        self.next_apply_token = self.next_apply_token.wrapping_add(1);
        if self.next_apply_token == 0 || self.next_apply_token > i32::MAX as u32 {
            self.next_apply_token = 1;
        }
        let token = self.next_apply_token;
        let previous = self.settings;
        let previous_config = self.config;
        let previous_dhcp = self.dhcp;
        let previous_dhcp_bound = self.dhcp_bound;
        let previous_fallback_start = self.fallback_start;
        self.end_connections();
        self.configure_network_inner(candidate, true);
        self.pending_apply = PendingNetworkApply {
            previous,
            previous_config,
            previous_dhcp,
            previous_dhcp_bound,
            previous_fallback_start,
            adapter: previous.config.mac,
            token,
            started: self.now,
            pending: true,
            expired: false,
        };
        i64::from(token)
    }

    /// Keeps the candidate only for the exact pending confirmation token.
    pub fn confirm_network(&mut self, token: u64) -> i64 {
        if self.pending_apply.expired {
            if u64::from(self.pending_apply.token) != token {
                return NETWORK_CONFIRM_STALE;
            }
            self.pending_apply.expired = false;
            return NETWORK_CONFIRM_EXPIRED;
        }
        if !self.pending_apply.pending {
            return NETWORK_CONFIRM_MISSING;
        }
        let pending = self.pending_apply;
        if u64::from(pending.token) != token {
            return NETWORK_CONFIRM_STALE;
        }
        if self.now.wrapping_sub(pending.started) >= NETWORK_APPLY_TICKS {
            self.cancel_network_apply();
            return NETWORK_CONFIRM_EXPIRED;
        }
        self.pending_apply.pending = false;
        0
    }

    fn expire_network_apply(&mut self) {
        if self.pending_apply.pending
            && self.now.wrapping_sub(self.pending_apply.started) >= NETWORK_APPLY_TICKS
        {
            self.cancel_network_apply();
            self.pending_apply.expired = true;
        }
    }

    /// Restores the complete configuration while its adapter is still current.
    /// A late rollback after an adapter change only ends the trial.
    pub fn cancel_network_apply(&mut self) {
        self.pending_apply.expired = false;
        if !self.pending_apply.pending {
            return;
        }
        let pending = self.pending_apply;
        self.pending_apply.pending = false;
        if pending.adapter != self.settings.config.mac {
            return;
        }
        self.end_connections();
        self.configure_network_inner(pending.previous, true);
        self.config = pending.previous_config;
        self.dhcp = pending.previous_dhcp;
        if pending.previous.automatic {
            self.dhcp.set_link(self.link == Link::Up, self.now);
        }
        self.dhcp_bound = pending.previous_dhcp_bound;
        self.fallback_start = pending.previous_fallback_start;
    }

    pub fn current_settings(&self) -> NetworkConfig {
        self.settings
    }

    pub fn settings_generation(&self) -> u64 {
        self.settings_generation
    }

    pub fn config(&self) -> Config {
        self.config
    }

    /// Sets the UTC date and the monotonic microsecond time at which it was read.
    pub fn set_date(&mut self, seconds: u64, micros: u64) {
        self.wall.set(seconds, micros);
        self.wall_now = micros;
    }

    /// Sets the target's sources before an operation on the stack.
    pub fn prepare(
        &mut self,
        random_source: fn() -> Option<u32>,
        now: impl FnOnce() -> u64,
        clock_us: impl FnOnce() -> u64,
    ) {
        self.set_random_source(random_source);
        self.set_time(now());
        self.set_clock_us(clock_us());
    }

    /// Supplies the precise clock without changing the network's tick time.
    pub fn set_clock_us(&mut self, micros: u64) {
        self.wall_now = micros;
    }

    /// Seconds since 1970-01-01 UTC, or `None` before a clock source answers.
    pub fn date(&self) -> Option<u64> {
        self.wall.get(self.wall_now)
    }

    pub fn has_dhcp_lease(&self) -> bool {
        self.dhcp_bound
    }

    /// The address of the DNS server, or zero if none is known.
    pub fn dns_server(&self) -> u32 {
        match self.dhcp.config() {
            Some(lease) => lease.dns,
            None if self.config.ip == 0 => 0,
            None => self.dns,
        }
    }

    pub fn set_link(&mut self, link: Link) {
        if self.link == Link::Up && link != Link::Up {
            self.v6.reset();
            self.queue.clear();
            self.drop_matching(|ip| ip.is_ipv6());
        }
        self.event |= link != self.link;
        self.link = link;
        if self.automatic {
            let up = link == Link::Up;
            let was_up = self.dhcp.is_link_up();
            self.dhcp.set_link(up, self.now);
            if !up && was_up {
                self.lose_address();
            }
            self.sync_dhcp();
            self.send_dhcp();
        }
        self.time.set_link(link == Link::Up, self.now);
        self.advance6();
    }

    pub fn info(&self) -> Info {
        Info {
            ip: self.config.ip,
            netmask: self.config.netmask,
            gateway: self.config.gateway,
            link: self.link as u32,
            received: self.received,
            sent: self.sent,
        }
    }

    /// Sets the time in ticks, before any other operation.
    pub fn set_time(&mut self, now: u64) {
        self.now = now;
        self.expire_network_apply();
        self.advance6();
        self.advance_time();
        if self.automatic {
            self.advance_dhcp();
        }
    }

    fn time_token(&mut self) -> u64 {
        let first = self.random_source.and_then(|source| source()).unwrap_or_else(|| {
            self.seed();
            self.secret as u32
        });
        let second = self.random_source.and_then(|source| source()).unwrap_or(first);
        u64::from(second) << 32 | u64::from(first)
    }

    fn random_dns_id(&mut self) -> Option<u16> {
        self.random_source
            .and_then(|source| source())
            .map(|value| value as u16)
    }

    fn advance_time(&mut self) {
        if !self.time.enabled()
            || self.link != Link::Up
            || self.automatic && self.config.ip == 0
        {
            return;
        }
        let dns = self.dns_server();
        let link = self.link;
        let (id, token) = if self.time.needs_request(self.now, link) {
            (self.random_dns_id(), self.time_token())
        } else {
            (Some(0), 0)
        };
        self.time.poll(self.now, dns, link, id, token);
        self.send_time();
    }

    fn send_time(&mut self) {
        let Some(message) = self.time.outbound() else {
            return;
        };
        let destination_ip = message.destination_ip;
        let destination_port = message.destination_port;
        let mut payload = [0; 512];
        if message.payload.len() > payload.len() {
            return;
        }
        payload[..message.payload.len()].copy_from_slice(message.payload);
        let payload = &payload[..message.payload.len()];
        if self.automatic && self.config.ip == 0 {
            return;
        }
        let Some(mac) = self.known_mac(self.next_hop(destination_ip)) else {
            // Every use of the stack comes through here, also the one that takes a frame
            // for the adapter: without a limit, there would always be another frame.
            if self.now >= self.next_time_arp {
                self.next_time_arp = self.now + RETRANSMIT_TICKS;
                self.resolve(destination_ip);
            }
            return;
        };
        let source = Endpoint { mac: self.config.mac, ip: self.config.ip, port: sntp::SERVER_PORT };
        let destination = Endpoint { mac, ip: destination_ip, port: destination_port };
        let id = self.next_packet_id();
        let queued = self.queue.push(|frame| {
            frame::encode_udp(frame, source, destination, id, payload)
        });
        if queued {
            self.time.sent();
        }
    }

    /// Every call of a program comes through here, so this must exist only once.
    #[inline(never)]
    fn advance_dhcp(&mut self) {
        self.dhcp.tick(self.now);
        self.sync_dhcp();
        self.send_dhcp();
    }

    /// Whether programs should look at their connections again.
    pub fn take_event(&mut self) -> bool {
        core::mem::take(&mut self.event)
    }

    /// Tells the target about a new event, if there is one.
    pub fn notify_event(&mut self, notify: impl FnOnce()) {
        if self.take_event() {
            notify();
        }
    }

    /// The next frame for the adapter. Call [`frame_sent`](Self::frame_sent)
    /// afterwards. Frames for this machine itself are received here instead.
    pub fn frame_to_send(&mut self) -> Option<&[u8]> {
        self.deliver_local();
        if self.next_is_local() {
            return None;
        }
        let queue = &self.queue;
        (queue.count != 0).then(|| &queue.frames[queue.first][..queue.lengths[queue.first]])
    }

    pub fn frame_sent(&mut self) {
        if self.queue.count != 0 {
            self.v6.sent(self.queue.first, self.now);
            self.queue.pop();
            self.sent += 1;
        }
    }

    fn next_is_local(&self) -> bool {
        self.queue.count != 0 && self.queue.frames[self.queue.first][..6] == self.config.mac
    }

    fn deliver_local(&mut self) {
        // Answers are queued again, so limit how long both ends may go on.
        for _ in 0..LOCAL_BURST {
            if !self.next_is_local() {
                return;
            }
            // A copy, because handling the frame queues others.
            let mut frame = [0; MAX_FRAME];
            let length = self.queue.lengths[self.queue.first];
            frame[..length].copy_from_slice(&self.queue.frames[self.queue.first][..length]);
            self.queue.pop();
            self.handle_frame(&frame[..length], true);
        }
    }

    // --- Neighbors ------------------------------------------------------

    fn known_mac(&self, ip: u32) -> Option<[u8; 6]> {
        if ip != 0 && ip == self.config.ip {
            return Some(self.config.mac);
        }
        let known = self.neighbors.iter().find(|neighbor| neighbor.ip == ip);
        known.filter(|_| ip != 0).map(|neighbor| neighbor.mac)
    }

    /// Remembers a neighbor that talks to this machine, in place of the oldest.
    fn learn(&mut self, ip: u32, mac: [u8; 6]) {
        if ip == 0 || ip == self.config.ip || !self.config.is_neighbor(ip) {
            return;
        }
        if let Some(neighbor) = self.neighbors.iter_mut().find(|neighbor| neighbor.ip == ip) {
            neighbor.mac = mac;
            return;
        }
        self.neighbors[self.next_neighbor] = Neighbor { ip, mac };
        self.next_neighbor = (self.next_neighbor + 1) % NEIGHBORS;
    }

    fn send_arp(&mut self, operation: u16, ip: u32, mac: [u8; 6], destination: [u8; 6]) {
        if self.automatic && self.config.ip == 0 {
            return;
        }
        let config = self.config;
        self.queue.push(|buffer| {
            let mut frame = [0; ETHERNET_HEADER + 28];
            frame::encode_arp(&mut frame, config.mac, config.ip, destination, mac, ip, operation);
            buffer[..frame.len()].copy_from_slice(&frame);
            Some(frame.len())
        });
    }

    fn next_hop(&self, destination: u32) -> u32 {
        if self.config.is_neighbor(destination) {
            destination
        } else {
            self.config.gateway
        }
    }

    /// Returns the address of the next machine on the way, or asks for it.
    fn resolve(&mut self, destination: u32) -> Option<[u8; 6]> {
        let next = self.next_hop(destination);
        let mac = self.known_mac(next);
        if mac.is_none() {
            self.send_arp(1, next, [0; 6], [0xff; 6]);
        }
        mac
    }

    fn handle_arp(&mut self, packet: &[u8], source_mac: [u8; 6]) {
        const ETHERNET_IPV4: [u8; 6] = [0, 1, 8, 0, 6, 4];
        if packet.len() < 28 || packet[..6] != ETHERNET_IPV4 {
            return;
        }
        let operation = get16(packet, 6);
        let (sender_mac, sender_ip) = (mac_at(packet, 8), get32(packet, 14));
        let sender_mac = if sender_mac == [0; 6] { source_mac } else { sender_mac };
        // Requests of others reach everyone. They must not displace neighbors
        // that this machine talks to.
        let for_us = get32(packet, 24) == self.config.ip;
        if for_us || self.known_mac(sender_ip).is_some() {
            self.learn(sender_ip, sender_mac);
        }
        if operation == 1 && for_us {
            self.send_arp(2, sender_ip, sender_mac, sender_mac);
        }
    }

    // --- Received frames ------------------------------------------------

    /// Handles a frame from the adapter.
    pub fn receive_frame(&mut self, frame: &[u8]) {
        self.received += 1;
        self.handle_frame(frame, false);
    }

    /// `local` is set for frames that this stack has sent to itself.
    fn handle_frame(&mut self, frame: &[u8], local: bool) {
        if frame.len() >= 54 && get16(frame, 12) == 0x86dd {
            self.receive6(frame, local);
            return;
        }
        if frame.len() < ETHERNET_HEADER || frame[..6] != [0xff; 6] && frame[..6] != self.config.mac {
            return;
        }
        let (source_mac, packet) = (mac_at(frame, 6), &frame[ETHERNET_HEADER..]);
        if self.automatic && self.config.ip == 0 {
            if get16(frame, 12) == 0x0800 {
                self.handle_dhcp_frame(packet, source_mac);
            }
            return;
        }
        match get16(frame, 12) {
            0x0806 => self.handle_arp(packet, source_mac),
            0x0800 => self.handle_ipv4(packet, source_mac, local),
            _ => return,
        }
        self.event = true;
    }

    fn handle_dhcp_frame(&mut self, packet: &[u8], source_mac: [u8; 6]) {
        let Some(ip) = parse_ipv4(packet) else {
            return;
        };
        let addressed = self.config.ip == 0
            || ip.destination_ip == self.config.ip
            || ip.destination_ip == dhcp::BROADCAST_IP;
        if ip.protocol != PROTOCOL_UDP || !addressed {
            return;
        }
        let Some(datagram) = parse_udp(ip.source_ip, ip.destination_ip, ip.payload) else {
            return;
        };
        if datagram.destination_port != dhcp::CLIENT_PORT {
            return;
        }
        self.dhcp.receive(
            datagram.source_ip,
            datagram.source_port,
            datagram.destination_port,
            datagram.payload,
            self.now,
        );
        self.sync_dhcp();
        if self.dhcp.server() == Some(ip.source_ip) {
            self.learn(ip.source_ip, source_mac);
        }
        self.send_dhcp();
        self.event = true;
    }

    fn handle_ipv4(&mut self, packet: &[u8], source_mac: [u8; 6], local: bool) {
        let Some(ip) = parse_ipv4(packet) else {
            return;
        };
        if self.automatic && ip.protocol == PROTOCOL_UDP {
            if let Some(datagram) = parse_udp(ip.source_ip, ip.destination_ip, ip.payload) {
                if datagram.destination_port == dhcp::CLIENT_PORT {
                    self.handle_dhcp_frame(packet, source_mac);
                    return;
                }
            }
        }
        // Nobody else may claim to be this machine.
        let forged = ip.source_ip == self.config.ip && !local;
        if ip.destination_ip != self.config.ip || forged {
            return;
        }
        self.learn(ip.source_ip, source_mac);
        match ip.protocol {
            PROTOCOL_ICMP => self.handle_ping(ip.source_ip, ip.payload, source_mac),
            PROTOCOL_TCP => self.handle_tcp(v4(ip.source_ip), ip.payload, source_mac),
            PROTOCOL_UDP => self.handle_udp(ip.source_ip, ip.payload),
            _ => {}
        }
    }

    fn next_packet_id(&mut self) -> u16 {
        self.packet_id = self.packet_id.wrapping_add(1);
        self.packet_id
    }

    fn next_ping_identifier(&mut self) -> u16 {
        loop {
            self.ping_identifier = self.ping_identifier.wrapping_add(1);
            if self
                .pings
                .iter()
                .all(|entry| !entry.in_use || entry.identifier != self.ping_identifier)
            {
                return self.ping_identifier;
            }
        }
    }

    fn mix64(mut value: u64) -> u64 {
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    // There is no real random source yet; this only makes initial values vary.
    fn seed(&mut self) {
        if self.secret != 0 {
            return;
        }
        let mac = u64::from_be_bytes([
            0, 0, self.config.mac[0], self.config.mac[1], self.config.mac[2],
            self.config.mac[3], self.config.mac[4], self.config.mac[5],
        ]);
        let addresses = u64::from(self.config.ip) << 32 | u64::from(self.config.gateway);
        self.secret = Self::mix64(
            self.now.rotate_left(17) ^ self.received.rotate_left(29) ^ mac ^ addresses,
        );
        if self.secret == 0 {
            self.secret = 1;
        }
        if self.next_port == 0 {
            self.next_port = PORT_BASE + (self.secret as u16 % PORT_RANGE);
        }
    }

    fn allocate_port(&mut self) -> Option<u16> {
        self.seed();
        for _ in 0..PORT_RANGE {
            let port = self.next_port;
            self.next_port = if port == u16::MAX { PORT_BASE } else { port + 1 };
            if self.sockets.iter().all(|socket| socket.local_port != port) {
                return Some(port);
            }
        }
        None
    }

    /// Uses the target's random source for each new connection. Without it, a
    /// handshake is refused instead of using a predictable sequence number.
    fn initial_sequence(&mut self) -> Option<u32> {
        let source = self.random_source?;
        source()
    }

    pub fn set_random_source(&mut self, source: fn() -> Option<u32>) {
        self.random_source = Some(source);
    }

    fn handle_ping(&mut self, source_ip: u32, message: &[u8], source_mac: [u8; 6]) {
        if message.len() < 8 || checksum::ipv4(message) != 0 {
            return;
        }
        match (message[0], message[1]) {
            (8, 0) => self.answer_ping_request(source_ip, message, source_mac),
            (0, 0) => self.handle_ping_reply(v4(source_ip), message),
            _ => {}
        }
    }

    fn answer_ping_request(&mut self, source_ip: u32, message: &[u8], source_mac: [u8; 6]) {
        let (config, id) = (self.config, self.next_packet_id());
        self.queue.push(|frame| {
            let start = write_headers(frame, &config, source_mac, source_ip, PROTOCOL_ICMP, id, message.len())?;
            let reply = &mut frame[start..start + message.len()];
            reply.copy_from_slice(message);
            reply[0] = 0;
            put16(reply, 2, 0);
            let sum = checksum::ipv4(reply);
            put16(reply, 2, sum);
            Some(start + message.len())
        });
    }

    fn handle_ping_reply(&mut self, source_ip: IpAddr, message: &[u8]) {
        if message.len() != 8 + PING_PAYLOAD {
            return;
        }
        let identifier = get16(message, 4);
        let sequence = get16(message, 6);
        let Some(entry) = self.pings.iter_mut().find(|entry| {
            entry.in_use && entry.address == source_ip && entry.identifier == identifier
        }) else {
            return;
        };
        if entry.answer(sequence, &message[8..]) {
            self.event = true;
        }
    }

    // --- TCP ------------------------------------------------------------

    /// Queues a segment with a part of the send buffer.
    fn send_segment(&mut self, index: usize, flags: u8, sequence: u32, data: Range<usize>) -> bool {
        if self.sockets[index].peer_ip.is_ipv4() && self.automatic && self.config.ip == 0 {
            return false;
        }
        let (config, id) = (self.config, self.next_packet_id());
        let socket = &self.sockets[index];
        if socket.peer_ip.is_unspecified() || data.len() > MAX_TCP_PAYLOAD {
            return false;
        }
        let length_limit = socket.mss();
        if data.len() > length_limit {
            return false;
        }
        let payload = &socket.send_buffer[data];
        let window = socket.window();
        let queued = self.queue.push(|frame| {
            let length = TCP_HEADER + payload.len();
            let start = self.v6.tcp_header(frame, &config, socket.peer_mac, socket.peer_ip, id, length)?;
            let segment = &mut frame[start..start + length];
            segment[..TCP_HEADER].fill(0);
            put16(segment, 0, socket.local_port);
            put16(segment, 2, socket.peer_port);
            put32(segment, 4, sequence);
            put32(segment, 8, socket.receive_next);
            segment[12] = 5 << 4;
            segment[13] = flags;
            put16(segment, 14, window as u16);
            segment[TCP_HEADER..].copy_from_slice(payload);
            let sum = self.v6.tcp_sum(config.ip, socket.peer_ip, segment);
            put16(segment, 16, sum);
            Some(start + length)
        });
        if queued {
            let socket = &mut self.sockets[index];
            socket.window_end = socket.receive_next.wrapping_add(window as u32);
        }
        queued
    }

    /// Queues the confirmation of an end for a connection that has no slot any more.
    fn confirm_end(
        &mut self,
        ip: IpAddr,
        mac: [u8; 6],
        ports: (u16, u16),
        sequence: u32,
        acknowledgment: u32,
    ) {
        let (config, id) = (self.config, self.next_packet_id());
        self.queue.push(|frame| {
            let start = self.v6.tcp_header(frame, &config, mac, ip, id, TCP_HEADER)?;
            let segment = &mut frame[start..start + TCP_HEADER];
            segment.fill(0);
            put16(segment, 0, ports.0);
            put16(segment, 2, ports.1);
            put32(segment, 4, sequence);
            put32(segment, 8, acknowledgment);
            segment[12] = 5 << 4;
            segment[13] = TCP_ACK;
            let sum = self.v6.tcp_sum(config.ip, ip, segment);
            put16(segment, 16, sum);
            Some(start + TCP_HEADER)
        });
    }

    fn send_flags(&mut self, index: usize, flags: u8, sequence: u32) -> bool {
        self.send_segment(index, flags | TCP_ACK, sequence, 0..0)
    }

    fn send_ack(&mut self, index: usize) {
        self.send_flags(index, 0, self.sockets[index].send_next);
    }

    /// Drops a connection immediately and tells the peer.
    fn abort(&mut self, index: usize) {
        if !matches!(self.sockets[index].state, TcpState::Closed | TcpState::Listening)
            && self.sockets[index].peer_mac != [0; 6]
        {
            self.send_flags(index, TCP_RST, self.sockets[index].send_next);
        }
        self.sockets[index].state = TcpState::Closed;
        self.sockets[index].clear();
        self.sockets[index].local_port = 0;
        self.event = true;
    }

    /// Sends segments of at least this length that the peer has space for.
    fn send_segments(&mut self, index: usize, shortest: usize) {
        let now = self.now;
        loop {
            let socket = &self.sockets[index];
            if socket.state != TcpState::Established {
                return;
            }
            let length = socket.sendable(now);
            if length < shortest {
                return;
            }
            let (start, sequence) = (socket.in_flight, socket.send_next);
            if !self.send_segment(index, TCP_PSH | TCP_ACK, sequence, start..start + length) {
                return;
            }
            let socket = &mut self.sockets[index];
            socket.in_flight += length;
            socket.send_next = sequence.wrapping_add(length as u32);
            if start == 0 {
                socket.expect_answer(LastPacket::Data, now);
            }
        }
    }

    /// Sends what the peer has space for, or the end of the connection once all is
    /// received.
    fn send_next(&mut self, index: usize) {
        self.send_segments(index, 1);
        let now = self.now;
        let socket = &self.sockets[index];
        let sequence = socket.send_next;
        if socket.state == TcpState::Established
            && socket.close_pending
            && socket.has_sent_all()
            && self.send_flags(index, TCP_FIN, sequence)
        {
            let socket = &mut self.sockets[index];
            socket.send_next = sequence.wrapping_add(1);
            socket.state = if socket.peer_closed {
                TcpState::LastAck
            } else {
                TcpState::FinWait1
            };
            socket.expect_answer(LastPacket::Fin, now);
        }
    }

    /// Sends the first segment again that the peer has not confirmed.
    fn send_missing(&mut self, index: usize) {
        let socket = &self.sockets[index];
        let length = socket.in_flight.min(socket.mss());
        self.send_segment(index, TCP_PSH | TCP_ACK, socket.send_unacked, 0..length);
        self.sockets[index].last_tick = self.now;
    }

    fn connect_failed(&mut self, index: usize, result: i64) {
        let socket = &mut self.sockets[index];
        let peer = (socket.peer_ip, socket.peer_port);
        socket.state = TcpState::Closed;
        socket.clear();
        (socket.peer_ip, socket.peer_port) = peer;
        socket.local_port = 0;
        socket.connect_result = result;
        self.event = true;
    }

    fn start_syn(&mut self, index: usize) {
        let ip = self.sockets[index].peer_ip;
        if self.sockets[index].last_packet == LastPacket::Arp
            && self.sockets[index].peer_mac == [0; 6]
            && match ip {
                IpAddr::V4(ip) => self.known_mac(self.next_hop(ip.into())).is_none(),
                IpAddr::V6(ip) => self.v6.lookup(ip).is_none(),
            }
            && self.now.wrapping_sub(self.sockets[index].last_tick) < RETRANSMIT_TICKS
        {
            return;
        }
        let retry = self.sockets[index].last_packet == LastPacket::Syn;
        let Some(mac) = (match ip {
            IpAddr::V4(ip) => self.resolve(ip.into()),
            IpAddr::V6(ip) => self.resolve6(ip),
        }) else {
            self.sockets[index].last_packet = LastPacket::Arp;
            self.sockets[index].last_tick = self.now;
            return;
        };
        self.sockets[index].peer_mac = mac;
        let sequence = self.sockets[index].send_unacked;
        if self.send_segment(index, TCP_SYN, sequence, 0..0) {
            if retry {
                self.sockets[index].last_tick = self.now;
            } else {
                self.sockets[index].expect_answer(LastPacket::Syn, self.now);
            }
        } else {
            self.sockets[index].last_packet = LastPacket::Arp;
            self.sockets[index].last_tick = self.now;
        }
    }

    /// Repeats what the peer has not confirmed in time.
    fn retransmit(&mut self, index: usize) {
        let socket = &self.sockets[index];
        if socket.last_packet == LastPacket::None
            || self.now.wrapping_sub(socket.last_tick) < RETRANSMIT_TICKS
        {
            return;
        }
        if socket.retransmits >= MAX_RETRANSMITS {
            if socket.state == TcpState::SynSent {
                self.connect_failed(index, CONNECT_TIMEOUT);
            } else {
                self.abort(index);
            }
            return;
        }
        match socket.last_packet {
            LastPacket::None => {}
            LastPacket::Arp => {
                self.start_syn(index);
                self.sockets[index].retransmits += 1;
                return;
            }
            LastPacket::Syn => {
                self.start_syn(index);
                self.sockets[index].retransmits += 1;
                return;
            }
            LastPacket::SynAck => {
                let sequence = socket.send_unacked;
                self.send_flags(index, TCP_SYN | TCP_ACK, sequence);
            }
            LastPacket::Data => {
                let socket = &mut self.sockets[index];
                socket.recover = Some(socket.send_next);
                socket.congestion = socket.mss();
                self.send_missing(index);
            }
            LastPacket::Fin => {
                self.send_flags(index, TCP_FIN, socket.send_next.wrapping_sub(1));
            }
        }
        self.sockets[index].retransmits += 1;
        self.sockets[index].last_tick = self.now;
    }

    /// Continues all connections. Call this for every tick.
    pub fn poll(&mut self) {
        self.expire_network_apply();
        if self.automatic {
            self.advance_dhcp();
        }
        self.advance_time();
        for index in 0..MAX_SOCKETS {
            let socket = &self.sockets[index];
            if socket.owner.is_none()
                && socket.state != TcpState::Closed
                && self.now.wrapping_sub(socket.closed_tick) >= LINGER_TICKS
            {
                self.abort(index);
                continue;
            }
            if self.sockets[index].state == TcpState::SynSent {
                if socket.peer_ip.is_ipv4() && self.config.ip == 0 || self.link != Link::Up {
                    self.connect_failed(index, CONNECT_NO_ROUTE);
                    continue;
                }
                if self.now.wrapping_sub(self.sockets[index].connect_started)
                    > RETRANSMIT_TICKS * u64::from(MAX_RETRANSMITS) {
                    self.connect_failed(index, CONNECT_TIMEOUT);
                    continue;
                }
                if self.sockets[index].peer_mac == [0; 6]
                    || self.sockets[index].last_packet == LastPacket::None
                    || self.sockets[index].last_packet == LastPacket::Arp
                {
                    self.start_syn(index);
                }
            }
            self.send_next(index);
            self.retransmit(index);
            self.announce_space(index);
        }
    }

    /// Lets a peer continue that stopped because the receive buffer was full.
    fn announce_space(&mut self, index: usize) {
        if self.sockets[index].has_new_space() {
            self.send_ack(index);
        }
    }

    /// Starts the handshake for a new client on its own socket, so that the listener
    /// stays available. The normal retransmission timer resends a lost reply.
    fn open_connection(
        &mut self,
        ip: IpAddr,
        mac: [u8; 6],
        port: u16,
        local_port: u16,
        sequence: u32,
        peer_mss: usize,
    ) {
        let Some(initial) = self.initial_sequence() else {
            return;
        };
        let Some(index) = claim_for_listener(&mut self.sockets, local_port, ip.is_ipv6()) else {
            return;
        };
        let socket = &mut self.sockets[index];
        socket.peer_ip = ip;
        socket.peer_mac = mac;
        socket.peer_port = port;
        socket.peer_mss = peer_mss;
        socket.send_unacked = initial;
        socket.send_next = initial.wrapping_add(1);
        socket.receive_next = sequence.wrapping_add(1);
        socket.state = TcpState::SynReceived;
        socket.expect_answer(LastPacket::SynAck, self.now);
        self.send_flags(index, TCP_SYN | TCP_ACK, initial);
    }

    fn handle_tcp(&mut self, source_ip: IpAddr, segment: &[u8], source_mac: [u8; 6]) {
        if segment.len() < TCP_HEADER || self.v6.tcp_sum(self.config.ip, source_ip, segment) != 0 {
            return;
        }
        let header_length = usize::from(segment[12] >> 4) * 4;
        if !(TCP_HEADER..=segment.len()).contains(&header_length) {
            return;
        }
        let Some(peer_mss) = tcp_mss(segment, header_length) else {
            return;
        };
        let (source_port, destination_port) = (get16(segment, 0), get16(segment, 2));
        let (sequence, acknowledgment) = (get32(segment, 4), get32(segment, 8));
        let flags = segment[13];
        let window = usize::from(get16(segment, 14));
        let payload = &segment[header_length..];

        let connection = self.sockets.iter().position(|socket| {
            !matches!(socket.state, TcpState::Closed | TcpState::Listening)
                && socket.local_port == destination_port
                && socket.peer_ip == source_ip
                && socket.peer_port == source_port
        });
        let Some(index) = connection else {
            let kind = flags & (TCP_SYN | TCP_ACK | TCP_RST);
            if kind == TCP_SYN {
                self.open_connection(
                    source_ip,
                    source_mac,
                    source_port,
                    destination_port,
                    sequence,
                    peer_mss,
                );
            } else if kind == TCP_ACK && flags & TCP_FIN != 0 && payload.is_empty() {
                // Our end was confirmed first, and the connection is forgotten. The
                // peer keeps its own one until its end is confirmed too.
                let ports = (destination_port, source_port);
                let next = sequence.wrapping_add(1);
                self.confirm_end(source_ip, source_mac, ports, acknowledgment, next);
            }
            return;
        };
        if flags & TCP_RST != 0 {
            if self.sockets[index].state == TcpState::SynSent {
                if flags != (TCP_RST | TCP_ACK)
                    || !payload.is_empty()
                    || acknowledgment != self.sockets[index].send_next
                {
                    return;
                }
                self.connect_failed(index, CONNECT_REFUSED);
            } else {
                self.sockets[index].state = TcpState::Closed;
                self.sockets[index].clear();
                self.sockets[index].local_port = 0;
                self.event = true;
            }
            return;
        }
        let confirms_all = flags & TCP_ACK != 0
            && acknowledgment == self.sockets[index].send_next;
        match self.sockets[index].state {
            TcpState::SynSent => {
                if flags != (TCP_SYN | TCP_ACK)
                    || !payload.is_empty()
                    || acknowledgment != self.sockets[index].send_next
                {
                    return;
                }
                let socket = &mut self.sockets[index];
                socket.receive_next = sequence.wrapping_add(1);
                socket.send_unacked = acknowledgment;
                socket.peer_mss = peer_mss;
                socket.establish(window);
                self.send_ack(index);
            }
            TcpState::SynReceived => {
                if confirms_all && sequence == self.sockets[index].receive_next {
                    let socket = &mut self.sockets[index];
                    socket.send_unacked = acknowledgment;
                    socket.establish(window);
                } else {
                    if flags & TCP_SYN != 0 {
                        let sequence = self.sockets[index].send_unacked;
                        self.send_flags(index, TCP_SYN | TCP_ACK, sequence);
                    }
                    return;
                }
            }
            TcpState::Established => {
                if flags & TCP_SYN != 0 {
                    if flags == (TCP_SYN | TCP_ACK)
                        && acknowledgment == self.sockets[index].send_next
                        && sequence.wrapping_add(1) == self.sockets[index].receive_next
                    {
                        self.send_ack(index);
                    }
                    return;
                }
                let only = payload.is_empty() && flags & TCP_FIN == 0;
                if flags & TCP_ACK != 0
                    && self.sockets[index].acknowledge(acknowledgment, window, only, self.now)
                {
                    self.send_missing(index);
                }
            }
            TcpState::FinWait1 | TcpState::LastAck => {
                if confirms_all {
                    self.sockets[index].state = TcpState::Closed;
                    self.sockets[index].last_packet = LastPacket::None;
                }
                if self.sockets[index].state == TcpState::LastAck {
                    return;
                }
            }
            TcpState::Closed | TcpState::Listening => return,
        }
        // A peer that waits for space asks with an old number and no data.
        let asks = flags & (TCP_SYN | TCP_FIN) == 0
            && sequence != self.sockets[index].receive_next;
        if !payload.is_empty() || asks {
            self.sockets[index].store(sequence, payload);
            self.send_ack(index);
        }
        if flags & TCP_FIN != 0 {
            self.handle_fin(index, sequence.wrapping_add(payload.len() as u32));
        }
        if self.sockets[index].state == TcpState::Closed {
            self.sockets[index].local_port = 0;
        }
        // An answer can follow at once instead of at the next tick.
        self.send_next(index);
    }

    fn handle_fin(&mut self, index: usize, sequence: u32) {
        let socket = &mut self.sockets[index];
        if sequence == socket.receive_next && !socket.peer_closed {
            socket.receive_next = sequence.wrapping_add(1);
            socket.peer_closed = true;
            socket.close_pending = true;
            if socket.state == TcpState::FinWait1 {
                socket.state = TcpState::Closed;
                socket.local_port = 0;
                socket.last_packet = LastPacket::None;
            }
        }
        self.send_ack(index);
    }

    // --- TCP for programs -----------------------------------------------

    fn socket(&mut self, pid: u32, fd: u64) -> Option<(usize, &mut Socket)> {
        let index = usize::try_from(fd).ok()?;
        let socket = self.sockets.get_mut(index)?;
        (socket.owner == Some(pid)).then_some((index, socket))
    }

    pub fn open(&mut self, pid: u32) -> i64 {
        claim_socket(&mut self.sockets, pid).map_or(WOULD_BLOCK, |index| index as i64)
    }

    pub fn bind(&mut self, pid: u32, fd: u64, port: u16) -> i64 {
        let taken = port_held_by_other(&self.sockets, port, pid);
        match self.socket(pid, fd) {
            Some((_, socket)) if port != 0 => {
                if taken || socket.state != TcpState::Closed {
                    return ERROR;
                }
                socket.clear();
                socket.local_port = port;
                0
            }
            _ => INVALID,
        }
    }

    pub fn listen(&mut self, pid: u32, fd: u64) -> i64 {
        let Some((_, socket)) = self.socket(pid, fd) else {
            return INVALID;
        };
        if socket.state != TcpState::Closed || socket.local_port == 0 {
            return ERROR;
        }
        let port = socket.local_port;
        let family = socket.peer_ip;
        socket.clear();
        socket.peer_ip = family;
        socket.local_port = port;
        socket.state = TcpState::Listening;
        0
    }

    /// Returns the descriptor of the next established connection. The listener
    /// stays open.
    pub fn accept(&mut self, pid: u32, fd: u64) -> i64 {
        let Some((listener, socket)) = self.socket(pid, fd) else {
            return INVALID;
        };
        if socket.state != TcpState::Listening {
            return ERROR;
        }
        take_pending(&mut self.sockets, listener).map_or(WOULD_BLOCK, |index| index as i64)
    }

    /// Starts or queries an outgoing TCP connection without blocking.
    pub fn connect(&mut self, pid: u32, fd: u64, ip: u32, port: u16) -> i64 {
        self.connect_ip(pid, fd, v4(ip), port)
    }

    pub fn connect_ip(&mut self, pid: u32, fd: u64, ip: IpAddr, port: u16) -> i64 {
        let Ok(index) = usize::try_from(fd) else {
            return INVALID;
        };
        if !self.sockets.get(index).is_some_and(|socket| socket.owner == Some(pid))
            || ip.is_unspecified()
            || port == 0
        {
            return INVALID;
        }
        if self.sockets[index].state == TcpState::SynSent
            && (self.sockets[index].peer_ip.is_ipv4() && self.config.ip == 0 || self.link != Link::Up)
        {
            self.connect_failed(index, CONNECT_NO_ROUTE);
            return CONNECT_NO_ROUTE;
        }
        if self.sockets[index].state == TcpState::SynSent
            && self.now.wrapping_sub(self.sockets[index].connect_started)
                > RETRANSMIT_TICKS * u64::from(MAX_RETRANSMITS)
        {
            self.connect_failed(index, CONNECT_TIMEOUT);
            return CONNECT_TIMEOUT;
        }
        let socket = &self.sockets[index];
        if socket.state == TcpState::Closed && socket.connect_result != 0 {
            if socket.local_port == 0 && (socket.peer_ip, socket.peer_port) == (ip, port) {
                return socket.connect_result;
            }
            return ERROR;
        }
        if socket.state != TcpState::Closed {
            if (socket.peer_ip, socket.peer_port) != (ip, port) {
                return ERROR;
            }
            return match socket.state {
                TcpState::SynSent => WOULD_BLOCK,
                TcpState::Established => 0,
                _ => ERROR,
            };
        }
        if socket.local_port != 0 {
            return ERROR;
        }
        let no_route = self.link != Link::Up || match ip {
            IpAddr::V4(ip) => self.config.ip == 0 || !self.config.is_neighbor(ip.into()) && self.config.gateway == 0,
            IpAddr::V6(ip) => !self.v6.routable(ip),
        };
        if no_route {
            let socket = &mut self.sockets[index];
            socket.peer_ip = ip;
            socket.peer_port = port;
            self.connect_failed(index, CONNECT_NO_ROUTE);
            return CONNECT_NO_ROUTE;
        }
        let Some(local_port) = self.allocate_port() else {
            return WOULD_BLOCK;
        };
        let Some(initial) = self.initial_sequence() else {
            return ERROR;
        };
        let socket = &mut self.sockets[index];
        socket.clear();
        socket.owner = Some(pid);
        socket.pending = None;
        socket.local_port = local_port;
        socket.peer_ip = ip;
        socket.peer_port = port;
        socket.peer_mss = DEFAULT_TCP_MSS;
        socket.send_unacked = initial;
        socket.send_next = initial.wrapping_add(1);
        socket.connect_started = self.now;
        socket.connect_result = WOULD_BLOCK;
        socket.state = TcpState::SynSent;
        self.start_syn(index);
        WOULD_BLOCK
    }

    /// Stores data, and sends it at once if it fills a segment or if the peer has
    /// confirmed everything before. Other small pieces are collected until the next
    /// [`poll`](Self::poll) or confirmation.
    pub fn send(&mut self, pid: u32, fd: u64, bytes: &[u8]) -> i64 {
        let Some((index, socket)) = self.socket(pid, fd).filter(|_| bytes.len() <= MAX_IO) else {
            return INVALID;
        };
        if socket.state != TcpState::Established {
            return ERROR;
        }
        let end = socket.send_len + bytes.len();
        if socket.close_pending || socket.peer_closed || end > SEND_CAPACITY {
            return WOULD_BLOCK;
        }
        socket.send_buffer[socket.send_len..end].copy_from_slice(bytes);
        socket.send_len = end;
        // The rest of a longer piece can still grow to a full segment.
        let shortest = if socket.in_flight == 0 && end < socket.mss() { 1 } else { socket.mss() };
        self.send_segments(index, shortest);
        bytes.len() as i64
    }

    /// Returns zero when the peer has closed the connection.
    pub fn receive(&mut self, pid: u32, fd: u64, output: &mut [u8]) -> i64 {
        let Some((index, socket)) = self.socket(pid, fd).filter(|_| output.len() <= MAX_IO) else {
            return INVALID;
        };
        let length = output.len().min(socket.receive_len);
        if length != 0 {
            output[..length].copy_from_slice(&socket.receive_buffer[..length]);
            socket.receive_buffer.copy_within(length..socket.receive_len, 0);
            socket.receive_len -= length;
            self.announce_space(index);
            length as i64
        } else if socket.address_lost {
            ERROR
        } else if socket.peer_closed || socket.state == TcpState::Closed {
            0
        } else {
            WOULD_BLOCK
        }
    }

    pub fn close(&mut self, pid: u32, fd: u64) -> i64 {
        let now = self.now;
        let Some((index, socket)) = self.socket(pid, fd) else {
            return INVALID;
        };
        socket.owner = None;
        socket.closed_tick = now;
        match socket.state {
            TcpState::Established => {
                socket.close_pending = true;
                self.send_next(index);
            }
            TcpState::Listening => {
                self.abort(index);
                for waiting in 0..MAX_SOCKETS {
                    if self.sockets[waiting].pending == Some(index) {
                        self.abort(waiting);
                    }
                }
            }
            TcpState::Closed | TcpState::SynSent | TcpState::SynReceived => self.abort(index),
            TcpState::FinWait1 | TcpState::LastAck => {}
        }
        0
    }

    /// Closes every descriptor that an ending process still holds. Its connections
    /// are reset, because nothing remains to finish the exchange.
    pub fn release_process(&mut self, pid: u32) {
        for index in 0..MAX_SOCKETS {
            if self.sockets[index].owner == Some(pid) {
                self.abort(index);
                self.sockets[index].owner = None;
            }
        }
        for socket in &mut self.udp_sockets {
            if socket.belongs_to(pid) {
                *socket = udp::Socket::EMPTY;
            }
        }
        for entry in &mut self.pings {
            if entry.in_use && entry.owner == pid {
                *entry = PingEntry::EMPTY;
            }
        }
    }

    // --- Ping -----------------------------------------------------------

    fn ping_entry(&mut self, pid: u32, address: IpAddr) -> Option<usize> {
        if let Some(index) = self.pings.iter().position(|entry| entry.in_use && entry.owner == pid) {
            if self.pings[index].address != address {
                let identifier = self.next_ping_identifier();
                self.pings[index].start(pid, address, identifier);
            }
            return Some(index);
        }
        let index = self.pings.iter().position(|entry| !entry.in_use)?;
        let identifier = self.next_ping_identifier();
        self.pings[index].start(pid, address, identifier);
        Some(index)
    }

    fn queue_ping_request(&mut self, mac: [u8; 6], address: u32, identifier: u16, sequence: u16) -> bool {
        let config = self.config;
        let id = self.next_packet_id();
        self.queue.push(|frame| {
            let message = ping_message(identifier, sequence, false);
            let start = write_headers(
                frame,
                &config,
                mac,
                address,
                PROTOCOL_ICMP,
                id,
                message.len(),
            )?;
            frame[start..start + message.len()].copy_from_slice(&message);
            Some(start + message.len())
        })
    }

    /// Sends one fixed-size ICMP request. A repeated sequence retries the same
    /// request while its hardware address is being resolved.
    pub fn ping_send(&mut self, pid: u32, address: u32, sequence: u16) -> i64 {
        if address == 0 || !self.automatic && self.config.ip == 0 {
            return ERROR;
        }
        if self.automatic && self.config.ip == 0 {
            return WOULD_BLOCK;
        }
        if address != self.config.ip {
            if self.link != Link::Up
                || !self.config.is_neighbor(address) && self.config.gateway == 0
            {
                return ERROR;
            }
        }
        let Some(index) = self.ping_entry(pid, v4(address)) else {
            return ERROR;
        };
        let (identifier, requested) = {
            let entry = &mut self.pings[index];
            (entry.identifier, entry.request(sequence).is_some())
        };
        if !requested {
            return ERROR;
        }
        if address == self.config.ip {
            let reply = ping_message(identifier, sequence, true);
            self.handle_ping_reply(v4(address), &reply);
            return 0;
        }
        let Some(mac) = self.resolve(address) else {
            return WOULD_BLOCK;
        };
        if self.queue_ping_request(mac, address, identifier, sequence) { 0 } else { WOULD_BLOCK }
    }

    /// Takes the next answered sequence belonging to this process.
    pub fn ping_receive(&mut self, pid: u32) -> i64 {
        let Some(entry) = self.pings.iter_mut().find(|entry| entry.in_use && entry.owner == pid)
        else {
            return WOULD_BLOCK;
        };
        entry.take_answer().map_or(WOULD_BLOCK, |sequence| i64::from(sequence))
    }

    // --- UDP ------------------------------------------------------------

    fn handle_udp(&mut self, source_ip: u32, segment: &[u8]) {
        let Some(datagram) = parse_udp(source_ip, self.config.ip, segment) else {
            return;
        };
        if datagram.destination_port == sntp::SERVER_PORT {
            match self.time.receive(
                datagram.source_ip,
                datagram.source_port,
                datagram.destination_port,
                datagram.payload,
                self.now,
            ) {
                sntp::Received::Date(seconds) => {
                    self.wall.set(seconds, self.wall_now);
                    self.event = true;
                }
                sntp::Received::Error => self.event = true,
                sntp::Received::Ignored | sntp::Received::Address(_) => {}
            }
            return;
        }
        let peer = (datagram.source_ip, datagram.source_port);
        let bound = |socket: &&mut udp::Socket, peer| {
            socket.in_use && !socket.v6
                && socket.local_port == datagram.destination_port
                && (socket.peer_ip, socket.peer_port) == peer
        };
        // A connected socket comes before one that takes datagrams from anyone.
        for wanted in [peer, (0, 0)] {
            if let Some(socket) = self.udp_sockets.iter_mut().find(|socket| bound(socket, wanted)) {
                socket.enqueue(v4(peer.0), peer.1, datagram.payload);
                return;
            }
        }
    }

    fn udp_socket(&mut self, pid: u32, fd: u64) -> Option<&mut udp::Socket> {
        let index = usize::try_from(fd.checked_sub(UDP_FD_BASE)?).ok()?;
        self.udp_sockets
            .get_mut(index)
            .filter(|socket| socket.belongs_to(pid))
    }

    pub fn udp_open(&mut self, pid: u32) -> i64 {
        let Some(index) = self.udp_sockets.iter().position(|socket| !socket.in_use) else {
            return WOULD_BLOCK;
        };
        self.udp_sockets[index] = udp::Socket::EMPTY;
        self.udp_sockets[index].in_use = true;
        self.udp_sockets[index].owner = pid;
        (UDP_FD_BASE + index as u64) as i64
    }

    pub fn udp_bind(&mut self, pid: u32, fd: u64, port: u16) -> i64 {
        if self.automatic && port == dhcp::CLIENT_PORT || port == sntp::SERVER_PORT {
            return ERROR;
        }
        let taken = self
            .udp_sockets
            .iter()
            .any(|socket| socket.in_use && socket.local_port == port);
        match self.udp_socket(pid, fd) {
            Some(socket) if port != 0 => {
                if taken || socket.local_port != 0 {
                    return ERROR;
                }
                socket.local_port = port;
                0
            }
            _ => INVALID,
        }
    }

    pub fn udp_connect(&mut self, pid: u32, fd: u64, ip: u32, port: u16) -> i64 {
        match self.udp_socket(pid, fd) {
            Some(socket) if !socket.v6 && ip != 0 && port != 0 => {
                if socket.local_port == 0 {
                    return ERROR;
                }
                (socket.peer_ip, socket.peer_port) = (ip, port);
                0
            }
            _ => INVALID,
        }
    }

    /// Sends to the connected peer. Would block while its address is unknown.
    pub fn udp_send(&mut self, pid: u32, fd: u64, bytes: &[u8]) -> i64 {
        let Some(socket) = self
            .udp_socket(pid, fd)
            .filter(|_| bytes.len() <= udp::MAX_PAYLOAD)
        else {
            return INVALID;
        };
        if socket.v6 {
            let endpoint = (socket.local_port, socket.peer6, socket.peer_port);
            return self.send_udp6(endpoint, bytes);
        }
        let (local_port, ip, port) = (socket.local_port, socket.peer_ip, socket.peer_port);
        if local_port == 0 || ip == 0 || port == 0 {
            return ERROR;
        }
        if self.automatic && self.config.ip == 0 {
            return WOULD_BLOCK;
        }
        let Some(mac) = self.resolve(ip) else {
            return WOULD_BLOCK;
        };
        let source = Endpoint { mac: self.config.mac, ip: self.config.ip, port: local_port };
        let destination = Endpoint { mac, ip, port };
        let id = self.next_packet_id();
        let queued = self
            .queue
            .push(|frame| frame::encode_udp(frame, source, destination, id, bytes));
        if queued {
            bytes.len() as i64
        } else {
            WOULD_BLOCK
        }
    }

    pub fn udp_receive(&mut self, pid: u32, fd: u64, output: &mut [u8]) -> i64 {
        let Some(socket) = self.udp_socket(pid, fd).filter(|_| output.len() <= MAX_IO) else {
            return INVALID;
        };
        if socket.local_port == 0 {
            return ERROR;
        }
        socket
            .receive(output)
            .map_or(WOULD_BLOCK, |(length, _, _)| length as i64)
    }

    pub fn udp_close(&mut self, pid: u32, fd: u64) -> i64 {
        self.udp_socket(pid, fd).map_or(INVALID, |socket| {
            *socket = udp::Socket::EMPTY;
            0
        })
    }
}

impl Socket {
    fn expect_answer(&mut self, packet: LastPacket, now: u64) {
        self.last_packet = packet;
        self.last_tick = now;
        self.retransmits = 0;
    }
}

/// Writes the Ethernet and IPv4 headers and returns where the content begins, or
/// `None` if `length` bytes do not fit behind them.
fn write_headers(
    frame: &mut [u8; MAX_FRAME],
    config: &Config,
    destination_mac: [u8; 6],
    destination_ip: u32,
    protocol: u8,
    id: u16,
    length: usize,
) -> Option<usize> {
    const START: usize = ETHERNET_HEADER + IPV4_HEADER;
    if START + length > MAX_FRAME {
        return None;
    }
    frame[..START].fill(0);
    frame[..6].copy_from_slice(&destination_mac);
    frame[6..12].copy_from_slice(&config.mac);
    put16(frame, 12, 0x0800);
    let ip = &mut frame[ETHERNET_HEADER..START];
    ip[0] = 0x45;
    put16(ip, 2, (IPV4_HEADER + length) as u16);
    put16(ip, 4, id);
    put16(ip, 6, 0x4000); // do not fragment
    ip[8] = 64;
    ip[9] = protocol;
    put32(ip, 12, config.ip);
    put32(ip, 16, destination_ip);
    let sum = checksum::ipv4(ip);
    put16(ip, 10, sum);
    Some(START)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    const ME: Config = Config {
        mac: [2, 0, 0, 0, 0, 1],
        ip: 0x0a00_020f,
        netmask: 0xffff_ff00,
        gateway: 0x0a00_0202,
    };
    const PEER: u32 = 0x0a00_0205;
    const PEER_MAC: [u8; 6] = [2, 0, 0, 0, 0, 5];
    const FAR: u32 = 0x0808_0808;
    const PID: u32 = 7;
    const INITIAL_SEQUENCE: u32 = 0x1357_9bdf;
    const NEXT: u32 = INITIAL_SEQUENCE + 1;

    fn fixed_random() -> Option<u32> {
        Some(INITIAL_SEQUENCE)
    }

    fn no_random() -> Option<u32> {
        None
    }

    fn stack() -> std::boxed::Box<Stack> {
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.configure(ME);
        stack.set_random_source(fixed_random);
        stack
    }

    // Router discovery runs independently of the exchanges under test.
    fn solicitation(frame: &[u8]) -> bool {
        get16(frame, 12) == 0x86dd && frame[20] == 58 && frame[54] == 133
    }

    fn sent(stack: &mut Stack) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        while let Some(frame) = stack.frame_to_send().map(<[u8]>::to_vec) {
            stack.frame_sent();
            if !solicitation(&frame) {
                frames.push(frame);
            }
        }
        frames
    }

    /// Flags, sequence, acknowledgment and content of all queued segments.
    fn segments(stack: &mut Stack) -> Vec<(u8, u32, u32, Vec<u8>)> {
        sent(stack)
            .iter()
            .map(|frame| {
                assert_eq!(frame[..6], PEER_MAC);
                let ip = parse_ipv4(&frame[14..]).unwrap();
                assert_eq!((ip.source_ip, ip.destination_ip, ip.protocol), (ME.ip, PEER, 6));
                assert_eq!(checksum::tcp(ME.ip, PEER, ip.payload), 0);
                let segment = ip.payload;
                (segment[13], get32(segment, 4), get32(segment, 8), segment[20..].to_vec())
            })
            .collect()
    }

    fn ip_frame(source_ip: u32, protocol: u8, content: &[u8]) -> Vec<u8> {
        let from = Config { mac: PEER_MAC, ip: source_ip, ..ME };
        let mut frame = [0; MAX_FRAME];
        let start = write_headers(&mut frame, &from, ME.mac, ME.ip, protocol, 1, content.len()).unwrap();
        frame[start..start + content.len()].copy_from_slice(content);
        frame[..start + content.len()].to_vec()
    }

    fn ping_reply(request: &[u8]) -> Vec<u8> {
        let mut reply = request.to_vec();
        reply[0] = 0;
        reply[1] = 0;
        put16(&mut reply, 2, 0);
        let sum = checksum::ipv4(&reply);
        put16(&mut reply, 2, sum);
        reply
    }

    fn deliver(stack: &mut Stack, port: u16, sequence: u32, acknowledgment: u32, flags: u8, data: &[u8]) {
        let acknowledgment = if acknowledgment == NEXT {
            stack.sockets.iter().find(|socket| {
                !matches!(socket.state, TcpState::Closed | TcpState::Listening | TcpState::SynSent)
                    && socket.local_port == 80
                    && socket.peer_port == port
            }).map_or(acknowledgment, |socket| socket.send_next)
        } else {
            acknowledgment
        };
        let options = if flags & TCP_SYN != 0 { 4 } else { 0 };
        let mut segment = std::vec![0; TCP_HEADER + options];
        put16(&mut segment, 0, port);
        put16(&mut segment, 2, 80);
        put32(&mut segment, 4, sequence);
        put32(&mut segment, 8, acknowledgment);
        segment[12] = (((TCP_HEADER + options) / 4) as u8) << 4;
        segment[13] = flags;
        put16(&mut segment, 14, 0xffff);
        if options != 0 {
            segment[20] = 2;
            segment[21] = 4;
            put16(&mut segment, 22, MAX_TCP_PAYLOAD as u16);
        }
        segment.extend_from_slice(data);
        let sum = checksum::tcp(PEER, ME.ip, &segment);
        put16(&mut segment, 16, sum);
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_TCP, &segment));
    }

    fn active_stack() -> std::boxed::Box<Stack> {
        let mut stack = stack();
        stack.set_link(Link::Up);
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        let _ = sent(&mut stack);
        stack
    }

    fn deliver_active(
        stack: &mut Stack,
        fd: u64,
        sequence: u32,
        acknowledgment: u32,
        flags: u8,
        data: &[u8],
        mss: Option<u16>,
    ) {
        let socket = &stack.sockets[fd as usize];
        let local_port = socket.local_port;
        let options = if mss.is_some() { 4 } else { 0 };
        let header_length = TCP_HEADER + options;
        let mut segment = std::vec![0; header_length];
        put16(&mut segment, 0, 80);
        put16(&mut segment, 2, local_port);
        put32(&mut segment, 4, sequence);
        put32(&mut segment, 8, acknowledgment);
        segment[12] = ((header_length / 4) as u8) << 4;
        segment[13] = flags;
        put16(&mut segment, 14, 0xffff);
        if let Some(mss) = mss {
            segment[20] = 2;
            segment[21] = 4;
            put16(&mut segment, 22, mss);
        }
        segment.extend_from_slice(data);
        let sum = checksum::tcp(PEER, ME.ip, &segment);
        put16(&mut segment, 16, sum);
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_TCP, &segment));
    }

    fn start_active(stack: &mut Stack) -> (u64, u32, u16) {
        let fd = stack.open(PID) as u64;
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        let frames = sent(stack);
        assert_eq!(frames.len(), 1);
        let segment = &frames[0][34..];
        assert_eq!(segment[13], TCP_SYN);
        (fd, get32(segment, 4), get16(segment, 0))
    }

    fn listen(stack: &mut Stack) -> u64 {
        let listener = stack.open(PID) as u64;
        assert_eq!((stack.bind(PID, listener, 80), stack.listen(PID, listener)), (0, 0));
        listener
    }

    /// A connection from port 1000 whose next byte has sequence number 501.
    fn connect(stack: &mut Stack) -> u64 {
        let listener = listen(stack);
        deliver(stack, 1000, 500, 0, TCP_SYN, b"");
        let initial = stack.sockets[1].send_unacked;
        assert_eq!(segments(stack), [(TCP_SYN | TCP_ACK, initial, 501, Vec::new())]);
        stack.sockets[1].send_unacked = INITIAL_SEQUENCE;
        stack.sockets[1].send_next = NEXT;
        deliver(stack, 1000, 501, NEXT, TCP_ACK, b"");
        let connection = stack.accept(PID, listener);
        assert!(connection > 0);
        connection as u64
    }

    #[test]
    fn new_connections_use_the_supplied_random_source() {
        let mut stack = active_stack();
        let (fd, initial, _) = start_active(&mut stack);
        assert_eq!(initial, INITIAL_SEQUENCE);
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        assert_eq!(stack.sockets[fd as usize].send_unacked, INITIAL_SEQUENCE);

        let mut unavailable = active_stack();
        unavailable.set_random_source(no_random);
        let fd = unavailable.open(PID) as u64;
        assert_eq!(unavailable.connect(PID, fd, PEER, 80), ERROR);
        assert!(sent(&mut unavailable).is_empty());
    }

    #[test]
    fn active_handshake_checks_ack_and_then_carries_data() {
        let mut stack = active_stack();
        let (fd, initial, local_port) = start_active(&mut stack);
        assert!((PORT_BASE..=u16::MAX).contains(&local_port));
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        deliver_active(&mut stack, fd, 700, initial.wrapping_add(2), TCP_SYN | TCP_ACK, b"", Some(100));
        assert_eq!(stack.sockets[fd as usize].state, TcpState::SynSent);
        assert!(sent(&mut stack).is_empty());
        deliver_active(&mut stack, fd, 700, initial.wrapping_add(1), TCP_ACK, b"", Some(100));
        assert_eq!(stack.sockets[fd as usize].state, TcpState::SynSent);
        deliver_active(&mut stack, fd, 700, initial.wrapping_add(1), TCP_SYN | TCP_ACK, b"", Some(100));
        assert_eq!(stack.connect(PID, fd, PEER, 80), 0);
        assert_eq!(stack.sockets[fd as usize].receive_next, 701);
        assert_eq!(stack.sockets[fd as usize].peer_mss, 100);
        assert_eq!(segments(&mut stack), [(TCP_ACK, initial.wrapping_add(1), 701, Vec::new())]);
        deliver_active(&mut stack, fd, 701, initial.wrapping_add(1), TCP_ACK | TCP_PSH, b"abc", None);
        assert_eq!(segments(&mut stack), [(TCP_ACK, initial.wrapping_add(1), 704, Vec::new())]);
        assert_eq!(stack.send(PID, fd, &[b'x'; 250]), 250);
        stack.poll();
        let data = segments(&mut stack);
        assert_eq!(data.iter().map(|segment| segment.3.len()).collect::<Vec<_>>(), [100, 100, 50]);
        assert_eq!(stack.close(PID, fd), 0);
    }

    #[test]
    fn active_refusal_requires_a_valid_ack_and_is_remembered() {
        let mut stack = active_stack();
        let (fd, initial, _) = start_active(&mut stack);
        deliver_active(&mut stack, fd, 700, initial, TCP_RST, b"", None);
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        deliver_active(&mut stack, fd, 700, initial.wrapping_add(1) ^ 1, TCP_RST | TCP_ACK, b"", None);
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        deliver_active(&mut stack, fd, 700, initial.wrapping_add(1), TCP_RST | TCP_ACK, b"", None);
        assert_eq!(stack.connect(PID, fd, PEER, 80), CONNECT_REFUSED);
        assert_eq!(stack.connect(PID, fd, PEER, 80), CONNECT_REFUSED);
        assert_eq!(stack.connect(PID, fd, FAR, 80), ERROR);
        assert_eq!(stack.sockets[fd as usize].local_port, 0);
        assert_eq!(stack.close(PID, fd), 0);
    }

    #[test]
    fn lost_syn_is_repeated_and_active_open_times_out() {
        let mut stack = active_stack();
        let (fd, initial, _) = start_active(&mut stack);
        for repetition in 1..=u64::from(MAX_RETRANSMITS) {
            stack.set_time(repetition * RETRANSMIT_TICKS);
            stack.poll();
            let frames = segments(&mut stack);
            assert_eq!(frames.len(), 1, "repetition {repetition}");
            assert_eq!((frames[0].0, frames[0].1), (TCP_SYN, initial));
        }
        stack.set_time(RETRANSMIT_TICKS * u64::from(MAX_RETRANSMITS) + 1);
        stack.poll();
        assert_eq!(stack.connect(PID, fd, PEER, 80), CONNECT_TIMEOUT);
        assert_eq!(stack.connect(PID, fd, PEER, 80), CONNECT_TIMEOUT);
    }

    #[test]
    fn active_syn_waits_for_arp_and_then_sends_without_another_call() {
        let mut stack = stack();
        stack.set_link(Link::Up);
        let fd = stack.open(PID) as u64;
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        let frames = sent(&mut stack);
        assert_eq!(frames.len(), 1);
        assert_eq!(get16(&frames[0], 12), 0x0806);
        stack.poll();
        assert!(sent(&mut stack).is_empty(), "ARP is not repeated every poll");
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        stack.poll();
        let frames = segments(&mut stack);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, TCP_SYN);
    }

    #[test]
    fn active_offlink_syn_waits_for_the_gateway() {
        let mut stack = stack();
        stack.set_link(Link::Up);
        let fd = stack.open(PID) as u64;
        assert_eq!(stack.connect(PID, fd, FAR, 80), WOULD_BLOCK);
        let frames = sent(&mut stack);
        assert_eq!(frames.len(), 1);
        assert_eq!(get32(&frames[0], 38), ME.gateway);
        stack.poll();
        assert!(sent(&mut stack).is_empty());
        stack.receive_frame(&arp(ME.gateway, PEER_MAC, ME.ip, 2));
        stack.poll();
        let frames = sent(&mut stack);
        assert_eq!(frames.len(), 1);
        assert_eq!(&frames[0][..6], &PEER_MAC);
        let ip = parse_ipv4(&frames[0][14..]).unwrap();
        assert_eq!(ip.destination_ip, FAR);
        assert_eq!(ip.payload[13], TCP_SYN);
    }

    #[test]
    fn active_sequence_numbers_wrap_and_mss_is_bounded() {
        let mut stack = active_stack();
        let (fd, _, _) = start_active(&mut stack);
        stack.sockets[fd as usize].send_unacked = u32::MAX;
        stack.sockets[fd as usize].send_next = 0;
        deliver_active(&mut stack, fd, u32::MAX - 10, 0, TCP_SYN | TCP_ACK, b"", Some(u16::MAX));
        let _ = segments(&mut stack);
        assert_eq!(stack.sockets[fd as usize].peer_mss, MAX_TCP_PAYLOAD);
        stack.sockets[fd as usize].peer_mss = 4;
        assert_eq!(stack.send(PID, fd, b"abcdef"), 6);
        stack.poll();
        let data = segments(&mut stack);
        assert_eq!((data[0].1, data[0].3.len()), (0, 4));
        assert_eq!((data[1].1, data[1].3.len()), (4, 2));
        deliver_active(&mut stack, fd, u32::MAX - 9, 6, TCP_ACK, b"", None);
        assert!(stack.sockets[fd as usize].has_sent_all());
    }

    #[test]
    fn connections_to_the_own_address_stay_inside() {
        let mut stack = active_stack();
        let listener = listen(&mut stack);
        let client = stack.open(PID) as u64;
        assert_eq!(stack.connect(PID, client, ME.ip, 80), WOULD_BLOCK);
        assert!(sent(&mut stack).is_empty());
        assert_eq!(stack.connect(PID, client, ME.ip, 80), 0);
        let server = stack.accept(PID, listener) as u64;

        let mut buffer = [0; 16];
        for (from, to) in [(client, server), (server, client)] {
            assert_eq!(stack.send(PID, from, b"hello"), 5);
            stack.poll();
            assert!(sent(&mut stack).is_empty());
            assert_eq!(stack.receive(PID, to, &mut buffer), 5);
            assert_eq!(&buffer[..5], b"hello");
        }
        assert_eq!(stack.close(PID, client), 0);
        stack.poll();
        assert!(sent(&mut stack).is_empty());
        assert_eq!(stack.receive(PID, server, &mut buffer), 0);
    }

    #[test]
    fn frames_from_outside_cannot_use_the_own_address() {
        let mut stack = active_stack();
        listen(&mut stack);
        let mut segment = [0; TCP_HEADER];
        put16(&mut segment, 0, 1000);
        put16(&mut segment, 2, 80);
        segment[12] = 5 << 4;
        segment[13] = TCP_SYN;
        let sum = checksum::tcp(ME.ip, ME.ip, &segment);
        put16(&mut segment, 16, sum);
        stack.receive_frame(&ip_frame(ME.ip, PROTOCOL_TCP, &segment));
        assert!(sent(&mut stack).is_empty());
        assert!(stack.sockets.iter().all(|socket| socket.state != TcpState::SynReceived));
    }

    #[test]
    fn active_route_errors_are_distinct_and_persistent() {
        let mut stack = active_stack();
        stack.configure(Config { gateway: 0, ..ME });
        let fd = stack.open(PID) as u64;
        assert_eq!(stack.connect(PID, fd, FAR, 80), CONNECT_NO_ROUTE);
        assert_eq!(stack.connect(PID, fd, FAR, 80), CONNECT_NO_ROUTE);
        assert_eq!(stack.close(PID, fd), 0);
        let fd = stack.open(PID) as u64;
        assert_eq!(stack.connect(PID, fd, PEER, 80), WOULD_BLOCK);
        stack.set_link(Link::Down);
        assert_eq!(stack.connect(PID, fd, PEER, 80), CONNECT_NO_ROUTE);
        assert_eq!(stack.connect(PID, u64::MAX, PEER, 80), INVALID);
    }

    #[test]
    fn active_close_and_process_release_work_in_syn_sent() {
        let mut stack = active_stack();
        let (fd, _, _) = start_active(&mut stack);
        assert_eq!(stack.close(PID, fd), 0);
        assert!(stack.sockets[fd as usize].is_free());
        let _ = sent(&mut stack);
        let (fd, _, _) = start_active(&mut stack);
        stack.release_process(PID);
        assert_eq!(stack.connect(PID, fd, PEER, 80), INVALID);
    }

    #[test]
    fn ipv6_on_link_before_dhcp_echo_datagrams_and_streams() {
        let mut a = stack();
        let mut b = stack();
        a.configure_network(NetworkConfig::automatic(ME.mac, None));
        b.configure(Config { mac: PEER_MAC, ..ME });
        a.set_link(Link::Up);
        b.set_link(Link::Up);
        sent(&mut a);
        let (src, dst) = (a.address6(), b.address6());
        assert_eq!(src, "fe80::ff:fe00:1".parse::<Ipv6Addr>().unwrap());
        assert_eq!(a.ping_send6(PID, dst, 42), WOULD_BLOCK);
        let mut ns = sent(&mut a).pop().unwrap();
        assert_eq!(&ns[..6], &[0x33, 0x33, 0xff, 0, 0, 5]);
        assert_eq!(ns[54], 135);
        for end in 0..ns.len() { b.receive_frame(&ns[..end]); }
        ns[21] = 254;
        b.receive_frame(&ns);
        assert!(sent(&mut b).is_empty());
        ns[21] = 255;
        b.receive_frame(&ns);
        let na = sent(&mut b).pop().unwrap();
        assert_eq!(na[54], 136);
        a.receive_frame(&na);
        assert_eq!(a.ping_send6(PID, dst, 42), 0);
        let mut echo = sent(&mut a).pop().unwrap();
        echo[62] ^= 1;
        b.receive_frame(&echo);
        assert!(sent(&mut b).is_empty());
        echo[62] ^= 1;
        b.receive_frame(&echo);
        a.receive_frame(&sent(&mut b).pop().unwrap());
        assert_eq!(a.ping_receive(PID), 42);
        let mut data = [0; 32];
        let x = a.udp_open(PID) as u64;
        let y = b.udp_open(PID) as u64;
        assert_eq!(a.bind6(PID, x, src, 81), 0);
        assert_eq!(b.bind6(PID, y, dst, 82), 0);
        assert_eq!(a.udp_connect6(PID, x, dst, 82), 0);
        assert_eq!(b.udp_connect6(PID, y, src, 81), 0);
        assert_eq!(a.udp_connect(PID, x, PEER, 82), INVALID);
        assert_eq!(a.udp_send(PID, x, &[0; 1453]), INVALID);
        assert_eq!(a.udp_send(PID, x, b"hello"), 5);
        let packet = sent(&mut a).pop().unwrap();
        let mut bad = packet.clone();
        bad[60..62].fill(0);
        b.receive_frame(&bad);
        assert_eq!(b.udp_receive(PID, y, &mut data), WOULD_BLOCK);
        b.receive_frame(&packet);
        assert_eq!(b.udp_receive6(PID, y, &mut data[..17]), INVALID);
        assert_eq!(b.udp_receive6(PID, y, &mut data), 23);
        assert_eq!(data[..16], src.octets());
        assert_eq!(get16(&data, 16), 81);
        assert_eq!(&data[18..23], b"hello");
        let listener = b.open(PID) as u64;
        assert_eq!(b.bind6(PID, listener, dst, 80), 0);
        assert_eq!(b.listen(PID, listener), 0);
        let client = a.open(PID) as u64;
        assert_eq!(a.connect_ip(PID, client, dst.into(), 80), WOULD_BLOCK);
        for _ in 0..2 {
            for packet in sent(&mut a) { b.receive_frame(&packet); }
            for packet in sent(&mut b) { a.receive_frame(&packet); }
        }
        let server = b.accept(PID, listener) as u64;
        assert_eq!(b.peer6(PID, server).unwrap().0, src);
        a.drop_connections(); // IPv4 changed, but the IPv6 stream must survive.
        assert_eq!(a.send(PID, client, b"request"), 7);
        for packet in sent(&mut a) { b.receive_frame(&packet); }
        assert_eq!(b.receive(PID, server, &mut data), 7);
        assert_eq!(&data[..7], b"request");
        assert_eq!(b.send(PID, server, b"response"), 8);
        for packet in sent(&mut b) { a.receive_frame(&packet); }
        assert_eq!(a.receive(PID, client, &mut data), 8);
        assert_eq!(&data[..8], b"response");
    }

    #[test]
    fn ipv6_config_is_one_unicast_prefix() {
        let settings = NetworkConfig::parse("address: dhcp\naddress6: fd42::1/64\n", ME.mac).unwrap();
        assert_eq!(settings.address6.unwrap(), "fd42::1".parse::<Ipv6Addr>().unwrap());
        for bad in ["ff02::1/64", "::/64", "::ffff:127.0.0.1/64", "fd42::1/48"] {
            assert!(NetworkConfig::parse(&std::format!("address: dhcp\naddress6: {bad}\n"), ME.mac).is_err());
        }
    }

    #[test]
    fn settings_are_read_from_text() {
        let text = "address: 192.168.178.36/24\r\n\ngateway: 192.168.178.1\n";
        let config = NetworkConfig::parse(text, ME.mac).ok().map(|settings| settings.config).unwrap();
        assert_eq!((config.ip, config.gateway), (0xc0a8_b224, 0xc0a8_b201));
        assert_eq!((config.netmask, config.mac), (0xffff_ff00, ME.mac));
        for text in ["", "address: 1.2.3.4", "address: 1.2.3/24", "address: 1.2.3.4.5/24",
            "address: 1.2.3.256/24", "address: 1.2.3.4/31", "adress: 1.2.3.4/24"] {
            assert_eq!(NetworkConfig::parse(text, ME.mac).ok().map(|settings| settings.config), None, "{text}");
        }
    }

    #[test]
    fn target_sources_are_prepared_in_order() {
        let mut stack = std::boxed::Box::new(Stack::new());
        let calls = std::cell::RefCell::new(Vec::new());
        stack.prepare(
            fixed_random,
            || {
                calls.borrow_mut().push("time");
                123
            },
            || {
                calls.borrow_mut().push("clock");
                456_789
            },
        );
        assert_eq!((stack.now, stack.wall_now), (123, 456_789));
        assert_eq!(&*calls.borrow(), &["time", "clock"]);
        assert_eq!(
            stack.random_source.and_then(|source| source()),
            Some(INITIAL_SEQUENCE)
        );
    }

    #[test]
    fn event_notification_is_consumed_once() {
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.set_link(Link::Up);
        let mut notifications = 0;
        stack.notify_event(|| notifications += 1);
        stack.notify_event(|| notifications += 1);
        assert_eq!(notifications, 1);
    }

    #[test]
    fn programs_can_ask_about_the_link_and_traffic() {
        let mut stack = stack();
        assert_eq!(stack.info().link, Link::Missing as u32);
        stack.set_link(Link::Up);
        assert!(stack.take_event());
        stack.set_link(Link::Up);
        assert!(!stack.take_event(), "nothing new");
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 1));
        assert_eq!((stack.info().received, stack.info().sent), (1, 0));
        sent(&mut stack);
        assert_eq!((stack.info().sent, stack.info().ip), (2, ME.ip)); // RS and ARP reply
    }

    #[test]
    fn a_new_stack_is_all_zero() {
        // Otherwise 450 KiB of buffers would be part of the kernel image.
        static mut STACK: Stack = Stack::new();
        let bytes = unsafe {
            core::slice::from_raw_parts((&raw const STACK).cast::<u8>(), size_of::<Stack>())
        };
        assert!(bytes.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_request_is_answered_and_the_connection_closed() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        assert_eq!(stack.receive(PID, fd, &mut [0; 8]), WOULD_BLOCK);
        deliver(&mut stack, 1000, 501, NEXT, TCP_ACK | TCP_PSH, b"GET");
        assert_eq!(segments(&mut stack), [(TCP_ACK, NEXT, 504, Vec::new())]);
        let mut buffer = [0; 2];
        assert_eq!(stack.receive(PID, fd, &mut buffer), 2);
        assert_eq!(stack.receive(PID, fd, &mut buffer), 1);
        assert_eq!(&buffer, b"TE");

        // The end waits until both segments are confirmed.
        assert_eq!(stack.send(PID, fd, &[b'x'; 2000]), 2000);
        assert_eq!(stack.close(PID, fd), 0);
        stack.poll();
        let data = segments(&mut stack);
        assert_eq!((data.len(), data[0].1, data[0].3.len()), (2, NEXT, MAX_TCP_PAYLOAD));
        assert_eq!((data[1].1, data[1].3.len()), (NEXT + 1460, 540));
        deliver(&mut stack, 1000, 504, NEXT + 1460, TCP_ACK, b"");
        assert!(segments(&mut stack).is_empty());
        deliver(&mut stack, 1000, 504, NEXT + 2000, TCP_ACK, b"");
        assert_eq!(segments(&mut stack), [(TCP_FIN | TCP_ACK, NEXT + 2000, 504, Vec::new())]);
        deliver(&mut stack, 1000, 504, NEXT + 2001, TCP_ACK | TCP_FIN, b"");
        assert!(stack.sockets[fd as usize].is_free());
        assert_eq!(stack.receive(PID, fd, &mut buffer), INVALID);
    }

    #[test]
    fn an_end_that_follows_the_confirmation_of_ours_is_confirmed_too() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        assert_eq!(stack.close(PID, fd), 0);
        stack.poll();
        assert_eq!(segments(&mut stack), [(TCP_FIN | TCP_ACK, NEXT, 501, Vec::new())]);
        deliver(&mut stack, 1000, 501, NEXT + 1, TCP_ACK, b"");
        assert!(stack.sockets[fd as usize].is_free());

        deliver(&mut stack, 1000, 501, NEXT + 1, TCP_ACK | TCP_FIN, b"");
        assert_eq!(segments(&mut stack), [(TCP_ACK, NEXT + 1, 502, Vec::new())]);
    }

    #[test]
    fn closed_connections_to_the_own_address_leave_no_descriptor_in_use() {
        for client_first in [true, false] {
            let mut stack = active_stack();
            let listener = listen(&mut stack);
            let client = stack.open(PID) as u64;
            assert_eq!(stack.connect(PID, client, ME.ip, 80), WOULD_BLOCK);
            assert!(sent(&mut stack).is_empty());
            assert_eq!(stack.connect(PID, client, ME.ip, 80), 0);
            let server = stack.accept(PID, listener) as u64;

            let order = if client_first { [client, server] } else { [server, client] };
            for fd in order {
                assert_eq!(stack.close(PID, fd), 0);
                stack.poll();
                assert!(sent(&mut stack).is_empty());
            }
            assert_eq!(stack.sockets.iter().filter(|socket| !socket.is_free()).count(), 1);
        }
    }

    #[test]
    fn a_peer_that_closes_first_gets_the_rest_and_the_end() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        deliver(&mut stack, 1000, 501, NEXT, TCP_ACK | TCP_FIN, b"bye");
        assert_eq!(
            segments(&mut stack),
            [
                (TCP_ACK, NEXT, 504, Vec::new()),
                (TCP_ACK, NEXT, 505, Vec::new()),
                (TCP_FIN | TCP_ACK, NEXT, 505, Vec::new()),
            ]
        );
        let mut buffer = [0; 8];
        assert_eq!(stack.receive(PID, fd, &mut buffer), 3);
        assert_eq!(stack.receive(PID, fd, &mut buffer), 0);
        assert_eq!(stack.send(PID, fd, b"late"), ERROR);
        deliver(&mut stack, 1000, 505, NEXT + 1, TCP_ACK, b"");
        assert_eq!(stack.sockets[fd as usize].state, TcpState::Closed);
    }

    #[test]
    fn lost_data_is_repeated_until_the_peer_counts_as_gone() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        stack.send(PID, fd, b"data");
        stack.poll();
        let data = (TCP_PSH | TCP_ACK, NEXT, 501, b"data".to_vec());
        assert_eq!(segments(&mut stack), [data.clone()]);
        stack.set_time(RETRANSMIT_TICKS - 1);
        stack.poll();
        assert_eq!(segments(&mut stack), []);
        for repetition in 1..=u64::from(MAX_RETRANSMITS) {
            stack.set_time(repetition * RETRANSMIT_TICKS);
            stack.poll();
            assert_eq!(segments(&mut stack), [data.clone()]);
        }
        stack.take_event();
        stack.set_time(1000 + 2 * RETRANSMIT_TICKS);
        stack.poll();
        assert_eq!(segments(&mut stack)[0].0, TCP_RST | TCP_ACK);
        assert!(stack.take_event());
        assert_eq!(stack.receive(PID, fd, &mut [0; 1]), 0);
    }

    #[test]
    fn repeated_and_overlapping_data_is_stored_once() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        deliver(&mut stack, 1000, 501, NEXT, TCP_ACK, b"abc");
        deliver(&mut stack, 1000, 501, NEXT, TCP_ACK, b"abc");
        deliver(&mut stack, 1000, 502, NEXT, TCP_ACK, b"bcde");
        deliver(&mut stack, 1000, 510, NEXT, TCP_ACK, b"gap");
        assert!(segments(&mut stack).iter().skip(2).all(|segment| segment.2 == 506));
        let mut buffer = [0; 16];
        assert_eq!(stack.receive(PID, fd, &mut buffer), 5);
        assert_eq!(&buffer[..5], b"abcde");

        // Too much data is not confirmed, so the peer sends it again.
        for part in 0..12u32 {
            deliver(&mut stack, 1000, 506 + part * 1460, NEXT, TCP_ACK, &[1; 1460]);
            let _ = segments(&mut stack);
        }
        assert_eq!(stack.sockets[fd as usize].receive_next, 506 + 11 * 1460);
    }

    #[test]
    fn a_waiting_peer_learns_about_free_space() {
        fn window(stack: &mut Stack) -> Option<u16> {
            let mut window = None;
            while let Some(frame) = stack.frame_to_send() {
                window = Some(u16::from_be_bytes([frame[48], frame[49]]));
                stack.frame_sent();
            }
            window
        }
        let mut stack = stack();
        let fd = connect(&mut stack);
        let mut sequence = 501;
        for _ in 0..RECEIVE_CAPACITY / 1024 {
            deliver(&mut stack, 1000, sequence, NEXT, TCP_ACK, &[1; 1024]);
            sequence += 1024;
        }
        assert_eq!(window(&mut stack), Some(0));
        deliver(&mut stack, 1000, sequence - 1, NEXT, TCP_ACK, b"");
        assert_eq!(window(&mut stack), Some(0), "the peer asks again");

        let mut buffer = [0; MAX_IO];
        for _ in 0..3 {
            assert_eq!(stack.receive(PID, fd, &mut buffer), MAX_IO as i64);
            assert_eq!(window(&mut stack), None, "too little to mention");
        }
        assert_eq!(stack.receive(PID, fd, &mut buffer), MAX_IO as i64);
        assert_eq!(window(&mut stack), Some(4 * MAX_IO as u16));
        deliver(&mut stack, 1000, sequence, NEXT, TCP_ACK, b"more");
        assert_eq!(window(&mut stack), Some(4 * MAX_IO as u16 - 4));
    }

    #[test]
    fn full_segments_leave_at_once_and_small_pieces_are_collected() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        let lengths = |stack: &mut Stack| -> Vec<_> {
            segments(stack).iter().map(|segment| segment.3.len()).collect()
        };
        stack.send(PID, fd, b"abc");
        assert_eq!(lengths(&mut stack), [3], "nothing else is on its way");
        stack.send(PID, fd, b"def");
        stack.send(PID, fd, b"ghi");
        assert_eq!(lengths(&mut stack), []);
        stack.poll();
        assert_eq!(lengths(&mut stack), [6], "at the next tick at the latest");
        stack.send(PID, fd, b"jkl");
        deliver(&mut stack, 1000, 501, NEXT + 9, TCP_ACK, b"");
        assert_eq!(lengths(&mut stack), [3], "or after a confirmation");
        stack.send(PID, fd, &[1; 2000]);
        assert_eq!(lengths(&mut stack), [1460]);
        assert_eq!(stack.close(PID, fd), 0);
        assert_eq!(lengths(&mut stack), [540], "the rest");
        deliver(&mut stack, 1000, 501, NEXT + 2012, TCP_ACK, b"");
        assert_eq!(lengths(&mut stack), [0], "and the end");
    }

    #[test]
    fn a_partly_received_segment_continues_where_the_peer_is() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        stack.send(PID, fd, b"abcdef");
        assert_eq!(segments(&mut stack), [(TCP_PSH | TCP_ACK, NEXT, 501, b"abcdef".to_vec())]);
        deliver(&mut stack, 1000, 501, NEXT + 2, TCP_ACK, b"");
        stack.set_time(RETRANSMIT_TICKS);
        stack.poll();
        assert_eq!(segments(&mut stack), [(TCP_PSH | TCP_ACK, NEXT + 2, 501, b"cdef".to_vec())]);
        deliver(&mut stack, 1000, 501, NEXT + 6, TCP_ACK, b"");
        assert!(stack.sockets[fd as usize].has_sent_all());
        // Impossible confirmations are ignored.
        deliver(&mut stack, 1000, 501, NEXT + 7, TCP_ACK, b"");
        assert_eq!(stack.sockets[fd as usize].send_unacked, NEXT + 6);
    }

    /// Like `deliver`, with the space that the peer has.
    fn confirm(stack: &mut Stack, acknowledgment: u32, window: u16) {
        let mut segment = std::vec![0; TCP_HEADER];
        put16(&mut segment, 0, 1000);
        put16(&mut segment, 2, 80);
        put32(&mut segment, 4, 501);
        put32(&mut segment, 8, acknowledgment);
        segment[12] = 5 << 4;
        segment[13] = TCP_ACK;
        put16(&mut segment, 14, window);
        let sum = checksum::tcp(PEER, ME.ip, &segment);
        put16(&mut segment, 16, sum);
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_TCP, &segment));
    }

    fn fill(stack: &mut Stack, fd: u64) -> u32 {
        while stack.send(PID, fd, &[7; MAX_IO]) > 0 {}
        stack.sockets[fd as usize].send_unacked
    }

    #[test]
    fn several_segments_are_on_their_way_but_not_more_than_the_peer_takes() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        confirm(&mut stack, NEXT, 4000);
        let start = fill(&mut stack, fd);
        let sizes: Vec<usize> = segments(&mut stack).iter().map(|segment| segment.3.len()).collect();
        assert_eq!(sizes, [1460, 1460], "a rest of 1080 bytes waits");
        confirm(&mut stack, start + 1460, 0);
        assert!(segments(&mut stack).is_empty());
        confirm(&mut stack, start + 2920, 0);
        stack.set_time(RETRANSMIT_TICKS - 1);
        stack.poll();
        assert!(segments(&mut stack).is_empty());
        for round in 1..=u64::from(MAX_RETRANSMITS) + 5 {
            stack.set_time(round * RETRANSMIT_TICKS);
            stack.poll();
            let asked = segments(&mut stack);
            assert_eq!((asked.len(), asked[0].1, asked[0].3.len()), (1, start + 2920, 1));
            confirm(&mut stack, start + 2920, 0);
        }
        confirm(&mut stack, start + 2920, 3000);
        assert_eq!(segments(&mut stack)[0].1, start + 2920, "continues at once");
    }

    #[test]
    fn a_lost_segment_is_repeated_after_three_equal_confirmations() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        let start = fill(&mut stack, fd);
        stack.poll();
        assert_eq!(segments(&mut stack).len(), 4);
        for _ in 0..2 {
            confirm(&mut stack, start, 0xffff);
            assert!(segments(&mut stack).is_empty());
        }
        confirm(&mut stack, start, 0xffff);
        let repeated = segments(&mut stack);
        assert_eq!((repeated.len(), repeated[0].1), (1, start));
        // The second one is missing too.
        confirm(&mut stack, start + 1460, 0xffff);
        assert_eq!(segments(&mut stack)[0].1, start + 1460);
    }

    /// A peer behind a network that loses frames in both directions.
    #[test]
    fn all_data_arrives_over_a_bad_network() {
        const TOTAL: usize = 100_000;
        for seed in 1..=40u32 {
            let mut state = seed.wrapping_mul(0x9e37_79b9);
            let mut chance = move |percent: u32| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state % 100 < percent
            };
            let content = |index: usize| (index * 7 + index / 251) as u8;
            let mut stack = stack();
            let fd = connect(&mut stack);
            let start = stack.sockets[fd as usize].send_unacked;
            let mut arrived = std::vec![false; TOTAL];
            let (mut written, mut next, mut now) = (0, 0, 0);
            while next < TOTAL {
                now += 1;
                assert!(now < 60_000, "seed {seed}: stuck at {next}");
                stack.set_time(now);
                while written < TOTAL {
                    let end = (written + 700).min(TOTAL);
                    let part: Vec<u8> = (written..end).map(content).collect();
                    if stack.send(PID, fd, &part) != part.len() as i64 {
                        break;
                    }
                    written = end;
                }
                stack.poll();
                for (_, sequence, _, data) in segments(&mut stack) {
                    if chance(15) {
                        continue;
                    }
                    let offset = sequence.wrapping_sub(start) as usize;
                    for (index, byte) in data.iter().enumerate() {
                        assert_eq!(*byte, content(offset + index), "seed {seed}");
                        arrived[offset + index] = true;
                    }
                    while next < TOTAL && arrived[next] {
                        next += 1;
                    }
                    if !chance(15) {
                        let window = if chance(5) { 0 } else { 6000 };
                        confirm(&mut stack, start.wrapping_add(next as u32), window);
                    }
                }
            }
        }
    }

    #[test]
    fn a_listener_accepts_several_clients_and_ignores_unfinished_handshakes() {
        let mut stack = stack();
        let listener = listen(&mut stack);
        for port in [1001, 1002, 1003, 1002] {
            deliver(&mut stack, port, 500, 0, TCP_SYN, b"");
        }
        assert_eq!(stack.accept(PID, listener), WOULD_BLOCK);
        deliver(&mut stack, 1002, 501, NEXT, TCP_ACK, b"");
        deliver(&mut stack, 1003, 501, NEXT, TCP_ACK, b"");
        let first = stack.accept(PID, listener);
        let second = stack.accept(PID, listener);
        assert!(first > 0 && second > 0 && first != second);
        assert_eq!(stack.accept(PID, listener), WOULD_BLOCK);
        assert_eq!(stack.accept(PID, first as u64), ERROR);
        assert_eq!(stack.accept(PID + 1, listener), INVALID);

        assert_eq!(stack.close(PID, first as u64), 0);
        assert_eq!(stack.close(PID, listener), 0);
        let half_open = stack.sockets.iter().find(|socket| socket.pending == Some(listener as usize));
        assert!(half_open.is_some_and(Socket::is_free));
        assert_eq!(stack.receive(PID, second as u64, &mut [0; 1]), WOULD_BLOCK);
        stack.release_process(PID);
        assert_eq!(stack.receive(PID, second as u64, &mut [0; 1]), INVALID);
    }

    #[test]
    fn waiting_connections_are_limited_per_listener() {
        let mut table = [Socket::EMPTY; MAX_PENDING + 3];
        table[0].owner = Some(1);
        table[0].local_port = 80;
        table[0].state = TcpState::Listening;
        assert!(claim_for_listener(&mut table, 23, false).is_none());
        for _ in 0..MAX_PENDING {
            let index = claim_for_listener(&mut table, 80, false).unwrap();
            assert_eq!(table[index].owner, Some(1));
            table[index].state = TcpState::SynReceived;
        }
        assert!(claim_for_listener(&mut table, 80, false).is_none());
        table[1].state = TcpState::Closed;
        assert_eq!(claim_for_listener(&mut table, 80, false), Some(1));
    }

    #[test]
    fn descriptors_and_ports_belong_to_one_process() {
        let mut table = [Socket::EMPTY; 2];
        assert_eq!(claim_socket(&mut table, 1), Some(0));
        table[0].local_port = 80;
        assert!(port_held_by_other(&table, 80, 2));
        assert!(!port_held_by_other(&table, 80, 1));
        assert_eq!(claim_socket(&mut table, 2), Some(1));
        assert_eq!(claim_socket(&mut table, 3), None);
        // A closed descriptor is reused only after its connection has ended.
        table[0].owner = None;
        table[0].state = TcpState::LastAck;
        assert_eq!(claim_socket(&mut table, 3), None);
        table[0].state = TcpState::Closed;
        assert_eq!(claim_socket(&mut table, 3), Some(0));
    }

    fn arp(sender: u32, mac: [u8; 6], target: u32, operation: u16) -> [u8; 42] {
        let mut frame = [0; 42];
        frame::encode_arp(&mut frame, mac, sender, [0xff; 6], [0; 6], target, operation);
        frame
    }

    #[test]
    fn neighbors_that_talk_to_others_do_not_displace_known_ones() {
        let mut stack = stack();
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 1));
        let reply = &sent(&mut stack)[0];
        assert_eq!((&reply[..6], get16(reply, 20)), (&PEER_MAC[..], 2));
        assert_eq!(&reply[22..32], &[&ME.mac[..], &ME.ip.to_be_bytes()].concat());

        for host in 100..150 {
            stack.receive_frame(&arp(0x0a00_0200 + host, [host as u8; 6], ME.gateway, 1));
        }
        assert!(sent(&mut stack).is_empty());
        assert_eq!(stack.known_mac(PEER), Some(PEER_MAC));
        assert_eq!(stack.known_mac(0x0a00_0264), None);
        // Known neighbors may get a new address, and new ones replace the oldest.
        stack.receive_frame(&arp(PEER, [9; 6], ME.gateway, 1));
        assert_eq!(stack.known_mac(PEER), Some([9; 6]));
        for host in 0..NEIGHBORS as u32 {
            stack.receive_frame(&arp(0x0a00_0264 + host, [host as u8; 6], ME.ip, 2));
        }
        assert_eq!(stack.known_mac(PEER), None);
        assert_eq!(stack.known_mac(0x0a00_0264), Some([0; 6]));
    }

    #[test]
    fn datagrams_wait_for_the_address_of_the_next_machine() {
        let mut stack = stack();
        let fd = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_send(PID, fd, b"x"), ERROR);
        assert_eq!((stack.udp_bind(PID, fd, 5000), stack.udp_connect(PID, fd, FAR, 53)), (0, 0));
        assert_eq!(stack.udp_send(PID, fd, b"question"), WOULD_BLOCK);
        let request = &sent(&mut stack)[0];
        assert_eq!((get16(request, 20), get32(request, 38)), (1, ME.gateway));

        stack.receive_frame(&arp(ME.gateway, PEER_MAC, ME.ip, 2));
        assert_eq!(stack.udp_send(PID, fd, b"question"), 8);
        let frame = &sent(&mut stack)[0];
        assert_eq!(frame[..6], PEER_MAC);
        let datagram = super::super::ipv4::parse(&frame[14..]).unwrap();
        assert_eq!((datagram.destination_ip, datagram.payload), (FAR, &b"question"[..]));

        let me = Endpoint { mac: ME.mac, ip: ME.ip, port: 5000 };
        let far = Endpoint { mac: PEER_MAC, ip: FAR, port: 53 };
        let mut answer = [0; 64];
        for (ip, port) in [(FAR, 54), (FAR + 1, 53), (FAR, 53)] {
            let from = Endpoint { ip, port, ..far };
            let length = frame::encode_udp(&mut answer, from, me, 1, b"answer").unwrap();
            stack.receive_frame(&answer[..length]);
        }
        let mut buffer = [0; 16];
        assert_eq!(stack.udp_receive(PID, fd, &mut buffer), 6);
        assert_eq!(&buffer[..6], b"answer");
        assert_eq!(stack.udp_receive(PID, fd, &mut buffer), WOULD_BLOCK, "from another port");
    }

    #[test]
    fn udp_descriptors_do_not_collide_with_tcp_descriptors() {
        let mut stack = stack();
        let descriptors: Vec<_> = (0..5).map(|_| stack.udp_open(PID)).collect();
        assert_eq!(descriptors, [12, 13, 14, 15, WOULD_BLOCK]);
        assert_eq!(stack.udp_receive(PID, 12, &mut [0; 1]), ERROR);
        assert_eq!(stack.udp_bind(PID, 12, 9), 0);
        assert_eq!(stack.udp_bind(PID, 13, 9), ERROR);
        assert_eq!(stack.udp_close(PID + 1, 12), INVALID);
        assert_eq!(stack.udp_close(PID, 12), 0);
        for fd in [11, 12, 16, u64::MAX] {
            assert_eq!(stack.udp_close(PID, fd), INVALID);
        }
    }

    #[test]
    fn a_ping_is_answered_with_its_own_content() {
        let mut stack = stack();
        let mut request = b"\x08\0\0\0\x12\x34\0\x01abcdefg".to_vec();
        let sum = checksum::ipv4(&request);
        put16(&mut request, 2, sum);
        stack.receive_frame(&ip_frame(FAR, PROTOCOL_ICMP, &request));
        let frame = &sent(&mut stack)[0];
        assert_eq!(frame[..6], PEER_MAC, "back the way it came");
        let ip = parse_ipv4(&frame[14..]).unwrap();
        assert_eq!((ip.destination_ip, ip.protocol, ip.payload[0]), (FAR, PROTOCOL_ICMP, 0));
        assert_eq!((checksum::ipv4(ip.payload), &ip.payload[4..]), (0, &request[4..]));

        request[9] ^= 1;
        stack.receive_frame(&ip_frame(FAR, PROTOCOL_ICMP, &request));
        assert!(sent(&mut stack).is_empty(), "damaged");
    }

    #[test]
    fn ping_requests_have_valid_headers_and_answers_match_once() {
        let mut stack = stack();
        stack.set_link(Link::Up);
        assert_eq!(stack.ping_send(PID, PEER, 0), WOULD_BLOCK);
        let arp_request = &sent(&mut stack)[0];
        assert_eq!(get16(arp_request, 20), 1);
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        assert_eq!(stack.ping_send(PID, PEER, 0), 0);
        let frames = sent(&mut stack);
        let request = &frames[0];
        let ip = parse_ipv4(&request[14..]).unwrap();
        assert_eq!((ip.source_ip, ip.destination_ip, ip.protocol), (ME.ip, PEER, PROTOCOL_ICMP));
        assert_eq!(checksum::ipv4(&request[14..34]), 0);
        assert_eq!(ip.payload.len(), 8 + PING_PAYLOAD);
        assert_eq!((ip.payload[0], ip.payload[1]), (8, 0));
        assert_eq!(checksum::ipv4(ip.payload), 0);
        assert_eq!(
            &ip.payload[8..],
            &ping_payload(get16(ip.payload, 4), get16(ip.payload, 6))
        );

        let mut reply = ping_reply(ip.payload);
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_ICMP, &reply));
        assert_eq!(stack.ping_receive(PID), 0);
        assert_eq!(stack.ping_receive(PID), WOULD_BLOCK);
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_ICMP, &reply));
        assert_eq!(stack.ping_receive(PID), WOULD_BLOCK, "duplicates are ignored");

        reply[8] ^= 1;
        put16(&mut reply, 2, 0);
        let sum = checksum::ipv4(&reply);
        put16(&mut reply, 2, sum);
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_ICMP, &reply));
        assert_eq!(stack.ping_receive(PID), WOULD_BLOCK, "payload must match");
    }

    #[test]
    fn ping_replies_reject_every_mismatch_and_process_cleanup() {
        let mut stack = stack();
        stack.set_link(Link::Up);
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        assert_eq!(stack.ping_send(PID, PEER, 9), 0);
        let frames = sent(&mut stack);
        let ip = parse_ipv4(&frames[0][14..]).unwrap();
        let identifier = get16(ip.payload, 4);
        let reply = ping_reply(ip.payload);
        for (at, value) in [(4, identifier ^ 1), (6, 10)] {
            let mut wrong = reply.clone();
            put16(&mut wrong, at, value);
            put16(&mut wrong, 2, 0);
            let sum = checksum::ipv4(&wrong);
            put16(&mut wrong, 2, sum);
            stack.receive_frame(&ip_frame(PEER, PROTOCOL_ICMP, &wrong));
        }
        let mut wrong_source = reply.clone();
        stack.receive_frame(&ip_frame(FAR, PROTOCOL_ICMP, &wrong_source));
        wrong_source[2] ^= 1;
        stack.receive_frame(&ip_frame(PEER, PROTOCOL_ICMP, &wrong_source));
        assert_eq!(stack.ping_receive(PID), WOULD_BLOCK);

        stack.receive_frame(&ip_frame(PEER, PROTOCOL_ICMP, &reply));
        assert_eq!(stack.ping_receive(PID + 1), WOULD_BLOCK);
        assert_eq!(stack.ping_receive(PID), 9);
        stack.release_process(PID);
        assert_eq!(stack.ping_receive(PID), WOULD_BLOCK);
        assert!(stack.pings.iter().all(|entry| !entry.in_use));
    }

    #[test]
    fn ping_table_is_bounded_and_new_addresses_start_empty() {
        let mut stack = stack();
        stack.set_link(Link::Up);
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        for pid in 1..=MAX_PING as u32 {
            assert_eq!(stack.ping_send(pid, PEER, pid as u16), 0);
        }
        assert_eq!(stack.ping_send(MAX_PING as u32 + 1, PEER, 1), ERROR);
        assert_eq!(stack.ping_send(1, FAR, 2), WOULD_BLOCK);
        assert_eq!(stack.pings[0].address, v4(FAR));
        assert!(stack.pings[0].requests.iter().all(|request| request.state == PING_FREE || request.sequence == 2));
        stack.release_process(1);
        assert_eq!(stack.ping_send(MAX_PING as u32 + 1, PEER, 1), 0);
    }

    #[test]
    fn ping_send_rejects_missing_network_and_supports_loopback() {
        let mut stack = std::boxed::Box::new(Stack::new());
        assert_eq!(stack.ping_send(PID, PEER, 1), ERROR);
        stack.configure(ME);
        assert_eq!(stack.ping_send(PID, ME.ip, 1), 0, "local reply needs no NIC");
        assert_eq!(stack.ping_receive(PID), 1);
        assert_eq!(stack.ping_send(PID, PEER, 1), ERROR, "no adapter");
        stack.set_link(Link::Up);
        assert_eq!(stack.ping_send(PID, 0, 1), ERROR);
        stack.configure(Config { gateway: 0, ..ME });
        assert_eq!(stack.ping_send(PID, FAR, 1), ERROR, "no route");
        let mut automatic = std::boxed::Box::new(Stack::new());
        automatic.configure_network(NetworkConfig::automatic(ME.mac, None));
        assert_eq!(automatic.ping_send(PID, PEER, 1), WOULD_BLOCK, "DHCP pending");
    }

    #[test]
    fn a_full_queue_only_delays_data() {
        let mut stack = stack();
        let fd = connect(&mut stack);
        for _ in 0..QUEUE_LENGTH + 4 {
            stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 1));
        }
        assert_eq!(stack.send(PID, fd, b"data"), 4);
        stack.poll();
        let waiting = sent(&mut stack);
        assert_eq!(waiting.len(), QUEUE_LENGTH);
        assert!(waiting.iter().all(|frame| get16(frame, 12) == 0x0806));
        stack.poll();
        assert_eq!(segments(&mut stack), [(TCP_PSH | TCP_ACK, NEXT, 501, b"data".to_vec())]);
    }

    #[test]
    fn frames_for_others_and_damaged_ones_are_ignored() {
        let mut stack = stack();
        listen(&mut stack);
        for frame in [&[][..], &[0; 13], &[0xff; 60]] {
            stack.receive_frame(frame);
        }
        let mut other = ip_frame(PEER, PROTOCOL_TCP, &[0; 20]);
        stack.receive_frame(&other);
        other[33] ^= 1; // another destination, and a wrong header checksum
        stack.receive_frame(&other);
        assert!(sent(&mut stack).is_empty());
        assert!(stack.sockets[1..].iter().all(|socket| socket.state == TcpState::Closed));
    }

    const DHCP_SERVER: u32 = 0x0a00_0202;
    const DHCP_SERVER_MAC: [u8; 6] = [2, 0, 0, 0, 0, 2];
    const LEASE_IP: u32 = 0x0a00_022a;

    fn automatic_stack(fallback: bool) -> std::boxed::Box<Stack> {
        let text = if fallback {
            "address: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.2.2"
        } else {
            "address: dhcp"
        };
        let settings = NetworkConfig::parse(text, ME.mac).unwrap();
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.configure_network(settings);
        stack.set_random_source(fixed_random);
        stack.set_link(Link::Up);
        stack
    }

    fn dhcp_option(packet: &mut [u8; 512], at: &mut usize, code: u8, value: &[u8]) {
        assert!(*at + value.len() + 2 < packet.len());
        packet[*at] = code;
        packet[*at + 1] = value.len() as u8;
        packet[*at + 2..*at + 2 + value.len()].copy_from_slice(value);
        *at += value.len() + 2;
    }

    /// A server reply to one emitted DHCP transaction.
    fn dhcp_reply(xid: u32, kind: u8, ip: u32) -> Vec<u8> {
        let mut packet = [0; 512];
        packet[0] = 2;
        packet[1] = 1;
        packet[2] = 6;
        packet[4..8].copy_from_slice(&xid.to_be_bytes());
        packet[16..20].copy_from_slice(&ip.to_be_bytes());
        packet[28..34].copy_from_slice(&ME.mac);
        packet[236..240].copy_from_slice(&[99, 130, 83, 99]);
        let mut at = 240;
        dhcp_option(&mut packet, &mut at, 53, &[kind]);
        dhcp_option(&mut packet, &mut at, 54, &DHCP_SERVER.to_be_bytes());
        if ip != 0 {
            dhcp_option(&mut packet, &mut at, 50, &ip.to_be_bytes());
        }
        dhcp_option(&mut packet, &mut at, 1, &0xffff_ff00u32.to_be_bytes());
        dhcp_option(&mut packet, &mut at, 3, &DHCP_SERVER.to_be_bytes());
        dhcp_option(&mut packet, &mut at, 6, &0x0a00_0204u32.to_be_bytes());
        dhcp_option(&mut packet, &mut at, 51, &100u32.to_be_bytes());
        dhcp_option(&mut packet, &mut at, 58, &50u32.to_be_bytes());
        dhcp_option(&mut packet, &mut at, 59, &80u32.to_be_bytes());
        packet[at] = 255;
        at += 1;
        let source = Endpoint { mac: DHCP_SERVER_MAC, ip: DHCP_SERVER, port: dhcp::SERVER_PORT };
        let destination = Endpoint {
            mac: [0xff; 6],
            ip: dhcp::BROADCAST_IP,
            port: dhcp::CLIENT_PORT,
        };
        let mut frame = [0; MAX_FRAME];
        let length = frame::encode_udp(&mut frame, source, destination, 1, &packet[..at]).unwrap();
        frame[..length].to_vec()
    }

    fn dhcp_type(frame: &[u8]) -> u8 {
        let ip = parse_ipv4(&frame[14..]).unwrap();
        let datagram = parse_udp(ip.source_ip, ip.destination_ip, ip.payload).unwrap();
        assert_eq!(&datagram.payload[240..242], &[53, 1]);
        datagram.payload[242]
    }

    fn dhcp_xid(frame: &[u8]) -> u32 {
        let ip = parse_ipv4(&frame[14..]).unwrap();
        let datagram = parse_udp(ip.source_ip, ip.destination_ip, ip.payload).unwrap();
        u32::from_be_bytes(datagram.payload[4..8].try_into().unwrap())
    }

    /// Completes a lease, triggering a retransmission if necessary.
    fn lease(stack: &mut Stack) {
        let mut discovery = sent(stack);
        if discovery.is_empty() {
            let now = stack.now + 20 * dhcp::TICK_RATE;
            stack.set_time(now);
            stack.poll();
            discovery = sent(stack);
        }
        assert_eq!(discovery.len(), 1);
        let offer = dhcp_reply(dhcp_xid(&discovery[0]), 2, LEASE_IP);
        stack.receive_frame(&offer);
        let request = sent(stack);
        assert_eq!(request.len(), 1);
        assert_eq!(dhcp_type(&request[0]), 3);
        let ack = dhcp_reply(dhcp_xid(&request[0]), 5, LEASE_IP);
        stack.receive_frame(&ack);
        assert!(stack.has_dhcp_lease());
        assert_eq!(stack.config().ip, LEASE_IP);
        assert!(sent(stack).is_empty());
    }

    fn ip_frame_to(
        source_ip: u32,
        source_mac: [u8; 6],
        destination_ip: u32,
        protocol: u8,
        content: &[u8],
    ) -> Vec<u8> {
        let from = Config { mac: source_mac, ip: source_ip, ..ME };
        let mut frame = [0; MAX_FRAME];
        let start = write_headers(
            &mut frame,
            &from,
            ME.mac,
            destination_ip,
            protocol,
            1,
            content.len(),
        )
        .unwrap();
        frame[start..start + content.len()].copy_from_slice(content);
        frame[..start + content.len()].to_vec()
    }

    fn deliver_tcp_at(
        stack: &mut Stack,
        source_ip: u32,
        source_mac: [u8; 6],
        destination_ip: u32,
        port: u16,
        sequence: u32,
        acknowledgment: u32,
        flags: u8,
    ) {
        let acknowledgment = if acknowledgment == NEXT {
            stack.sockets.iter().find(|socket| {
                !matches!(socket.state, TcpState::Closed | TcpState::Listening | TcpState::SynSent)
                    && socket.local_port == port
                    && socket.peer_port == 1000
            }).map_or(acknowledgment, |socket| socket.send_next)
        } else {
            acknowledgment
        };
        let options = if flags & TCP_SYN != 0 { 4 } else { 0 };
        let mut segment = std::vec![0; TCP_HEADER + options];
        put16(&mut segment, 0, 1000);
        put16(&mut segment, 2, port);
        put32(&mut segment, 4, sequence);
        put32(&mut segment, 8, acknowledgment);
        segment[12] = (((TCP_HEADER + options) / 4) as u8) << 4;
        segment[13] = flags;
        put16(&mut segment, 14, 0xffff);
        if options != 0 {
            segment[20] = 2;
            segment[21] = 4;
            put16(&mut segment, 22, MAX_TCP_PAYLOAD as u16);
        }
        let sum = checksum::tcp(source_ip, destination_ip, &segment);
        put16(&mut segment, 16, sum);
        let frame = ip_frame_to(source_ip, source_mac, destination_ip, PROTOCOL_TCP, &segment);
        stack.receive_frame(&frame);
    }

    fn listen_on(stack: &mut Stack, port: u16) -> u64 {
        let listener = stack.open(PID) as u64;
        assert_eq!((stack.bind(PID, listener, port), stack.listen(PID, listener)), (0, 0));
        listener
    }

    fn connect_at(stack: &mut Stack, ip: u32) -> u64 {
        let listener = listen_on(stack, 80);
        deliver_tcp_at(stack, PEER, PEER_MAC, ip, 80, 500, 0, TCP_SYN);
        sent(stack);
        deliver_tcp_at(stack, PEER, PEER_MAC, ip, 80, 501, NEXT, TCP_ACK);
        let connection = stack.accept(PID, listener);
        assert!(connection > 0);
        connection as u64
    }

    fn assert_address_loss(stack: &mut Stack, connection: u64, listener: u64, udp: u64) {
        assert_eq!(stack.config().ip, 0);
        assert_eq!(stack.sockets[connection as usize].state, TcpState::Closed);
        assert_eq!(stack.receive(PID, connection, &mut [0; 1]), ERROR);
        assert_eq!(stack.sockets[listener as usize].state, TcpState::Listening);
        assert_eq!(stack.udp_receive(PID, udp, &mut [0; 1]), WOULD_BLOCK);
        assert_eq!(stack.udp_sockets[(udp - UDP_FD_BASE) as usize].local_port, 5000);
    }

    #[test]
    fn automatic_settings_and_bad_fallback_text() {
        let settings = NetworkConfig::parse(
            "address: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.2.2",
            ME.mac,
        )
        .unwrap();
        assert!(settings.automatic);
        assert_eq!(settings.config.ip, 0);
        assert_eq!(settings.fallback, Some(ME));
        let without = NetworkConfig::parse("address: dhcp", ME.mac);
        assert_eq!(without, Ok(NetworkConfig::automatic(ME.mac, None)));
        for text in [
            "address: dhcp\nfallback: 10.0.2.15",
            "address: dhcp\nfallback: 10.0.2.256/24",
            "address: dhcp\nfallback: 10.0.2.15/31",
            "address: dhcp\nfallback: 10.0.2.0/24",
            "address: dhcp\nfallback: 10.0.2.255/24",
            "address: dhcp\nfallback: 10.0.2.15/24 extra",
            "address: dhcp\naddress: 10.0.2.15/24",
            "address: dhcp\ngateway: 10.0.2.2",
            "address: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.3.2",
            "address: 10.0.2.15/24\nfallback: 10.0.2.16/24",
            "address: dhcp\ndns: 10.0.2.3",
            "address: dhcp\nfallback: 10.0.2.15/24\ndns: 0.0.0.0",
            "address: dhcp\nfallback: 10.0.2.15/24\ndns: 255.255.255.255",
            "address: dhcp\nfallback: 10.0.2.15/24\ndns: 224.0.0.1",
            "address: dhcp\nfallback: 10.0.2.15/24\ndns: 127.0.0.1",
            "address: dhcp\nfallback: 10.0.2.15/24\ndns: 10.0.2.3\ndns: 10.0.2.4",
        ] {
            assert!(NetworkConfig::parse(text, ME.mac).is_err(), "{text}");
        }
    }

    #[test]
    fn dhcp_discovery_is_broadcast_and_arp_stays_silent() {
        let mut stack = automatic_stack(false);
        let fd = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_bind(PID, fd, 5000), 0);
        assert_eq!(stack.udp_connect(PID, fd, PEER, 53), 0);
        assert_eq!(stack.udp_send(PID, fd, b"x"), WOULD_BLOCK);
        let frames = sent(&mut stack);
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(&frame[..6], &[0xff; 6]);
        assert_eq!(&frame[6..12], &ME.mac);
        assert_eq!(get16(frame, 12), 0x0800);
        let ip = parse_ipv4(&frame[14..]).unwrap();
        assert_eq!((ip.source_ip, ip.destination_ip, ip.protocol), (0, dhcp::BROADCAST_IP, 17));
        let datagram = parse_udp(ip.source_ip, ip.destination_ip, ip.payload).unwrap();
        assert_eq!((datagram.source_port, datagram.destination_port), (68, 67));
        assert_eq!(get16(datagram.payload, 10), 0x8000);
        assert_eq!(dhcp_type(frame), 1);
    }

    #[test]
    fn wall_clock_uses_the_precise_clock_not_network_ticks() {
        let mut stack = stack();
        stack.set_clock_us(2_000_000);
        stack.set_date(100, 2_000_000);
        stack.set_time(1_000);
        assert_eq!(stack.date(), Some(100));
        stack.set_clock_us(102_000_000);
        assert_eq!(stack.date(), Some(200));
    }

    #[test]
    fn sntp_dns_id_comes_from_the_random_source() {
        let settings = NetworkConfig::fixed(ME)
            .with_dns(PEER)
            .with_time(sntp::TimeServer::parse("example.org").unwrap());
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.configure_network(settings);
        stack.set_random_source(fixed_random);
        stack.set_link(Link::Up);
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        let _ = sent(&mut stack);
        stack.set_time(0);
        let frames = sent(&mut stack);
        let query = frames
            .iter()
            .find_map(|frame| {
                let ip = parse_ipv4(&frame[14..])?;
                let datagram = parse_udp(ip.source_ip, ip.destination_ip, ip.payload)?;
                (datagram.destination_port == 53).then_some(datagram.payload)
            })
            .unwrap();
        assert_eq!(get16(query, 0), INITIAL_SEQUENCE as u16);

        let mut unavailable = std::boxed::Box::new(Stack::new());
        unavailable.configure_network(settings);
        unavailable.set_random_source(no_random);
        unavailable.set_link(Link::Up);
        unavailable.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        let _ = sent(&mut unavailable);
        unavailable.set_time(0);
        assert!(sent(&mut unavailable).is_empty());
    }

    /// The adapter's thread takes frames until none is left, and each call sets the time.
    fn sent_with_time(stack: &mut Stack, now: u64) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        loop {
            stack.set_time(now);
            let Some(frame) = stack.frame_to_send() else {
                return frames;
            };
            if !solicitation(frame) {
                frames.push(frame.to_vec());
            }
            stack.frame_sent();
            assert!(frames.len() < 10, "the stack never runs out of frames");
        }
    }

    #[test]
    fn a_silent_time_server_is_not_asked_for_endlessly() {
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.configure_network(
            NetworkConfig::fixed(ME)
                .with_dns(PEER)
                .with_time(sntp::TimeServer::parse("example.org").unwrap()),
        );
        stack.set_random_source(fixed_random);
        stack.set_link(Link::Up);
        let is_request = |frame: &Vec<u8>| get16(frame, 12) == 0x0806 && get16(frame, 20) == 1;
        let first = sent_with_time(&mut stack, 1000);
        assert_eq!(first.len(), 1);
        assert!(is_request(&first[0]));
        // Not again at once, but the first one may be lost.
        assert!(sent_with_time(&mut stack, 1001).is_empty());
        let second = sent_with_time(&mut stack, 1000 + RETRANSMIT_TICKS);
        assert_eq!(second.len(), 1);
        assert!(is_request(&second[0]));
        // The answer lets the waiting question go at once.
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 2));
        let question = sent_with_time(&mut stack, 1001 + RETRANSMIT_TICKS);
        assert_eq!(question.len(), 1);
        assert_eq!(get16(&question[0], 12), 0x0800);
    }

    #[test]
    fn time_server_is_optional_and_has_a_real_boot_default() {
        let plain = NetworkConfig::parse("address: 192.168.178.36/24", ME.mac).unwrap();
        assert_eq!(plain.time, None);
        assert_eq!(plain.with_default_time().time, Some(sntp::TimeServer::pool()));
        let custom = NetworkConfig::parse(
            "address: 192.168.178.36/24\ntime: 192.168.178.27",
            ME.mac,
        ).unwrap();
        assert_eq!(custom.time.unwrap().numeric_address(), Some(0xc0a8_b21b));
        assert!(NetworkConfig::parse("address: 192.168.178.36/24\ntime: bad..name", ME.mac).is_err());
    }

    #[test]
    fn dns_server_comes_from_fixed_fallback_or_lease_settings() {
        let mut empty = std::boxed::Box::new(Stack::new());
        assert_eq!(empty.dns_server(), 0);
        empty.configure_network(NetworkConfig::automatic(ME.mac, None));
        assert_eq!(empty.dns_server(), 0);

        let fixed = NetworkConfig::parse("address: 192.168.178.36/24\ndns: 8.8.4.4", ME.mac)
            .unwrap();
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.configure_network(fixed);
        assert_eq!(stack.dns_server(), 0x0808_0404);

        let automatic = NetworkConfig::parse(
            "address: dhcp\nfallback: 10.0.2.15/24\ngateway: 10.0.2.2\ndns: 10.0.2.3",
            ME.mac,
        )
        .unwrap();
        let mut stack = std::boxed::Box::new(Stack::new());
        stack.configure_network(automatic);
        stack.set_link(Link::Up);
        assert_eq!(stack.dns_server(), 0);
        stack.set_time(1000);
        stack.poll();
        assert_eq!(stack.dns_server(), 0x0a00_0203);
        sent(&mut stack);
        lease(&mut stack);
        assert_eq!(stack.dns_server(), 0x0a00_0204);
    }

    #[test]
    fn complete_dhcp_exchange_through_stack() {
        let mut stack = automatic_stack(false);
        let discovery = sent(&mut stack);
        assert_eq!(discovery.len(), 1);
        assert_eq!(dhcp_type(&discovery[0]), 1);
        let offer = dhcp_reply(dhcp_xid(&discovery[0]), 2, LEASE_IP);
        stack.receive_frame(&offer);
        let request = sent(&mut stack);
        assert_eq!(request.len(), 1);
        assert_eq!(dhcp_type(&request[0]), 3);
        let request_ip = parse_ipv4(&request[0][14..]).unwrap();
        assert_eq!((request_ip.source_ip, request_ip.destination_ip), (0, dhcp::BROADCAST_IP));
        let ack = dhcp_reply(dhcp_xid(&request[0]), 5, LEASE_IP);
        stack.receive_frame(&ack);
        assert!(stack.has_dhcp_lease());
        assert_eq!(stack.dns_server(), 0x0a00_0204);
        assert_eq!(
            stack.config(),
            Config { mac: ME.mac, ip: LEASE_IP, netmask: 0xffff_ff00, gateway: DHCP_SERVER }
        );
        assert!(sent(&mut stack).is_empty());
    }

    #[test]
    fn fallback_arrives_after_ten_seconds_and_upgrades() {
        let mut stack = automatic_stack(true);
        stack.set_time(999);
        stack.poll();
        sent(&mut stack);
        assert_eq!(stack.config().ip, 0);
        assert_eq!(stack.dns_server(), 0);
        stack.set_time(1000);
        stack.poll();
        sent(&mut stack);
        assert_eq!(
            stack.config(),
            Config { mac: ME.mac, ip: ME.ip, netmask: ME.netmask, gateway: ME.gateway }
        );
        assert!(!stack.has_dhcp_lease());
        assert_eq!(stack.dns_server(), 0);
        lease(&mut stack);
        assert_eq!(stack.dns_server(), 0x0a00_0204);
    }

    #[test]
    fn listener_survives_address_arrival() {
        let mut stack = automatic_stack(false);
        let listener = listen_on(&mut stack, 80);
        lease(&mut stack);
        assert_eq!(stack.sockets[listener as usize].state, TcpState::Listening);
        deliver_tcp_at(&mut stack, PEER, PEER_MAC, LEASE_IP, 80, 500, 0, TCP_SYN);
        sent(&mut stack);
        deliver_tcp_at(&mut stack, PEER, PEER_MAC, LEASE_IP, 80, 501, NEXT, TCP_ACK);
        assert!(stack.accept(PID, listener) > 0);
    }

    #[test]
    fn dhcp_port_is_reserved_but_other_udp_ports_work() {
        let mut stack = automatic_stack(false);
        let fd = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_bind(PID, fd, dhcp::CLIENT_PORT), ERROR);
        assert_eq!(stack.udp_bind(PID, fd, 5000), 0);
        let mut fixed = std::boxed::Box::new(Stack::new());
        fixed.configure(ME);
        let fixed_fd = fixed.udp_open(PID) as u64;
        assert_eq!(fixed.udp_bind(PID, fixed_fd, dhcp::CLIENT_PORT), 0);
    }

    #[test]
    fn link_down_ends_connections_but_preserves_listeners_and_udp() {
        let mut stack = automatic_stack(false);
        lease(&mut stack);
        let connection = connect_at(&mut stack, LEASE_IP);
        let listener = listen_on(&mut stack, 81);
        let udp = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_bind(PID, udp, 5000), 0);
        stack.set_link(Link::Down);
        assert_address_loss(&mut stack, connection, listener, udp);
    }

    #[test]
    fn lease_expiry_ends_connections_but_preserves_listeners_and_udp() {
        let mut stack = automatic_stack(false);
        lease(&mut stack);
        let connection = connect_at(&mut stack, LEASE_IP);
        let listener = listen_on(&mut stack, 81);
        let udp = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_bind(PID, udp, 5000), 0);
        stack.set_time(10_000);
        stack.poll();
        assert_address_loss(&mut stack, connection, listener, udp);
    }

    #[test]
    fn address_change_clears_arp_cache() {
        let mut stack = automatic_stack(true);
        stack.set_time(1000);
        stack.poll();
        sent(&mut stack);
        stack.receive_frame(&arp(PEER, PEER_MAC, ME.ip, 1));
        sent(&mut stack);
        assert_eq!(stack.known_mac(PEER), Some(PEER_MAC));
        lease(&mut stack);
        assert_eq!(stack.known_mac(PEER), None);
    }

    #[test]
    fn renewing_asks_once_per_attempt_for_an_unknown_server() {
        let mut stack = automatic_stack(false);
        lease(&mut stack);
        stack.neighbors.fill(Neighbor { ip: 0, mac: [0; 6] });
        let renewal = stack.now + 51 * dhcp::TICK_RATE;
        // Programs use the stack several times in each tick.
        for call in 0..900 {
            stack.set_time(renewal + call / 3);
        }
        let frames = sent(&mut stack);
        assert_eq!(frames.len(), 1);
        assert_eq!(get16(&frames[0], 12), 0x0806);

        stack.receive_frame(&arp(DHCP_SERVER, DHCP_SERVER_MAC, LEASE_IP, 2));
        stack.set_time(renewal + 5 * dhcp::TICK_RATE);
        let frames = sent(&mut stack);
        assert_eq!(frames.len(), 1);
        assert_eq!((dhcp_type(&frames[0]), &frames[0][..6]), (3, &DHCP_SERVER_MAC[..]));
        stack.receive_frame(&dhcp_reply(dhcp_xid(&frames[0]), 5, LEASE_IP));
        stack.set_time(renewal + 40 * dhcp::TICK_RATE);
        assert!(sent(&mut stack).is_empty() && stack.has_dhcp_lease());
    }

    const CANDIDATE: &str = "address: 10.0.2.16/24\ngateway: 10.0.2.2\ndns: 8.8.4.4\n";
    const OTHER_CANDIDATE: &str = "address: 10.0.2.17/24\ngateway: 10.0.2.2\n";

    fn live_stack() -> std::boxed::Box<Stack> {
        let mut stack = stack();
        stack.set_link(Link::Up);
        stack
    }

    #[test]
    fn invalid_live_apply_leaves_configuration_and_connections_untouched() {
        let mut stack = live_stack();
        let connection = connect_at(&mut stack, ME.ip);
        let udp = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_bind(PID, udp, 5000), 0);
        let previous = stack.current_settings();
        assert_eq!(stack.apply_network("address: not-an-address\n"), NETWORK_APPLY_INVALID);
        assert_eq!(stack.current_settings(), previous);
        assert_eq!(stack.sockets[connection as usize].state, TcpState::Established);
        assert_eq!(stack.udp_sockets[(udp - UDP_FD_BASE) as usize].local_port, 5000);
        assert_eq!(stack.confirm_network(1), NETWORK_CONFIRM_MISSING);
    }

    #[test]
    fn apply_ends_connections_and_confirmation_is_scoped_to_its_token() {
        let mut stack = live_stack();
        let connection = connect_at(&mut stack, ME.ip);
        let udp = stack.udp_open(PID) as u64;
        assert_eq!(stack.udp_bind(PID, udp, 5000), 0);
        let token = stack.apply_network(CANDIDATE);
        assert!(token > 0);
        assert_eq!(stack.config().ip, 0x0a00_0210);
        assert!(sent(&mut stack).iter().any(|frame| {
            frame.get(47).is_some_and(|flags| flags & TCP_RST != 0)
        }));
        assert!(stack.sockets.iter().all(|socket| {
            socket.state == TcpState::Closed && socket.owner.is_none() && socket.pending.is_none()
        }));
        assert!(stack.udp_sockets.iter().all(|socket| !socket.in_use));
        assert_eq!(stack.receive(PID, connection, &mut [0; 1]), INVALID);
        assert_eq!(stack.udp_receive(PID, udp, &mut [0; 1]), INVALID);
        assert_eq!(stack.confirm_network(token as u64 + 1), NETWORK_CONFIRM_STALE);
        assert_eq!(stack.confirm_network(token as u64), 0);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_MISSING);

        let next = stack.apply_network(OTHER_CANDIDATE);
        assert_ne!(next, token);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_STALE);
        assert_eq!(stack.confirm_network(next as u64), 0);
    }

    #[test]
    fn another_apply_is_busy_without_disturbing_the_pending_token() {
        let mut stack = live_stack();
        let token = stack.apply_network(CANDIDATE);
        stack.set_time(100);
        assert_eq!(stack.apply_network(OTHER_CANDIDATE), NETWORK_APPLY_BUSY);
        assert_eq!(stack.apply_network("bad"), NETWORK_APPLY_BUSY);
        assert_eq!(stack.confirm_network(token as u64), 0);
        assert_eq!(stack.config().ip, 0x0a00_0210);
    }

    #[test]
    fn confirmation_before_the_deadline_keeps_the_candidate() {
        let mut stack = live_stack();
        let token = stack.apply_network(CANDIDATE);
        stack.set_time(5999);
        assert_eq!(stack.confirm_network(token as u64), 0);
        stack.set_time(6000);
        stack.poll();
        assert_eq!(stack.config().ip, 0x0a00_0210);
    }

    #[test]
    fn rollback_restores_dhcp_lease_and_address() {
        let mut stack = automatic_stack(false);
        lease(&mut stack);
        let previous_ip = stack.config().ip;
        let previous_settings = stack.current_settings();
        let token = stack.apply_network(CANDIDATE);
        assert!(token > 0);
        assert_eq!(stack.config().ip, 0x0a00_0210);

        stack.set_time(NETWORK_APPLY_TICKS);
        stack.poll();
        assert_eq!(stack.config().ip, previous_ip);
        assert!(stack.has_dhcp_lease());
        assert_eq!(stack.current_settings(), previous_settings);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_EXPIRED);
    }

    #[test]
    fn polling_rolls_back_at_the_deadline_and_expires_confirmation() {
        let mut stack = live_stack();
        let token = stack.apply_network(CANDIDATE);
        stack.set_time(5999);
        stack.poll();
        assert_eq!(stack.config().ip, 0x0a00_0210);
        stack.set_time(6000);
        stack.poll();
        assert_eq!(stack.current_settings(), NetworkConfig::fixed(ME));
        assert_eq!(stack.confirm_network(token as u64 + 1), NETWORK_CONFIRM_STALE);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_EXPIRED);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_MISSING);

        let token = stack.apply_network(CANDIDATE);
        stack.set_time(12_000);
        assert_eq!(stack.confirm_network(token as u64 + 1), NETWORK_CONFIRM_STALE);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_EXPIRED);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_MISSING);
        assert_eq!(stack.current_settings(), NetworkConfig::fixed(ME));
    }

    #[test]
    fn wrong_token_does_not_consume_the_direct_deadline_result() {
        let mut stack = live_stack();
        let token = stack.apply_network(CANDIDATE);
        stack.now = NETWORK_APPLY_TICKS;
        assert_eq!(stack.confirm_network(token as u64 + 1), NETWORK_CONFIRM_STALE);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_EXPIRED);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_MISSING);
        assert_eq!(stack.current_settings(), NetworkConfig::fixed(ME));
    }

    #[test]
    fn explicit_reconfiguration_cancels_an_expired_trial_notification() {
        let mut stack = live_stack();
        let token = stack.apply_network(CANDIDATE);
        stack.set_time(NETWORK_APPLY_TICKS);
        assert_eq!(stack.current_settings(), NetworkConfig::fixed(ME));
        let replacement = NetworkConfig::fixed(Config { ip: 0x0a00_0218, ..ME });
        stack.configure_network(replacement);
        assert_eq!(stack.current_settings(), replacement);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_MISSING);
    }

    #[test]
    fn time_advancement_rolls_back_before_the_next_operation() {
        let mut stack = live_stack();
        stack.apply_network(CANDIDATE);
        stack.set_time(6000);
        assert_eq!(stack.current_settings(), NetworkConfig::fixed(ME));
        assert_eq!(stack.config().ip, ME.ip);
        assert!(stack.apply_network(OTHER_CANDIDATE) > 0);
    }

    #[test]
    fn late_rollback_after_adapter_change_keeps_the_new_adapter() {
        let mut stack = live_stack();
        let token = stack.apply_network(CANDIDATE);
        let replacement = NetworkConfig::fixed(Config {
            mac: [3; 6],
            ip: 0x0a00_0220,
            netmask: 0xffff_ff00,
            gateway: 0x0a00_0202,
        });
        // A target can install the new adapter before cancelling the old trial.
        stack.configure_network_inner(replacement, true);
        stack.set_time(NETWORK_APPLY_TICKS);
        assert_eq!(stack.current_settings(), replacement);
        assert_eq!(stack.config().mac, replacement.config.mac);
        assert_eq!(stack.confirm_network(token as u64), NETWORK_CONFIRM_EXPIRED);
    }
}
