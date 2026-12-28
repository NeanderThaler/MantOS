//! Single Ethernet link, one /64. No forwarding, fragments or extension headers.
use super::*;
type Mac = [u8; 6];
const NONE: Ipv6Addr = Ipv6Addr::UNSPECIFIED;
const START: usize = 14 + 40;
const ICMP: u8 = 58;
const ALL: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
const ROUTERS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 2);
const SECOND: u64 = dhcp::TICK_RATE;

fn deadline(now: u64, seconds: u32) -> u64 {
    if seconds == u32::MAX {
        u64::MAX
    } else {
        now.saturating_add(u64::from(seconds) * SECOND)
    }
}

fn option<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::from(*rest.get(1)?) * 8;
    if length == 0 || length > rest.len() {
        return None;
    }
    let (item, tail) = rest.split_at(length);
    *rest = tail;
    Some(item)
}

#[derive(Clone, Copy, PartialEq)]
enum Dad {
    Ready,
    Pending,
    Queued(usize),
    Waiting(u64),
    Duplicate,
}

pub(super) fn unicast(ip: Ipv6Addr) -> bool {
    !ip.is_multicast() && !ip.is_unspecified() && !ip.is_loopback() && ip.to_ipv4_mapped().is_none()
}
fn address(data: &[u8]) -> Ipv6Addr {
    Ipv6Addr::from(<[u8; 16]>::try_from(&data[..16]).unwrap())
}
fn solicited(ip: Ipv6Addr) -> Ipv6Addr {
    let mut bytes = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 1, 0xff00, 0).octets();
    bytes[13..].copy_from_slice(&ip.octets()[13..]);
    bytes.into()
}
fn multicast(ip: Ipv6Addr) -> Mac {
    let b = ip.octets();
    [0x33, 0x33, b[12], b[13], b[14], b[15]]
}
fn sum(src: Ipv6Addr, dst: Ipv6Addr, protocol: u8, data: &[u8]) -> u16 {
    let mut value = data.len() as u32 + u32::from(protocol);
    checksum::add_bytes(&mut value, &src.octets());
    checksum::add_bytes(&mut value, &dst.octets());
    checksum::add_bytes(&mut value, data);
    checksum::finish(value)
}

