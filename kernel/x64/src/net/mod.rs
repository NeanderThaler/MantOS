mod qemu_diagnostics;
mod udp;

pub(crate) use mantos_core::net::{checksum, frame};
use mantos_core::Ethernet;
use crate::drivers::{e1000, timer};

mod qemu {
    pub const MY_IP: u32 = 0x0a00_020f; // 10.0.2.15
    pub const GATEWAY_IP: u32 = 0x0a00_0202; // 10.0.2.2
    pub const NETMASK: u32 = 0xffff_ff00;
}
use qemu::{GATEWAY_IP, MY_IP, NETMASK};
const ETHERNET_HEADER: usize = 14;
const IPV4_HEADER: usize = 20;
const TCP_HEADER: usize = 20;
const MAX_TCP_PAYLOAD: usize = 1460;
const MAX_FRAME: usize = ETHERNET_HEADER + IPV4_HEADER + TCP_HEADER + MAX_TCP_PAYLOAD;
const SEND_CAPACITY: usize = 8 * 1024;
const RECEIVE_CAPACITY: usize = 4096;
const ARP_CACHE_SIZE: usize = 4;
const MAX_SOCKETS: usize = 12;
/// Connections per listener that may be waiting for `accept`.
const MAX_PENDING: usize = 4;
pub const UDP_FD_BASE: u64 = MAX_SOCKETS as u64;
const RETRANSMIT_TICKS: u64 = 50;
/// Unanswered retransmissions before the peer is considered gone (10 seconds).
const MAX_RETRANSMITS: u8 = 20;
/// How long a closed descriptor's connection may take to finish (10 seconds).
const LINGER_TICKS: u64 = 1000;

const TCP_FIN: u8 = 1 << 0;
const TCP_SYN: u8 = 1 << 1;
const TCP_RST: u8 = 1 << 2;
const TCP_PSH: u8 = 1 << 3;
const TCP_ACK: u8 = 1 << 4;

const ERROR: i64 = -1;
const WOULD_BLOCK: i64 = -2;
const INVALID: i64 = -3;

#[derive(Clone, Copy, Eq, PartialEq)]
enum TcpState {
    Closed,
    Listening,
    SynReceived,
    Established,
    FinWait1,
    LastAck,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum LastPacket {
    None,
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
    state: TcpState,
    local_port: u16,
    peer_ip: u32,
    peer_mac: [u8; 6],
    peer_port: u16,
    initial_sequence: u32,
    send_unacked: u32,
    send_next: u32,
    receive_next: u32,
    send_buffer: [u8; SEND_CAPACITY],
    send_len: usize,
    unsent_start: usize,
    unacked_start: usize,
    last_len: usize,
    receive_buffer: [u8; RECEIVE_CAPACITY],
    receive_len: usize,
    close_pending: bool,
    peer_closed: bool,
    last_packet: LastPacket,
    last_tick: u64,
    retransmits: u8,
}

impl Socket {
    const EMPTY: Self = Self {
        owner: None,
        pending: None,
        closed_tick: 0,
        state: TcpState::Closed,
        local_port: 0,
        peer_ip: 0,
        peer_mac: [0; 6],
        peer_port: 0,
        initial_sequence: 0,
        send_unacked: 0,
        send_next: 0,
        receive_next: 0,
        send_buffer: [0; SEND_CAPACITY],
        send_len: 0,
        unsent_start: 0,
        unacked_start: 0,
        last_len: 0,
        receive_buffer: [0; RECEIVE_CAPACITY],
        receive_len: 0,
        close_pending: false,
        peer_closed: false,
        last_packet: LastPacket::None,
        last_tick: 0,
        retransmits: 0,
    };

    /// Whether the slot can be reused. A connection that ends before `accept`
    /// has no descriptor that anyone could close.
    fn is_free(&self) -> bool {
        self.state == TcpState::Closed && (self.owner.is_none() || self.pending.is_some())
    }
}

#[derive(Clone, Copy)]
struct ArpEntry {
    ip: u32,
    mac: [u8; 6],
    valid: bool,
}

impl ArpEntry {
    const EMPTY: Self = Self {
        ip: 0,
        mac: [0; 6],
        valid: false,
    };
}

static mut SOCKETS: [Socket; MAX_SOCKETS] = [Socket::EMPTY; MAX_SOCKETS];
static mut UDP_SOCKETS: [udp::Socket; udp::MAX_SOCKETS] =
    [udp::Socket::EMPTY; udp::MAX_SOCKETS];
static mut ACTIVE_SOCKET: usize = 0;
static mut ARP_CACHE: [ArpEntry; ARP_CACHE_SIZE] = [ArpEntry::EMPTY; ARP_CACHE_SIZE];
static mut IP_ID: u16 = 1;
static mut INITIALIZED: bool = false;

fn get16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn get32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn socket_table() -> &'static mut [Socket; MAX_SOCKETS] {
    unsafe { &mut *core::ptr::addr_of_mut!(SOCKETS) }
}

fn socket() -> &'static mut Socket {
    &mut socket_table()[unsafe { ACTIVE_SOCKET }]
}

