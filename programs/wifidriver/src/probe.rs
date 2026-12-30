//! Opt-in, private radio-only IPv6 echo probe. Never configures the OS stack.
use core::net::Ipv6Addr;
use mantos_core::net::stack::{Link, Stack};
use mantos_sdk as sdk;

pub struct Probe {
    peer: Option<Ipv6Addr>,
    start: u64,
    next: u64,
    sent: u16,
    replies: u16,
    rx: u32,
    tx: u32,
    lease: bool,
}

static mut STACK: Stack = Stack::new();

pub fn stack() -> &'static mut Stack {
    // SAFETY: The module is single-threaded; each exchange borrows it once.
    unsafe { &mut *core::ptr::addr_of_mut!(STACK) }
}

fn link_local(text: &str) -> Option<Ipv6Addr> {
    let peer = text.trim().parse::<Ipv6Addr>().ok()?;
    peer.is_unicast_link_local().then_some(peer)
}

impl Probe {
    pub const fn new() -> Self {
        Self { peer: None, start: 0, next: 0, sent: 0, replies: 0, rx: 0, tx: 0, lease: false }
    }

    pub fn arm(&mut self, mac: [u8; 6], trial_identity: bool) -> bool {
        *self = Self::new();
        if !trial_identity { return false; }
        let mut bytes = [0; 64];
        let Some(peer) = sdk::read_file_range("/tmp/qca-ip6-probe", 0, &mut bytes)
            .and_then(|n| core::str::from_utf8(bytes.get(..n)?).ok()).and_then(link_local)
        else { return false };
        let s = stack();
        s.set_link(Link::Down);
        s.set_time(sdk::ticks());
        s.replace_adapter(mantos_core::net::stack::NetworkConfig::automatic(mac, None));
        s.set_link(Link::Up);
        self.start = sdk::ticks();
        self.next = self.start;
        self.peer = Some(peer);
        super::say(format_args!("wifi probe: experimental private DHCP and IPv6 echo started"));
        true
    }

    pub fn active(&self) -> bool { self.peer.is_some() }

    pub fn receive(&mut self, stack: &mut Stack, frame: &[u8]) {
        // Count only frames that the live protection passed and the firmware
        // addressed to our station, not shadow/group candidates.
        if frame.first().is_some_and(|byte| byte & 1 == 0) {
            self.rx = self.rx.saturating_add(1);
        }
        stack.receive_frame(frame);
    }

    pub fn poll(&mut self, stack: &mut Stack) {
        let Some(peer) = self.peer else { return };
        while stack.ping_receive(1) >= 0 {
            self.replies = self.replies.saturating_add(1);
        }
        let now = sdk::ticks();
        if stack.has_dhcp_lease() && !self.lease {
            self.lease = true;
            super::say(format_args!("wifi probe: private DHCP lease acquired"));
        }
        if now.wrapping_sub(self.start) >= 2500 || self.replies >= 3 && self.lease {
            super::say(format_args!("wifi probe: tx={} echo_sent={} unicast_rx={} replies={} lease={}",
                self.tx, self.sent, self.rx, self.replies, self.lease));
            self.peer = None;
            return;
        }
        stack.set_time(now);
        stack.poll();
        if self.sent < 3 && now >= self.next {
            if stack.ping_send6(1, peer, self.sent + 1) == 0 {
                self.sent += 1;
            }
            self.next = now + 100;
        }
    }

    pub fn transmitted(&mut self) { self.tx = self.tx.saturating_add(1); }
}