pub(super) struct Interface {
    link: Ipv6Addr,
    configured: Option<Ipv6Addr>,
    ip: Ipv6Addr,
    dad: Dad,
    preferred: u64,
    valid: u64,
    prefix: Ipv6Addr,
    on_link_until: u64,
    router: Ipv6Addr,
    gateway: Mac,
    expires: u64,
    attempts: u8,
    next_rs: u64,
    mac: Mac,
    neighbors: [(Ipv6Addr, Mac); NEIGHBORS],
    next: usize,
}
impl Interface {
    pub(super) const EMPTY: Self = Self {
        link: NONE,
        configured: None,
        ip: NONE,
        dad: Dad::Ready,
        preferred: 0,
        valid: 0,
        prefix: NONE,
        on_link_until: 0,
        router: NONE,
        gateway: [0; 6],
        expires: 0,
        attempts: 0,
        next_rs: 0,
        mac: [0; 6],
        neighbors: [(NONE, [0; 6]); NEIGHBORS],
        next: 0,
    };
    pub(super) fn new(mac: Mac, configured: Option<Ipv6Addr>) -> Self {
        let [a, b, c, d, e, f] = mac;
        let mut bytes = [0u8; 16];
        bytes[..2].copy_from_slice(&[0xfe, 0x80]);
        bytes[8..].copy_from_slice(&[a ^ 2, b, c, 0xff, 0xfe, d, e, f]);
        let link = configured
            .filter(|ip| ip.is_unicast_link_local())
            .unwrap_or(bytes.into());
        Self {
            link,
            configured,
            ip: configured.unwrap_or(NONE),
            mac,
            ..Self::EMPTY
        }
    }
    pub(super) fn reset(&mut self) {
        *self = Self::new(self.mac, self.configured);
    }
    pub(super) fn queue_cleared(&mut self) {
        if matches!(self.dad, Dad::Queued(_)) {
            self.dad = Dad::Pending;
        }
    }
    pub(super) fn sent(&mut self, index: usize, now: u64) {
        if self.dad == Dad::Queued(index) {
            self.dad = Dad::Waiting(now.saturating_add(SECOND));
        }
    }
    fn owns(&self, ip: Ipv6Addr) -> bool {
        ip != NONE && (ip == self.link || (ip == self.ip && self.dad == Dad::Ready))
    }
    fn source(&self, ip: Ipv6Addr) -> Ipv6Addr {
        if ip.is_unicast_link_local() {
            self.link
        } else {
            self.ip
        }
    }
    fn on_link(&self, ip: Ipv6Addr) -> bool {
        let prefix = self.configured.unwrap_or(self.prefix);
        ip.is_unicast_link_local()
            || self.owns(ip)
            || (prefix != NONE && prefix.octets()[..8] == ip.octets()[..8])
    }
    pub(super) fn routable(&self, ip: Ipv6Addr) -> bool {
        unicast(ip)
            && self.owns(self.source(ip))
            && (ip.is_unicast_link_local() || !self.ip.is_unicast_link_local())
            && (self.on_link(ip) || self.router != NONE)
    }
    pub(super) fn lookup(&self, ip: Ipv6Addr) -> Option<Mac> {
        if !self.routable(ip) {
            return None;
        }
        if self.owns(ip) {
            return Some(self.mac);
        }
        if !self.on_link(ip) || ip == self.router {
            return Some(self.gateway);
        }
        self.neighbors
            .iter()
            .find(|n| n.0 == ip && n.1 != [0; 6])
            .map(|n| n.1)
    }
    fn learn(&mut self, ip: Ipv6Addr, mac: Mac) {
        if self.owns(ip) || !unicast(ip) || !self.on_link(ip) {
            return;
        }
        let index = self
            .neighbors
            .iter()
            .position(|n| n.0 == ip)
            .unwrap_or_else(|| {
                let index = self.next;
                self.next = (index + 1) % NEIGHBORS;
                index
            });
        self.neighbors[index] = (ip, mac);
    }
    fn header(
        &self,
        frame: &mut [u8; MAX_FRAME],
        mac: Mac,
        src: Ipv6Addr,
        ip: Ipv6Addr,
        protocol: u8,
        length: usize,
    ) -> Option<usize> {
        if length > MAX_FRAME - START {
            return None;
        }
        frame[..6].copy_from_slice(&mac);
        frame[6..12].copy_from_slice(&self.mac);
        put16(frame, 12, 0x86dd);
        put32(frame, 14, 0x60000000);
        put16(frame, 18, length as u16);
        frame[20] = protocol;
        frame[21] = 64;
        frame[22..38].copy_from_slice(&src.octets());
        frame[38..START].copy_from_slice(&ip.octets());
        Some(START)
    }
    pub(super) fn tcp_header(
        &self,
        frame: &mut [u8; MAX_FRAME],
        config: &Config,
        mac: Mac,
        ip: IpAddr,
        id: u16,
        length: usize,
    ) -> Option<usize> {
        match ip {
            IpAddr::V4(ip) => {
                write_headers(frame, config, mac, ip.into(), PROTOCOL_TCP, id, length)
            }
            IpAddr::V6(ip) => {
                if !self.routable(ip) {
                    return None;
                }
                let next = if self.on_link(ip) { mac } else { self.gateway };
                self.header(frame, next, self.source(ip), ip, PROTOCOL_TCP, length)
            }
        }
    }
    pub(super) fn tcp_sum(&self, local: u32, peer: IpAddr, segment: &[u8]) -> u16 {
        match peer {
            IpAddr::V4(ip) => checksum::tcp(local, ip.into(), segment),
            IpAddr::V6(ip) => sum(self.source(ip), ip, PROTOCOL_TCP, segment),
        }
    }
}