fn socket_at(fd: u64) -> Option<&'static mut Socket> {
    let index = usize::try_from(fd).ok()?;
    let pid = crate::sched::current_id();
    socket_table()
        .get_mut(index)
        .filter(|socket| socket.owner == Some(pid))
}

fn claim_socket(table: &mut [Socket], pid: u32) -> Option<usize> {
    let index = table.iter().position(Socket::is_free)?;
    // The buffers are large, and their contents beyond the lengths are unused.
    let socket = &mut table[index];
    clear_connection(socket);
    socket.owner = Some(pid);
    socket.pending = None;
    socket.closed_tick = 0;
    socket.local_port = 0;
    Some(index)
}

/// Reserves a socket for a new connection to whichever process listens on `port`.
fn claim_for_listener(table: &mut [Socket], port: u16) -> Option<usize> {
    let listener = table
        .iter()
        .position(|socket| socket.state == TcpState::Listening && socket.local_port == port)?;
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

fn udp_socket_table() -> &'static mut [udp::Socket; udp::MAX_SOCKETS] {
    unsafe { &mut *core::ptr::addr_of_mut!(UDP_SOCKETS) }
}

fn udp_fd_index(fd: u64) -> Option<usize> {
    let index = fd.checked_sub(UDP_FD_BASE)?;
    if index < udp::MAX_SOCKETS as u64 {
        Some(index as usize)
    } else {
        None
    }
}

fn udp_socket_at(fd: u64) -> Option<&'static mut udp::Socket> {
    let index = udp_fd_index(fd)?;
    let pid = crate::sched::current_id();
    Some(&mut udp_socket_table()[index]).filter(|socket| socket.in_use && socket.owner == pid)
}

fn learn_arp(ip: u32, mac: [u8; 6]) {
    let cache = unsafe { &mut *core::ptr::addr_of_mut!(ARP_CACHE) };
    if let Some(entry) = cache.iter_mut().find(|entry| entry.valid && entry.ip == ip) {
        entry.mac = mac;
        return;
    }
    if let Some(entry) = cache.iter_mut().find(|entry| !entry.valid) {
        *entry = ArpEntry { ip, mac, valid: true };
    }
}

fn cached_mac(ip: u32) -> Option<[u8; 6]> {
    let cache = unsafe { &*core::ptr::addr_of!(ARP_CACHE) };
    cache
        .iter()
        .find(|entry| entry.valid && entry.ip == ip)
        .map(|entry| entry.mac)
}

fn send_arp(operation: u16, target_ip: u32, target_mac: [u8; 6], destination: [u8; 6]) -> bool {
    let mut frame = [0u8; ETHERNET_HEADER + 28];
    frame::encode_arp(
        &mut frame,
        e1000::mac_address(),
        MY_IP,
        destination,
        target_mac,
        target_ip,
        operation,
    );
    e1000::adapter().transmit_frame(&frame).is_ok()
}

fn resolve_mac(destination_ip: u32) -> Option<[u8; 6]> {
    let needed = if destination_ip & NETMASK == MY_IP & NETMASK {
        destination_ip
    } else {
        GATEWAY_IP
    };
    if let Some(mac) = cached_mac(needed) {
        return Some(mac);
    }
    let _ = send_arp(1, needed, [0; 6], [0xff; 6]);
    None
}

fn send_tcp(flags: u8, sequence: u32, acknowledgment: u32, payload: &[u8]) -> bool {
    if payload.len() > MAX_TCP_PAYLOAD {
        return false;
    }
    let socket = socket();
    if socket.peer_ip == 0 {
        return false;
    }
    let Some(destination_mac) = resolve_mac(socket.peer_ip) else {
        return false;
    };
    let total_length = IPV4_HEADER + TCP_HEADER + payload.len();
    let frame_length = ETHERNET_HEADER + total_length;
    let mut frame = [0u8; MAX_FRAME];
    frame[..6].copy_from_slice(&destination_mac);
    frame[6..12].copy_from_slice(&e1000::mac_address());
    put16(&mut frame, 12, 0x0800);

    let ip = ETHERNET_HEADER;
    frame[ip] = 0x45;
    put16(&mut frame, ip + 2, total_length as u16);
    let id = unsafe { IP_ID };
    put16(&mut frame, ip + 4, id);
    unsafe { IP_ID = id.wrapping_add(1) };
    put16(&mut frame, ip + 6, 0x4000);
    frame[ip + 8] = 64;
    frame[ip + 9] = 6;
    put32(&mut frame, ip + 12, MY_IP);
    put32(&mut frame, ip + 16, socket.peer_ip);
    let ip_checksum = checksum::ipv4(&frame[ip..ip + IPV4_HEADER]);
    put16(&mut frame, ip + 10, ip_checksum);

    let tcp = ip + IPV4_HEADER;
    put16(&mut frame, tcp, socket.local_port);
    put16(&mut frame, tcp + 2, socket.peer_port);
    put32(&mut frame, tcp + 4, sequence);
    put32(&mut frame, tcp + 8, acknowledgment);
    frame[tcp + 12] = 5 << 4;
    frame[tcp + 13] = flags;
    put16(&mut frame, tcp + 14, 0x4000);
    put16(&mut frame, tcp + 16, 0);
    put16(&mut frame, tcp + 18, 0);
    frame[tcp + TCP_HEADER..tcp + TCP_HEADER + payload.len()].copy_from_slice(payload);
    let tcp_checksum = checksum::tcp(
        MY_IP,
        socket.peer_ip,
        &frame[tcp..tcp + TCP_HEADER + payload.len()],
    );
    put16(&mut frame, tcp + 16, tcp_checksum);
    e1000::adapter().transmit_frame(&frame[..frame_length]).is_ok()
}

fn send_ack() {
    let socket = socket();
    let _ = send_tcp(TCP_ACK, socket.send_next, socket.receive_next, &[]);
}

fn clear_connection(socket: &mut Socket) {
    socket.peer_ip = 0;
    socket.peer_mac = [0; 6];
    socket.peer_port = 0;
    socket.initial_sequence = 0;
    socket.send_unacked = 0;
    socket.send_next = 0;
    socket.receive_next = 0;
    socket.send_len = 0;
    socket.unsent_start = 0;
    socket.unacked_start = 0;
    socket.last_len = 0;
    socket.receive_len = 0;
    socket.close_pending = false;
    socket.peer_closed = false;
    socket.last_packet = LastPacket::None;
    socket.last_tick = 0;
    socket.retransmits = 0;
}

/// Drops the active connection immediately and tells the peer.
fn abort_connection() {
    let socket = socket();
    if !matches!(socket.state, TcpState::Closed | TcpState::Listening) {
        let _ = send_tcp(TCP_RST | TCP_ACK, socket.send_next, socket.receive_next, &[]);
    }
    socket.state = TcpState::Closed;
    clear_connection(socket);
    crate::sched::notify();
}

fn compact_send_buffer(socket: &mut Socket) {
    let remove = socket.unacked_start;
    if remove == 0 {
        return;
    }
    unsafe {
        core::ptr::copy(
            socket.send_buffer.as_ptr().add(remove),
            socket.send_buffer.as_mut_ptr(),
            socket.send_len - remove,
        );
    }
    socket.send_len -= remove;
    socket.unsent_start -= remove;
    socket.unacked_start = 0;
}

fn handle_acknowledgment(acknowledgment: u32) {
    let socket = socket();
    if acknowledgment <= socket.send_unacked || acknowledgment > socket.send_next {
        return;
    }
    let acknowledged = acknowledgment - socket.send_unacked;
    socket.send_unacked = acknowledgment;
    socket.retransmits = 0;
    if socket.last_packet == LastPacket::Data {
        if acknowledged >= socket.last_len as u32 {
            socket.unacked_start = socket.unsent_start;
            socket.last_len = 0;
        } else {
            socket.unacked_start += acknowledged as usize;
            socket.last_len -= acknowledged as usize;
        }
        compact_send_buffer(socket);
    }
    if acknowledgment == socket.send_next {
        socket.last_packet = LastPacket::None;
    }
}

fn send_fin() -> bool {
    let socket = socket();
    if socket.state != TcpState::Established {
        return false;
    }
    let sequence = socket.send_next;
    let acknowledgment = socket.receive_next;
    if !send_tcp(TCP_FIN | TCP_ACK, sequence, acknowledgment, &[]) {
        return false;
    }
    socket.send_next = socket.send_next.wrapping_add(1);
    socket.state = if socket.peer_closed {
        TcpState::LastAck
    } else {
        TcpState::FinWait1
    };
    socket.last_packet = LastPacket::Fin;
    socket.last_tick = timer::ticks();
    socket.retransmits = 0;
    true
}

fn maybe_send_fin() {
    let socket = socket();
    if socket.state == TcpState::Established
        && socket.close_pending
        && socket.unsent_start == socket.send_len
        && socket.unacked_start == socket.unsent_start
    {
        let _ = send_fin();
    }
}

fn send_next_data() {
    let socket = socket();
    if socket.state != TcpState::Established
        || socket.unacked_start != socket.unsent_start
        || socket.unsent_start == socket.send_len
    {
        return;
    }
    let start = socket.unsent_start;
    let length = (socket.send_len - start).min(MAX_TCP_PAYLOAD);
    let sequence = socket.send_next;
    let acknowledgment = socket.receive_next;
    let payload = unsafe {
        core::slice::from_raw_parts(socket.send_buffer.as_ptr().add(start), length)
    };
    if send_tcp(TCP_PSH | TCP_ACK, sequence, acknowledgment, payload) {
        socket.unsent_start += length;
        socket.send_next = socket.send_next.wrapping_add(length as u32);
        socket.last_len = length;
        socket.last_packet = LastPacket::Data;
        socket.last_tick = timer::ticks();
        socket.retransmits = 0;
    }
}