impl Stack {
    pub fn address6(&self) -> Ipv6Addr {
        if self.v6.configured.is_some()
            || (self.v6.dad == Dad::Ready && self.now < self.v6.preferred)
        {
            self.v6.ip
        } else {
            self.v6.link
        }
    }
    pub fn bind6(&mut self, pid: u32, fd: u64, ip: Ipv6Addr, port: u16) -> i64 {
        if ip != NONE && !self.v6.owns(ip) {
            return INVALID;
        }
        if fd >= UDP_FD_BASE {
            let result = self.udp_bind(pid, fd, port);
            if result == 0 {
                self.udp_socket(pid, fd).unwrap().v6 = true;
            }
            result
        } else {
            let result = self.bind(pid, fd, port);
            if result == 0 {
                self.sockets[fd as usize].peer_ip = NONE.into();
            }
            result
        }
    }
    pub fn peer6(&mut self, pid: u32, fd: u64) -> Option<(Ipv6Addr, u16)> {
        let (_, socket) = self.socket(pid, fd)?;
        match socket.peer_ip {
            IpAddr::V6(ip) if socket.peer_port != 0 => Some((ip, socket.peer_port)),
            _ => None,
        }
    }
    pub fn udp_connect6(&mut self, pid: u32, fd: u64, ip: Ipv6Addr, port: u16) -> i64 {
        if !self.v6.routable(ip) || port == 0 {
            return INVALID;
        }
        let Some(socket) = self.udp_socket(pid, fd).filter(|s| s.v6) else {
            return INVALID;
        };
        socket.peer6 = ip;
        socket.peer_port = port;
        0
    }
    /// Prefix the datagram with its actual sender, including on unconnected sockets.
    pub fn udp_receive6(&mut self, pid: u32, fd: u64, output: &mut [u8]) -> i64 {
        let Some(socket) = self
            .udp_socket(pid, fd)
            .filter(|s| s.v6 && output.len() >= 18)
        else {
            return INVALID;
        };
        let Some((length, IpAddr::V6(ip), port)) = socket.receive(&mut output[18..]) else {
            return WOULD_BLOCK;
        };
        output[..16].copy_from_slice(&ip.octets());
        put16(output, 16, port);
        (length + 18) as i64
    }

    pub(super) fn send_udp6(
        &mut self,
        (local, ip, port): (u16, Ipv6Addr, u16),
        bytes: &[u8],
    ) -> i64 {
        if bytes.len() > MAX_FRAME - START - 8 || port == 0 || !self.v6.routable(ip) {
            return INVALID;
        }
        let Some(mac) = self.resolve6(ip) else {
            return WOULD_BLOCK;
        };
        let queued = self.queue.push(|frame| {
            let length = bytes.len() + 8;
            self.v6
                .header(frame, mac, self.v6.source(ip), ip, PROTOCOL_UDP, length)?;
            let data = &mut frame[START..START + length];
            put16(data, 0, local);
            put16(data, 2, port);
            put16(data, 4, length as u16);
            put16(data, 6, 0);
            data[8..].copy_from_slice(bytes);
            let check = sum(self.v6.source(ip), ip, PROTOCOL_UDP, data);
            put16(data, 6, if check == 0 { 0xffff } else { check });
            Some(START + length)
        });
        if queued {
            bytes.len() as i64
        } else {
            WOULD_BLOCK
        }
    }
    fn icmp6(&mut self, src: Ipv6Addr, mac: Mac, ip: Ipv6Addr, kind: u8, message: &[u8]) -> bool {
        self.queue.push(|frame| {
            self.v6.header(frame, mac, src, ip, ICMP, message.len())?;
            if matches!(kind, 133..=136) {
                frame[21] = 255;
            }
            let data = &mut frame[START..START + message.len()];
            data.copy_from_slice(message);
            data[0] = kind;
            put16(data, 2, 0);
            let check = sum(src, ip, ICMP, data);
            put16(data, 2, check);
            Some(START + message.len())
        })
    }
    pub(super) fn resolve6(&mut self, ip: Ipv6Addr) -> Option<Mac> {
        if let Some(mac) = self.v6.lookup(ip) {
            return Some(mac);
        }
        if !self.v6.routable(ip) {
            return None;
        }
        let dst = solicited(ip);
        let mut ns = [0; 32];
        ns[8..24].copy_from_slice(&ip.octets());
        ns[24..26].copy_from_slice(&[1, 1]);
        ns[26..].copy_from_slice(&self.v6.mac);
        if self.icmp6(self.v6.source(ip), multicast(dst), dst, 135, &ns) {
            // A zero MAC marks an outstanding solicitation, never a destination.
            self.v6.learn(ip, [0; 6]);
        }
        None
    }
    pub fn ping_send6(&mut self, pid: u32, ip: Ipv6Addr, sequence: u16) -> i64 {
        if !self.v6.routable(ip) {
            return INVALID;
        }
        let Some(mac) = self.resolve6(ip) else {
            return WOULD_BLOCK;
        };
        let Some(index) = self.ping_entry(pid, ip.into()) else {
            return ERROR;
        };
        let entry = &mut self.pings[index];
        if entry.request(sequence).is_none() {
            return ERROR;
        }
        let message = ping_message(entry.identifier, sequence, false);
        if self.icmp6(self.v6.source(ip), mac, ip, 128, &message) {
            0
        } else {
            WOULD_BLOCK
        }
    }
    fn forget_global(&mut self) {
        self.v6.ip = NONE;
        self.v6.dad = Dad::Ready;
        self.v6.preferred = 0;
        self.drop_matching(|ip| matches!(ip,IpAddr::V6(addr) if !addr.is_unicast_link_local()));
        self.event = true;
    }