fn retransmit() {
    let socket = socket();
    if socket.last_packet == LastPacket::None
        || timer::ticks().wrapping_sub(socket.last_tick) < RETRANSMIT_TICKS
    {
        return;
    }
    if socket.retransmits >= MAX_RETRANSMITS {
        abort_connection();
        return;
    }
    socket.retransmits += 1;
    match socket.last_packet {
        LastPacket::None => {}
        LastPacket::SynAck => {
            let _ = send_tcp(
                TCP_SYN | TCP_ACK,
                socket.initial_sequence,
                socket.receive_next,
                &[],
            );
        }
        LastPacket::Data => {
            if socket.last_len != 0 && socket.unacked_start + socket.last_len <= socket.send_len {
                let payload = unsafe {
                    core::slice::from_raw_parts(
                        socket.send_buffer.as_ptr().add(socket.unacked_start),
                        socket.last_len,
                    )
                };
                let _ = send_tcp(
                    TCP_PSH | TCP_ACK,
                    socket.send_unacked,
                    socket.receive_next,
                    payload,
                );
            }
        }
        LastPacket::Fin => {
            let _ = send_tcp(
                TCP_FIN | TCP_ACK,
                socket.send_next.wrapping_sub(1),
                socket.receive_next,
                &[],
            );
        }
    }
    socket.last_tick = timer::ticks();
}

fn drive_socket() {
    let socket = socket();
    if socket.owner.is_none()
        && socket.state != TcpState::Closed
        && timer::ticks().wrapping_sub(socket.closed_tick) >= LINGER_TICKS
    {
        abort_connection();
        return;
    }
    send_next_data();
    maybe_send_fin();
    retransmit();
}

fn handle_payload(sequence: u32, payload: &[u8]) {
    if payload.is_empty() {
        return;
    }
    let socket = socket();
    if sequence != socket.receive_next {
        let duplicate = socket.receive_next.wrapping_sub(sequence) as usize;
        if duplicate >= payload.len() || duplicate >= 0x8000_0000 {
            send_ack();
            return;
        }
        let new_data = &payload[duplicate..];
        if socket.receive_len + new_data.len() > RECEIVE_CAPACITY {
            send_ack();
            return;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                new_data.as_ptr(),
                socket.receive_buffer.as_mut_ptr().add(socket.receive_len),
                new_data.len(),
            );
        }
        socket.receive_len += new_data.len();
        socket.receive_next = socket.receive_next.wrapping_add(new_data.len() as u32);
        send_ack();
        return;
    }
    if socket.receive_len + payload.len() > RECEIVE_CAPACITY {
        send_ack();
        return;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            payload.as_ptr(),
            socket.receive_buffer.as_mut_ptr().add(socket.receive_len),
            payload.len(),
        );
    }
    socket.receive_len += payload.len();
    socket.receive_next = socket.receive_next.wrapping_add(payload.len() as u32);
    send_ack();
}

fn valid_fin_sequence(sequence: u32, payload_length: usize, receive_next: u32) -> bool {
    sequence.wrapping_add(payload_length as u32) == receive_next
}

fn handle_fin(sequence: u32, payload_length: usize) {
    let socket = socket();
    if !valid_fin_sequence(sequence, payload_length, socket.receive_next) {
        send_ack();
        return;
    }
    socket.receive_next = socket.receive_next.wrapping_add(1);
    send_ack();
    socket.peer_closed = true;
    if socket.state == TcpState::FinWait1 {
        socket.state = TcpState::Closed;
        socket.last_packet = LastPacket::None;
        return;
    }
    socket.close_pending = true;
    maybe_send_fin();
}

/// Starts the handshake for a new client on its own socket, so that the listener
/// stays available. The normal retransmission timer resends a lost reply.
fn open_connection(
    source_ip: u32,
    source_mac: [u8; 6],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
) {
    let table = socket_table();
    let Some(index) = claim_for_listener(table, destination_port) else {
        return;
    };
    let socket = &mut table[index];
    socket.peer_ip = source_ip;
    socket.peer_mac = source_mac;
    socket.peer_port = source_port;
    socket.initial_sequence = 0x1357_9bdf;
    socket.send_unacked = socket.initial_sequence;
    socket.send_next = socket.initial_sequence.wrapping_add(1);
    socket.receive_next = sequence.wrapping_add(1);
    socket.state = TcpState::SynReceived;
    socket.last_packet = LastPacket::SynAck;
    socket.last_tick = timer::ticks();
    let (initial_sequence, receive_next) = (socket.initial_sequence, socket.receive_next);
    unsafe { ACTIVE_SOCKET = index };
    let _ = send_tcp(TCP_SYN | TCP_ACK, initial_sequence, receive_next, &[]);
}

fn handle_tcp(source_ip: u32, destination_ip: u32, segment: &[u8], source_mac: [u8; 6]) {
    if segment.len() < TCP_HEADER || destination_ip != MY_IP {
        return;
    }
    let header_length = usize::from(segment[12] >> 4) * 4;
    if header_length < TCP_HEADER || header_length > segment.len() {
        return;
    }
    if checksum::tcp(source_ip, destination_ip, segment) != 0 {
        return;
    }
    let source_port = get16(segment, 0);
    let destination_port = get16(segment, 2);
    let sequence = get32(segment, 4);
    let acknowledgment = get32(segment, 8);
    let flags = segment[13];
    let payload = &segment[header_length..];

    let connection = socket_table().iter().position(|socket| {
        !matches!(socket.state, TcpState::Closed | TcpState::Listening)
            && socket.local_port == destination_port
            && socket.peer_ip == source_ip
            && socket.peer_port == source_port
    });
    let Some(index) = connection else {
        if flags & (TCP_SYN | TCP_ACK | TCP_RST) == TCP_SYN {
            open_connection(source_ip, source_mac, source_port, destination_port, sequence);
        }
        return;
    };
    unsafe { ACTIVE_SOCKET = index };

    if flags & TCP_RST != 0 {
        let socket = socket();
        socket.state = TcpState::Closed;
        clear_connection(socket);
        return;
    }

    match socket().state {
        TcpState::SynReceived => {
            if flags & TCP_ACK != 0
                && acknowledgment == socket().send_next
                && sequence == socket().receive_next
            {
                let socket = socket();
                socket.send_unacked = acknowledgment;
                socket.state = TcpState::Established;
                socket.last_packet = LastPacket::None;
                socket.retransmits = 0;
                if !payload.is_empty() {
                    handle_payload(sequence, payload);
                }
            } else if flags & TCP_SYN != 0 {
                let socket = socket();
                let _ = send_tcp(
                    TCP_SYN | TCP_ACK,
                    socket.initial_sequence,
                    socket.receive_next,
                    &[],
                );
            }
        }
        TcpState::Established => {
            if flags & TCP_ACK != 0 {
                handle_acknowledgment(acknowledgment);
            }
            if !payload.is_empty() {
                handle_payload(sequence, payload);
            }
            if flags & TCP_FIN != 0 {
                handle_fin(sequence, payload.len());
            }
        }
        TcpState::FinWait1 => {
            if flags & TCP_ACK != 0 && acknowledgment == socket().send_next {
                let socket = socket();
                socket.state = TcpState::Closed;
                socket.last_packet = LastPacket::None;
            }
            if !payload.is_empty() {
                handle_payload(sequence, payload);
            }
            if flags & TCP_FIN != 0 {
                handle_fin(sequence, payload.len());
            }
        }
        TcpState::LastAck => {
            if flags & TCP_ACK != 0 && acknowledgment == socket().send_next {
                let socket = socket();
                socket.state = TcpState::Closed;
                socket.last_packet = LastPacket::None;
            }
        }
        TcpState::Closed | TcpState::Listening => {}
    }
}

fn handle_arp(payload: &[u8], source_mac: [u8; 6]) {
    if payload.len() < 28
        || get16(payload, 0) != 1
        || get16(payload, 2) != 0x0800
        || payload[4] != 6
        || payload[5] != 4
    {
        return;
    }
    let operation = get16(payload, 6);
    let sender_mac = [
        payload[8],
        payload[9],
        payload[10],
        payload[11],
        payload[12],
        payload[13],
    ];
    let sender_ip = get32(payload, 14);
    let target_ip = get32(payload, 24);
    let sender_mac = if sender_mac == [0; 6] { source_mac } else { sender_mac };
    learn_arp(sender_ip, sender_mac);
    if operation == 1 && target_ip == MY_IP {
        let _ = send_arp(2, sender_ip, sender_mac, sender_mac);
    }
}

fn send_udp(
    source_port: u16,
    destination_ip: u32,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    if payload.len() > udp::MAX_PAYLOAD || destination_ip == 0 || destination_port == 0 {
        return false;
    }
    let Some(destination_mac) = resolve_mac(destination_ip) else {
        return false;
    };
    let mut frame = [0u8; frame::UDP_PREFIX + frame::MAX_UDP];
    let source = frame::Endpoint {
        mac: e1000::mac_address(),
        ip: MY_IP,
        port: source_port,
    };
    let destination = frame::Endpoint {
        mac: destination_mac,
        ip: destination_ip,
        port: destination_port,
    };
    let id = unsafe { IP_ID };
    let Some(frame_length) = frame::encode_udp(&mut frame, source, destination, id, payload) else {
        return false;
    };
    unsafe { IP_ID = id.wrapping_add(1) };
    e1000::adapter()
        .transmit_frame(&frame[..frame_length])
        .is_ok()
}

fn handle_udp(source_ip: u32, destination_ip: u32, segment: &[u8]) {
    let Some(datagram) = udp::parse_udp(source_ip, destination_ip, segment) else {
        return;
    };
    if datagram.destination_ip != MY_IP {
        return;
    }
    let index = {
        let table = udp_socket_table();
        table
            .iter()
            .position(|socket| {
                socket.in_use
                    && socket.local_port != 0
                    && socket.local_port == datagram.destination_port
                    && socket.peer_ip == datagram.source_ip
                    && socket.peer_port == datagram.source_port
            })
            .or_else(|| {
                table.iter().position(|socket| {
                    socket.in_use
                        && socket.local_port != 0
                        && socket.local_port == datagram.destination_port
                        && socket.peer_ip == 0
                        && socket.peer_port == 0
                })
            })
    };
    if let Some(index) = index {
        udp_socket_table()[index].enqueue(
            datagram.source_ip,
            datagram.source_port,
            datagram.payload,
        );
    }
}

fn handle_ipv4(packet: &[u8], source_mac: [u8; 6]) {
    let Some(ip) = udp::parse_ipv4(packet) else {
        return;
    };
    if ip.destination_ip != MY_IP {
        return;
    }
    learn_arp(ip.source_ip, source_mac);
    match ip.protocol {
        6 => handle_tcp(
            ip.source_ip,
            ip.destination_ip,
            ip.payload,
            source_mac,
        ),
        17 => handle_udp(ip.source_ip, ip.destination_ip, ip.payload),
        _ => {}
    }
}