    pub(super) fn advance6(&mut self) {
        if self.link != Link::Up || self.v6.link == NONE {
            return;
        }
        let now = self.now;
        if self.v6.router != NONE && now >= self.v6.expires {
            self.v6.router = NONE;
            self.v6.attempts = 0;
            self.v6.next_rs = now;
            self.event = true;
        }
        if now >= self.v6.on_link_until {
            self.v6.prefix = NONE;
        }
        if self.v6.configured.is_none() && self.v6.ip != NONE {
            if now >= self.v6.valid {
                self.forget_global();
            } else {
                match self.v6.dad {
                    Dad::Pending => {
                        let dst = solicited(self.v6.ip);
                        let mut ns = [0; 24];
                        ns[8..].copy_from_slice(&self.v6.ip.octets());
                        if self.icmp6(NONE, multicast(dst), dst, 135, &ns) {
                            self.v6.dad = Dad::Queued(
                                (self.queue.first + self.queue.count - 1) % QUEUE_LENGTH,
                            );
                        }
                    }
                    Dad::Waiting(end) if now >= end => {
                        self.v6.dad = Dad::Ready;
                        self.event = true;
                    }
                    _ => {}
                }
            }
        }
        if self.v6.attempts < 3 && now >= self.v6.next_rs {
            let mut rs = [0; 16];
            rs[8..10].copy_from_slice(&[1, 1]);
            rs[10..].copy_from_slice(&self.v6.mac);
            if self.icmp6(self.v6.link, multicast(ROUTERS), ROUTERS, 133, &rs) {
                self.v6.attempts += 1;
                self.v6.next_rs = now.saturating_add(4 * SECOND);
            }
        }
    }

    fn advertise(&mut self, src: Ipv6Addr, mac: Mac, data: &[u8]) {
        if !src.is_unicast_link_local() || data.len() < 16 {
            return;
        }
        // Parse the complete advertisement before changing either route.
        let mut options = &data[16..];
        let mut seen_mac = false;
        let mut autonomous = None;
        let mut direct = None;
        while !options.is_empty() {
            let Some(item) = option(&mut options) else {
                return;
            };
            match item[0] {
                1 => {
                    if seen_mac || item.len() != 8 || item[2..] != mac {
                        return;
                    }
                    seen_mac = true;
                }
                3 => {
                    if item.len() != 32 || item[2] > 128 {
                        return;
                    }
                    let valid = get32(item, 4);
                    let preferred = get32(item, 8);
                    if preferred > valid {
                        return;
                    }
                    if item[2] != 64 {
                        continue;
                    }
                    let mut bytes = self.v6.link.octets();
                    bytes[..8].copy_from_slice(&item[16..24]);
                    let ip = Ipv6Addr::from(bytes);
                    if ip.is_unicast_link_local() || !unicast(ip) || bytes[..8] == [0; 8] {
                        continue;
                    }
                    if item[3] & 0x80 != 0
                        && (self.v6.prefix == ip
                            || (self.v6.prefix == NONE && direct.is_none() && valid != 0))
                    {
                        direct = Some((ip, valid));
                    }
                    if item[3] & 0x40 != 0
                        && self.v6.configured.is_none()
                        && (self.v6.ip == ip
                            || (self.v6.ip == NONE
                                && autonomous.is_none()
                                && valid != 0
                                && preferred != 0))
                    {
                        autonomous = Some((ip, valid, preferred));
                    }
                }
                5 if item.len() != 8 => return,
                _ => {}
            }
        }
        let lifetime = get16(data, 6);
        if lifetime != 0 {
            self.v6.router = src;
            self.v6.gateway = mac;
            self.v6.expires = deadline(self.now, lifetime.into());
            self.v6.attempts = 3;
        } else if self.v6.router == src {
            self.v6.expires = self.now;
        }
        if let Some((ip, valid)) = direct {
            self.v6.prefix = ip;
            self.v6.on_link_until = deadline(self.now, valid);
        }
        if let Some((ip, valid, preferred)) = autonomous {
            if self.v6.ip != ip {
                self.v6.ip = ip;
                self.v6.dad = Dad::Pending;
            }
            self.v6.valid = deadline(self.now, valid);
            self.v6.preferred = deadline(self.now, preferred);
        }
        self.advance6();
        self.event = true;
    }