pub fn receive_frame(frame: &[u8]) {
    if frame.len() < ETHERNET_HEADER {
        return;
    }
    let source_mac = [frame[6], frame[7], frame[8], frame[9], frame[10], frame[11]];
    match get16(frame, 12) {
        0x0806 => handle_arp(&frame[ETHERNET_HEADER..], source_mac),
        0x0800 => {
            if !qemu_diagnostics::receive_frame(frame) {
                handle_ipv4(&frame[ETHERNET_HEADER..], source_mac);
            }
        }
        _ => {}
    }
    crate::sched::notify();
}

pub fn init() -> bool {
    let flags = crate::sched::interrupt_save();
    let ready = e1000::init();
    unsafe { INITIALIZED = ready };
    if ready {
        qemu_diagnostics::init();
    }
    crate::sched::interrupt_restore(flags);
    ready
}

pub fn initialized() -> bool {
    unsafe { INITIALIZED }
}

pub fn on_irq() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::on_irq();
    }
    crate::sched::interrupt_restore(flags);
}

pub fn poll() {
    let flags = crate::sched::interrupt_save();
    if unsafe { INITIALIZED } {
        e1000::poll();
        qemu_diagnostics::poll();
        for index in 0..MAX_SOCKETS {
            unsafe { ACTIVE_SOCKET = index };
            drive_socket();
        }
        unsafe { ACTIVE_SOCKET = 0 };
    }
    crate::sched::interrupt_restore(flags);
}

pub fn socket_open() -> i64 {
    let flags = crate::sched::interrupt_save();
    let result = claim_socket(socket_table(), crate::sched::current_id())
        .map_or(WOULD_BLOCK, |index| index as i64);
    crate::sched::interrupt_restore(flags);
    result
}

pub fn bind(fd: u64, port: u16) -> i64 {
    if port == 0 {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let port_taken = port_held_by_other(socket_table(), port, crate::sched::current_id());
    let Some(socket) = socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    let result = if socket.state == TcpState::Closed && !port_taken {
        socket.local_port = port;
        0
    } else {
        ERROR
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn listen(fd: u64) -> i64 {
    let flags = crate::sched::interrupt_save();
    let Some(socket) = socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    let result = if socket.state == TcpState::Closed && socket.local_port != 0 {
        clear_connection(socket);
        socket.state = TcpState::Listening;
        0
    } else {
        ERROR
    };
    crate::sched::interrupt_restore(flags);
    result
}

/// Returns the descriptor of the next established connection. The listener
/// stays open.
pub fn accept(fd: u64) -> i64 {
    let flags = crate::sched::interrupt_save();
    let result = match socket_at(fd).map(|socket| socket.state) {
        None => INVALID,
        Some(TcpState::Listening) => {
            take_pending(socket_table(), fd as usize).map_or(WOULD_BLOCK, |index| index as i64)
        }
        Some(_) => ERROR,
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn send(fd: u64, bytes: &[u8]) -> i64 {
    if bytes.len() > 2048 {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let Some(socket) = socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    let result = if socket.state == TcpState::Established
        && !socket.close_pending
        && !socket.peer_closed
        && socket.send_len + bytes.len() <= SEND_CAPACITY
    {
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                socket.send_buffer.as_mut_ptr().add(socket.send_len),
                bytes.len(),
            );
        }
        socket.send_len += bytes.len();
        bytes.len() as i64
    } else if socket.state == TcpState::Established {
        WOULD_BLOCK
    } else {
        ERROR
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn receive(fd: u64, output: &mut [u8]) -> i64 {
    if output.len() > 2048 {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let Some(socket) = socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    let length = output.len().min(socket.receive_len);
    if length != 0 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                socket.receive_buffer.as_ptr(),
                output.as_mut_ptr(),
                length,
            );
            core::ptr::copy(
                socket.receive_buffer.as_ptr().add(length),
                socket.receive_buffer.as_mut_ptr(),
                socket.receive_len - length,
            );
        }
        socket.receive_len -= length;
    }
    let result = if length != 0 {
        length as i64
    } else if socket.peer_closed || socket.state == TcpState::Closed {
        0
    } else {
        WOULD_BLOCK
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn close(fd: u64) -> i64 {
    let flags = crate::sched::interrupt_save();
    let Some(socket) = socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    unsafe { ACTIVE_SOCKET = fd as usize };
    socket.owner = None;
    socket.closed_tick = timer::ticks();
    match socket.state {
        TcpState::Established => {
            socket.close_pending = true;
            maybe_send_fin();
        }
        TcpState::Listening => {
            abort_connection();
            for index in 0..MAX_SOCKETS {
                if socket_table()[index].pending == Some(fd as usize) {
                    unsafe { ACTIVE_SOCKET = index };
                    abort_connection();
                }
            }
        }
        TcpState::Closed | TcpState::SynReceived => abort_connection(),
        TcpState::FinWait1 | TcpState::LastAck => {}
    }
    crate::sched::interrupt_restore(flags);
    0
}

/// Closes every descriptor that an ending process still holds. Its connections
/// are reset, because nothing remains to finish the exchange.
pub fn release_process(pid: u32) {
    let flags = crate::sched::interrupt_save();
    for index in 0..MAX_SOCKETS {
        if socket_table()[index].owner == Some(pid) {
            unsafe { ACTIVE_SOCKET = index };
            abort_connection();
            socket_table()[index].owner = None;
        }
    }
    unsafe { ACTIVE_SOCKET = 0 };
    for socket in udp_socket_table() {
        if socket.in_use && socket.owner == pid {
            *socket = udp::Socket::EMPTY;
        }
    }
    crate::sched::interrupt_restore(flags);
}

pub fn udp_socket_open() -> i64 {
    let flags = crate::sched::interrupt_save();
    let mut result = WOULD_BLOCK;
    for index in 0..udp::MAX_SOCKETS {
        if !udp_socket_table()[index].in_use {
            udp_socket_table()[index] = udp::Socket::EMPTY;
            udp_socket_table()[index].in_use = true;
            udp_socket_table()[index].owner = crate::sched::current_id();
            result = (UDP_FD_BASE + index as u64) as i64;
            break;
        }
    }
    crate::sched::interrupt_restore(flags);
    result
}

pub fn udp_bind(fd: u64, port: u16) -> i64 {
    let Some(index) = udp_fd_index(fd) else {
        return INVALID;
    };
    if port == 0 {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    if udp_socket_at(fd).is_none() {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    }
    let table = udp_socket_table();
    if table.iter().any(|socket| socket.in_use && socket.local_port == port) {
        crate::sched::interrupt_restore(flags);
        return ERROR;
    }
    let result = if table[index].local_port != 0 {
        ERROR
    } else {
        table[index].local_port = port;
        0
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn udp_connect(fd: u64, destination_ip: u32, destination_port: u16) -> i64 {
    if destination_ip == 0 || destination_port == 0 || udp_fd_index(fd).is_none() {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let Some(socket) = udp_socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    let result = if socket.local_port != 0 {
        socket.peer_ip = destination_ip;
        socket.peer_port = destination_port;
        0
    } else {
        ERROR
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn udp_send(
    fd: u64,
    destination_ip: u32,
    destination_port: u16,
    bytes: &[u8],
) -> i64 {
    if bytes.len() > udp::MAX_PAYLOAD || udp_fd_index(fd).is_none() {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let Some(socket) = udp_socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    if socket.local_port == 0 {
        crate::sched::interrupt_restore(flags);
        return ERROR;
    }
    let destination_ip = if destination_ip == 0 {
        socket.peer_ip
    } else {
        destination_ip
    };
    let destination_port = if destination_port == 0 {
        socket.peer_port
    } else {
        destination_port
    };
    let result = if destination_ip == 0 || destination_port == 0 {
        ERROR
    } else if send_udp(
        socket.local_port,
        destination_ip,
        destination_port,
        bytes,
    ) {
        bytes.len() as i64
    } else {
        WOULD_BLOCK
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn udp_receive_from(
    fd: u64,
    output: &mut [u8],
    source_ip: &mut u32,
    source_port: &mut u16,
) -> i64 {
    if output.len() > 2048 || udp_fd_index(fd).is_none() {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let Some(socket) = udp_socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    let result = if socket.local_port == 0 {
        ERROR
    } else if let Some((length, ip, port)) = socket.receive(output) {
        *source_ip = ip;
        *source_port = port;
        length as i64
    } else {
        WOULD_BLOCK
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn udp_receive(fd: u64, output: &mut [u8]) -> i64 {
    let mut source_ip = 0;
    let mut source_port = 0;
    udp_receive_from(fd, output, &mut source_ip, &mut source_port)
}

pub fn udp_close(fd: u64) -> i64 {
    if udp_fd_index(fd).is_none() {
        return INVALID;
    }
    let flags = crate::sched::interrupt_save();
    let Some(socket) = udp_socket_at(fd) else {
        crate::sched::interrupt_restore(flags);
        return INVALID;
    };
    *socket = udp::Socket::EMPTY;
    crate::sched::interrupt_restore(flags);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_udp_encoder_round_trips_through_the_kernel_parser() {
        let a = frame::Endpoint { mac: [2, 0, 0, 0, 0, 1], ip: MY_IP, port: 5010 };
        let b = frame::Endpoint { mac: [2, 0, 0, 0, 0, 2], ip: GATEWAY_IP, port: 5000 };
        let mut buffer = [0xa5; 1514];
        for payload in [&b"odd"[..], &[0x45; udp::MAX_PAYLOAD]] {
            let len = frame::encode_udp(&mut buffer, a, b, 42, payload).unwrap();
            assert_eq!(&buffer[..6], &b.mac);
            assert_eq!(&buffer[6..12], &a.mac);
            let datagram = mantos_core::net::ipv4::parse(&buffer[14..len]).unwrap();
            assert_eq!((datagram.source_ip, datagram.destination_ip), (a.ip, b.ip));
            assert_eq!((datagram.source_port, datagram.destination_port), (a.port, b.port));
            assert_eq!(datagram.payload, payload);
        }
        assert!(frame::encode_udp(&mut buffer[..42], a, b, 0, b"x").is_none());
        assert!(frame::encode_udp(&mut buffer, a, b, 0, &[0; 1473]).is_none());
    }

    #[test]
    fn udp_descriptors_do_not_collide_with_tcp_descriptors() {
        assert_eq!(udp_fd_index(UDP_FD_BASE), Some(0));
        assert_eq!(udp_fd_index(UDP_FD_BASE + 3), Some(3));
        assert_eq!(udp_fd_index(UDP_FD_BASE - 1), None);
        assert_eq!(udp_fd_index(UDP_FD_BASE + 4), None);
    }

    #[test]
    fn a_claimed_socket_is_not_handed_out_twice() {
        let mut table = [Socket::EMPTY; 2];
        assert_eq!(claim_socket(&mut table, 1), Some(0));
        assert_eq!(claim_socket(&mut table, 2), Some(1));
        assert_eq!(claim_socket(&mut table, 3), None);
    }

    fn segment(source_port: u16, sequence: u32, acknowledgment: u32, flags: u8) -> [u8; 20] {
        let mut segment = [0u8; TCP_HEADER];
        put16(&mut segment, 0, source_port);
        put16(&mut segment, 2, 80);
        put32(&mut segment, 4, sequence);
        put32(&mut segment, 8, acknowledgment);
        segment[12] = 5 << 4;
        segment[13] = flags;
        let checksum = checksum::tcp(GATEWAY_IP, MY_IP, &segment);
        put16(&mut segment, 16, checksum);
        segment
    }

    // The only test that uses the global TCP table, because tests run in parallel.
    #[test]
    fn a_listener_accepts_several_clients_and_ignores_unfinished_handshakes() {
        let deliver = |port, sequence, acknowledgment, flags| {
            let segment = segment(port, sequence, acknowledgment, flags);
            handle_tcp(GATEWAY_IP, MY_IP, &segment, [2, 0, 0, 0, 0, 1]);
        };
        let listener = socket_open() as u64;
        assert_eq!((bind(listener, 80), listen(listener)), (0, 0));

        for port in [1001, 1002, 1003] {
            deliver(port, 500, 0, TCP_SYN);
        }
        deliver(1002, 500, 0, TCP_SYN);
        assert_eq!(accept(listener), WOULD_BLOCK);

        deliver(1002, 501, 0x1357_9be0, TCP_ACK);
        deliver(1003, 501, 0x1357_9be0, TCP_ACK);
        let first = accept(listener);
        let second = accept(listener);
        assert!(first > 0 && second > 0 && first != second);
        assert_eq!(accept(listener), WOULD_BLOCK);
        assert_eq!(accept(first as u64), ERROR);

        assert_eq!(close(first as u64), 0);
        assert_eq!(receive(first as u64, &mut [0; 1]), INVALID);
        assert_eq!(close(listener), 0);
        let half_open = socket_table().iter().find(|socket| socket.pending == Some(listener as usize));
        assert!(half_open.is_some_and(Socket::is_free));
        assert_eq!(receive(second as u64, &mut [0; 1]), WOULD_BLOCK);
        release_process(crate::sched::current_id());
    }

    #[test]
    fn waiting_connections_are_limited_per_listener() {
        let mut table = [Socket::EMPTY; MAX_PENDING + 3];
        table[0].owner = Some(1);
        table[0].local_port = 80;
        table[0].state = TcpState::Listening;
        assert!(claim_for_listener(&mut table, 23).is_none());
        for _ in 0..MAX_PENDING {
            let index = claim_for_listener(&mut table, 80).unwrap();
            assert_eq!(table[index].owner, Some(1));
            table[index].state = TcpState::SynReceived;
        }
        assert!(claim_for_listener(&mut table, 80).is_none());
        table[1].state = TcpState::Closed;
        assert_eq!(claim_for_listener(&mut table, 80), Some(1));
    }

    #[test]
    fn a_closed_descriptor_is_reused_only_after_its_connection_ends() {
        let mut table = [Socket::EMPTY; 1];
        table[0].state = TcpState::LastAck;
        assert_eq!(claim_socket(&mut table, 1), None);
        table[0].state = TcpState::Closed;
        assert_eq!(claim_socket(&mut table, 1), Some(0));
    }

    #[test]
    fn a_port_is_reserved_against_other_processes_until_released() {
        let mut table = [Socket::EMPTY; 2];
        table[0].owner = Some(1);
        table[0].local_port = 80;
        assert!(port_held_by_other(&table, 80, 2));
        assert!(!port_held_by_other(&table, 80, 1));
        assert!(!port_held_by_other(&table, 23, 2));
        table[0].owner = None;
        assert!(!port_held_by_other(&table, 80, 2));
    }

    #[test]
    fn fin_sequence_must_match_the_next_expected_sequence() {
        assert!(valid_fin_sequence(100, 4, 104));
        assert!(!valid_fin_sequence(100, 4, 105));
        assert!(!valid_fin_sequence(100, 4, 103));
        assert!(valid_fin_sequence(u32::MAX, 2, 1));
    }

    #[test]
    fn unbound_udp_sockets_cannot_receive() {
        let fd = udp_socket_open();
        assert!(fd >= UDP_FD_BASE as i64);
        let mut output = [0u8; 1];
        assert_eq!(udp_receive(fd as u64, &mut output), ERROR);
        assert_eq!(udp_close(fd as u64), 0);
    }
}