    pub(super) fn receive6(&mut self, frame: &[u8], local: bool) {
        let mac = mac_at(frame, 6);
        let src = address(&frame[22..]);
        let dst = address(&frame[38..]);
        let group = dst.is_multicast();
        let end = START + usize::from(get16(frame, 18));
        if (!local && self.link != Link::Up)
            || self.v6.link == NONE
            || frame[14] >> 4 != 6
            || frame[21] == 0
            || mac[0] & 1 != 0
            || mac == [0; 6]
            || (!local && (self.v6.owns(src) || mac == self.v6.mac))
            || (src != NONE && !unicast(src))
            || end > MAX_FRAME
            || end > frame.len()
            || if group {
                frame[..6] != multicast(dst)
            } else {
                !self.v6.owns(dst) || frame[..6] != self.v6.mac
            }
        {
            return;
        }
        let data = &frame[START..end];
        let protocol = frame[20];
        if protocol == ICMP && matches!(data.first(), Some(134..=136)) {
            if frame[21] != 255 || data.len() < 2 || data[1] != 0 || sum(src, dst, ICMP, data) != 0
            {
                return;
            }
            if data[0] == 134 {
                if !group || dst == ALL {
                    self.advertise(src, mac, data);
                }
                return;
            }
            if data.len() < 24 {
                return;
            }
            let target = address(&data[8..]);
            let request = data[0] == 135;
            if request {
                if (group && dst != solicited(target)) || (!group && src == NONE) {
                    return;
                }
            } else if src == NONE || (group && (dst != ALL || data[4] & 0x40 != 0)) {
                return;
            }
            let mut options = &data[24..];
            let mut link_option = false;
            while !options.is_empty() {
                let Some(item) = option(&mut options) else {
                    return;
                };
                if matches!(item[0], 1 | 2) {
                    if link_option
                        || item.len() != 8
                        || item[2..] != mac
                        || src == NONE
                        || (item[0] == 1) != request
                    {
                        return;
                    }
                    link_option = true;
                }
            }
            if target == self.v6.ip
                && matches!(self.v6.dad, Dad::Pending | Dad::Queued(_) | Dad::Waiting(_))
                && (!request || src == NONE)
            {
                self.v6.dad = Dad::Duplicate;
                return;
            }
            if request && self.v6.owns(target) {
                let mut reply = [0; 32];
                reply[8..24].copy_from_slice(&target.octets());
                reply[24..26].copy_from_slice(&[2, 1]);
                reply[26..].copy_from_slice(&self.v6.mac);
                if src == NONE {
                    reply[4] = 0x20;
                    self.icmp6(target, multicast(ALL), ALL, 136, &reply);
                } else {
                    self.v6.learn(src, mac);
                    reply[4] = 0x60;
                    self.icmp6(target, mac, src, 136, &reply);
                }
            } else if !request
                && !group
                && target == src
                && data[4] & 0x40 != 0
                && link_option
                && self.v6.neighbors.contains(&(src, [0; 6]))
            {
                self.v6.learn(src, mac);
                self.event = true;
            }
            return;
        }
        if group || !self.v6.routable(src) || (!self.v6.on_link(src) && mac != self.v6.gateway) {
            return;
        }
        match protocol {
            PROTOCOL_TCP if self.v6.source(src) == dst => self.handle_tcp(src.into(), data, mac),
            PROTOCOL_UDP
                if data.len() >= 8
                    && usize::from(get16(data, 4)) == data.len()
                    && get16(data, 6) != 0
                    && sum(src, dst, protocol, data) == 0 =>
            {
                let (port, local) = (get16(data, 0), get16(data, 2));
                if let Some(socket) = self.udp_sockets.iter_mut().find(|s| {
                    s.in_use
                        && s.v6
                        && s.local_port == local
                        && (s.peer_port == 0 || (s.peer6, s.peer_port) == (src, port))
                }) {
                    socket.enqueue(src.into(), port, &data[8..]);
                }
            }
            ICMP if data.len() >= 8 && data[1] == 0 && sum(src, dst, protocol, data) == 0 => {
                match data[0] {
                    128 => {
                        self.icmp6(dst, mac, src, 129, data);
                    }
                    129 => self.handle_ping_reply(src.into(), data),
                    _ => return,
                }
            }
            _ => return,
        }
        self.event = true;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{boxed::Box, vec::Vec};
    const MAC: Mac = [2, 0, 0, 0, 0, 1];
    const GW: Mac = [2, 0, 0, 0, 0, 2];
    const ROUTER: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 2);
    const GLOBAL: Ipv6Addr = Ipv6Addr::new(0xfd42, 6, 0, 0, 0, 0xff, 0xfe00, 1);
    const FAR: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 0x42, 0, 0, 0, 0, 0x80);

    fn host(configured: Option<Ipv6Addr>) -> Box<Stack> {
        let mut stack = Box::new(Stack::new());
        let mut settings = NetworkConfig::fixed(Config {
            mac: MAC,
            ..Config::EMPTY
        });
        settings.address6 = configured;
        stack.configure_network(settings);
        stack.set_random_source(|| Some(1234));
        stack.set_link(Link::Up);
        stack
    }
    fn take(stack: &mut Stack) -> Vec<u8> {
        let frame = stack.frame_to_send().unwrap().to_vec();
        assert_eq!(
            sum(
                address(&frame[22..]),
                address(&frame[38..]),
                frame[20],
                &frame[START..]
            ),
            0
        );
        stack.frame_sent();
        frame
    }
    fn seal(frame: &mut [u8], offset: usize) {
        put16(frame, START + offset, 0);
        let check = sum(
            address(&frame[22..]),
            address(&frame[38..]),
            frame[20],
            &frame[START..],
        );
        put16(frame, START + offset, check);
    }
    fn ra(dst: Ipv6Addr) -> [u8; START + 56] {
        let mut frame = [0; START + 56];
        frame[..6].copy_from_slice(&if dst.is_multicast() {
            multicast(dst)
        } else {
            MAC
        });
        frame[6..12].copy_from_slice(&GW);
        put16(&mut frame, 12, 0x86dd);
        frame[14] = 0x60;
        put16(&mut frame, 18, 56);
        frame[20] = ICMP;
        frame[21] = 255;
        frame[22..38].copy_from_slice(&ROUTER.octets());
        frame[38..START].copy_from_slice(&dst.octets());
        let data = &mut frame[START..];
        data[0] = 134;
        put16(data, 6, 3);
        data[16..18].copy_from_slice(&[1, 1]);
        data[18..24].copy_from_slice(&GW);
        data[24..28].copy_from_slice(&[3, 4, 64, 0xc0]);
        put32(data, 28, 5);
        put32(data, 32, 4);
        data[40..44].copy_from_slice(&[0xfd, 0x42, 0, 6]);
        seal(&mut frame, 2);
        frame
    }
    #[test]
    fn ipv6_discovery_is_bounded_and_bad_ra_is_atomic() {
        let mut s = host(None);
        for t in [0, 4, 8] {
            s.set_time(t * SECOND);
            let rs = take(&mut s);
            assert_eq!((rs[21], rs[START], address(&rs[38..])), (255, 133, ROUTERS));
            assert_eq!(&rs[START + 10..], &MAC);
        }
        s.set_time(16 * SECOND);
        let mut bad = ra(ALL);
        for n in 0..bad.len() {
            s.receive_frame(&bad[..n]);
        }
        bad[START + 2] ^= 1;
        s.receive_frame(&bad);
        s.receive_frame(&ra(ROUTERS));
        for (index, value) in [
            (21, 254),
            (22, 0x20),
            (START + 1, 1),
            (START + 17, 0),
            (START + 18, 3),
            (START + 25, 5),
            (START + 35, 6),
        ] {
            let mut bad = ra(ALL);
            bad[index] = value;
            seal(&mut bad, 2);
            s.receive_frame(&bad);
            assert_eq!((s.v6.router, s.v6.ip, s.v6.prefix), (NONE, NONE, NONE));
        }
        assert!(s.frame_to_send().is_none());
    }
    #[test]
    fn ipv6_routes_and_expires_router_preference_and_address_separately() {
        let mut s = host(None);
        let link = s.address6();
        take(&mut s);
        s.receive_frame(&ra(link));
        let dad = take(&mut s);
        assert_eq!(
            (
                dad.len(),
                dad[START],
                address(&dad[22..]),
                address(&dad[START + 8..])
            ),
            (START + 24, 135, NONE, GLOBAL)
        );
        assert_eq!(s.address6(), link);
        s.set_time(SECOND);
        assert_eq!(s.address6(), GLOBAL);
        assert_eq!(s.ping_send6(1, FAR, 42), 0);
        let mut echo = take(&mut s);
        assert_eq!(&echo[..6], &GW);
        echo[..6].copy_from_slice(&MAC);
        echo[6..12].copy_from_slice(&GW);
        echo[22..38].copy_from_slice(&FAR.octets());
        echo[38..START].copy_from_slice(&GLOBAL.octets());
        echo[START] = 129;
        seal(&mut echo, 2);
        s.receive_frame(&echo);
        assert_eq!(s.ping_receive(1), 42);
        let udp = s.udp_open(1) as u64;
        assert_eq!(s.bind6(1, udp, GLOBAL, 1234), 0);
        assert_eq!(s.udp_connect6(1, udp, FAR, 53), 0);
        assert_eq!(s.udp_send(1, udp, b"abc"), 3);
        let fd = s.open(1) as u64;
        assert_eq!(s.connect_ip(1, fd, FAR.into(), 80), WOULD_BLOCK);
        for protocol in [PROTOCOL_UDP, PROTOCOL_TCP] {
            let mut packet = take(&mut s);
            assert_eq!(&packet[..6], &GW);
            assert_eq!(
                (packet[20], address(&packet[22..]), address(&packet[38..])),
                (protocol, GLOBAL, FAR)
            );
            packet[..START].copy_from_slice(&echo[..START]);
            packet[20] = protocol;
            let length = packet.len() - START;
            put16(&mut packet, 18, length as u16);
            packet[START..START + 4].rotate_left(2);
            if protocol == PROTOCOL_TCP {
                let ack = get32(&packet, START + 4).wrapping_add(1);
                put32(&mut packet, START + 8, ack);
                packet[START + 13] = TCP_SYN | TCP_ACK;
                seal(&mut packet, 16);
                s.receive_frame(&packet);
                assert_eq!(take(&mut s)[START + 13], TCP_ACK);
                assert_eq!(s.connect_ip(1, fd, FAR.into(), 80), 0);
            } else {
                seal(&mut packet, 6);
                s.receive_frame(&packet);
                let mut payload = [0; 3];
                assert_eq!(s.udp_receive(1, udp, &mut payload), 3);
                assert_eq!(&payload, b"abc");
            }
        }
        assert_eq!(s.ping_send6(1, ROUTER, 43), 0);
        assert_eq!(address(&take(&mut s)[22..]), link);
        s.set_time(3 * SECOND);
        assert!(!s.v6.routable(FAR));
        assert_eq!(s.address6(), GLOBAL);
        s.set_time(4 * SECOND);
        assert_eq!(s.address6(), link);
        assert!(s.v6.owns(GLOBAL));
        s.set_time(5 * SECOND);
        assert!(!s.v6.owns(GLOBAL));
    }
    #[test]
    fn ipv6_dad_conflict_survives_refresh_and_static_survives_link_loss() {
        let mut s = host(None);
        let link = s.address6();
        take(&mut s);
        s.receive_frame(&ra(ALL));
        let mut other = take(&mut s);
        other[6..12].copy_from_slice(&GW);
        s.receive_frame(&other);
        s.receive_frame(&ra(ALL));
        s.set_time(SECOND);
        assert_eq!(s.address6(), link);
        assert!(!s.v6.routable(FAR));
        let mut fixed = host(Some(FAR));
        fixed.receive_frame(&ra(ALL));
        fixed.set_link(Link::Down);
        fixed.set_link(Link::Up);
        assert_eq!(fixed.address6(), FAR);
        assert_eq!(fixed.v6.router, NONE);
        assert!(fixed.v6.owns(link));
    }
}
