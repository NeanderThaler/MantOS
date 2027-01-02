//! Kernel ownership of the adapter side of the network module ring.

use super::module::{
    self, Direction, FrameQueue, FrameSlot, Listener, Pages, Ring, MAX_DEAD, MAX_FRAME,
    MAX_LISTENERS, PAGE_SIZE, RING_ACTIVE, RING_LOST, RING_PAGES,
};
use crate::messages::{self, SharedRef};
use crate::runtime::Target;
use crate::sched::{EVENT_FRAMES, EVENT_MESSAGE, EVENT_NETWORK};

static mut RING: Option<(SharedRef, *mut Ring)> = None;
static mut PAGES: RingPages = RingPages([core::ptr::null_mut(); RING_PAGES]);
static mut GENERATION: u32 = 0;
static mut OWNER: u32 = 0;
static mut LOST: bool = false;
static mut LISTENERS: [Listener; MAX_LISTENERS] = [Listener::EMPTY; MAX_LISTENERS];
static mut LISTENER_COUNT: usize = 0;
static mut BACKLOG: Backlog = Backlog::EMPTY;

const BACKLOG_FRAMES: usize = 16;

/// Frames of the adapter which wait for a place in the ring. The thread of the
/// adapter and the system call of the module both move them, so every use of it,
/// and of the writing side of the ring, is done with the interrupts off.
struct Backlog {
    frames: [FrameSlot; BACKLOG_FRAMES],
    head: usize,
    count: usize,
}

impl Backlog {
    const EMPTY: Self = Self { frames: [FrameSlot::EMPTY; BACKLOG_FRAMES], head: 0, count: 0 };

    fn clear(&mut self) {
        (self.head, self.count) = (0, 0);
    }

    /// Moves the oldest frame into the ring, if there is one and a place for it.
    fn move_one(&mut self, ring: &mut Ring, pages: &impl Pages) -> bool {
        if self.count == 0 {
            return false;
        }
        let frame = &self.frames[self.head];
        if !module::push(ring, pages, Direction::ToModule, &frame.bytes[..frame.length as usize]) {
            return false;
        }
        self.head = (self.head + 1) % BACKLOG_FRAMES;
        self.count -= 1;
        true
    }

    /// Puts a frame into the ring, or behind those which wait already.
    fn add(&mut self, ring: &mut Ring, pages: &impl Pages, frame: &[u8]) -> bool {
        if self.count == 0 && module::push(ring, pages, Direction::ToModule, frame) {
            return true;
        }
        if self.count == BACKLOG_FRAMES || frame.len() > MAX_FRAME {
            return false;
        }
        let slot = &mut self.frames[(self.head + self.count) % BACKLOG_FRAMES];
        slot.length = frame.len() as u32;
        slot.bytes[..frame.len()].copy_from_slice(frame);
        self.count += 1;
        true
    }
}

/// Runs `operation` with the interrupts off.
fn uninterrupted<T: Target, R>(operation: impl FnOnce() -> R) -> R {
    let saved = T::interrupt_save();
    let result = operation();
    T::interrupt_restore(saved);
    result
}

/// Moves waiting frames while there is room. `once` runs one step with the interrupts
/// off; between two frames they are on again.
fn move_all(mut once: impl FnMut() -> bool) -> bool {
    let mut moved = false;
    while once() {
        moved = true;
    }
    moved
}

/// The kernel's addresses of the pages. Valid while there is a ring.
#[derive(Clone, Copy)]
struct RingPages([*mut u8; RING_PAGES]);

impl Pages for RingPages {
    fn page(&self, number: usize) -> *mut u8 {
        self.0[number]
    }
}

fn pages() -> RingPages {
    unsafe { PAGES }
}

const MAX_CONNECTIONS: usize = 32;
const RESET_SLOTS: usize = 32;
const RESET_FRAME: usize = 54;

#[derive(Clone, Copy)]
struct Connection {
    used: bool,
    peer_mac: [u8; 6],
    local_ip: u32,
    peer_ip: u32,
    local_port: u16,
    peer_port: u16,
    local_sequence: u32,
    peer_sequence: u32,
}

impl Connection {
    const EMPTY: Self = Self {
        used: false,
        peer_mac: [0; 6],
        local_ip: 0,
        peer_ip: 0,
        local_port: 0,
        peer_port: 0,
        local_sequence: 0,
        peer_sequence: 0,
    };
}

static mut CONNECTIONS: [Connection; MAX_CONNECTIONS] = [Connection::EMPTY; MAX_CONNECTIONS];
static mut CONNECTION_NEXT: usize = 0;
static mut RESETS: [[u8; RESET_FRAME]; RESET_SLOTS] = [[0; RESET_FRAME]; RESET_SLOTS];
static mut RESET_LENGTHS: [u16; RESET_SLOTS] = [0; RESET_SLOTS];
static mut RESET_HEAD: usize = 0;
static mut RESET_COUNT: usize = 0;

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn same_connection(connection: &Connection, source_ip: u32, destination_ip: u32,
    source_port: u16, destination_port: u16) -> bool {
    connection.used && connection.peer_ip == source_ip && connection.local_ip == destination_ip
        && connection.peer_port == source_port && connection.local_port == destination_port
}

#[inline(never)]
fn observe_tcp(frame: &[u8]) {
    if frame.len() < 54 || frame[12..14] != [0x08, 0x00] {
        return;
    }
    let ip = &frame[14..];
    let header = usize::from(ip[0] & 0x0f) * 4;
    if ip[0] >> 4 != 4 || header < 20 || ip[9] != 6 || frame.len() < 14 + header + 20 {
        return;
    }
    let total = usize::from(be16(&ip[2..4]));
    if total < header + 20 || total > frame.len() - 14 {
        return;
    }
    let tcp = &frame[14 + header..14 + total];
    let tcp_header = usize::from(tcp[12] >> 4) * 4;
    if tcp_header < 20 || tcp_header > tcp.len() {
        return;
    }
    let source_ip = be32(&ip[12..16]);
    let destination_ip = be32(&ip[16..20]);
    let source_port = be16(&tcp[..2]);
    let destination_port = be16(&tcp[2..4]);
    let flags = tcp[13];
    let mut index = unsafe { CONNECTIONS.iter().position(|connection| {
        same_connection(connection, source_ip, destination_ip, source_port, destination_port)
    }) };
    if flags & 0x04 != 0 {
        if let Some(index) = index.take() {
            unsafe { CONNECTIONS[index] = Connection::EMPTY };
        }
        return;
    }
    let connection = Connection {
        used: true,
        peer_mac: frame[6..12].try_into().unwrap(),
        local_ip: destination_ip,
        peer_ip: source_ip,
        local_port: destination_port,
        peer_port: source_port,
        local_sequence: be32(&tcp[8..12]),
        peer_sequence: be32(&tcp[4..8]).wrapping_add((tcp.len() - tcp_header) as u32)
            .wrapping_add(u32::from(flags & 0x03 != 0)),
    };
    if index.is_none() {
        index = unsafe { CONNECTIONS.iter().position(|connection| !connection.used) };
    }
    let index = index.unwrap_or_else(|| {
        let index = unsafe { CONNECTION_NEXT };
        unsafe { CONNECTION_NEXT = (CONNECTION_NEXT + 1) % MAX_CONNECTIONS };
        index
    });
    unsafe { CONNECTIONS[index] = connection };
}

fn reset_frame(output: &mut [u8; RESET_FRAME], source_mac: [u8; 6], connection: &Connection) {
    output[..6].copy_from_slice(&connection.peer_mac);
    output[6..12].copy_from_slice(&source_mac);
    output[12..14].copy_from_slice(&[0x08, 0x00]);
    let (ip, tcp) = output[14..].split_at_mut(20);
    ip.fill(0);
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&40u16.to_be_bytes());
    ip[6] = 0x40;
    ip[8] = 64;
    ip[9] = 6;
    ip[12..16].copy_from_slice(&connection.local_ip.to_be_bytes());
    ip[16..20].copy_from_slice(&connection.peer_ip.to_be_bytes());
    let sum = super::checksum::ipv4(ip);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    tcp.fill(0);
    tcp[..2].copy_from_slice(&connection.local_port.to_be_bytes());
    tcp[2..4].copy_from_slice(&connection.peer_port.to_be_bytes());
    tcp[4..8].copy_from_slice(&connection.local_sequence.to_be_bytes());
    tcp[8..12].copy_from_slice(&connection.peer_sequence.to_be_bytes());
    tcp[12] = 5 << 4;
    tcp[13] = 0x14;
    let sum = super::checksum::tcp(connection.local_ip, connection.peer_ip, tcp);
    tcp[16..18].copy_from_slice(&sum.to_be_bytes());
}

fn queue_resets() {
    let Some(mac) = ring().map(|ring| ring.mac) else { return; };
    for connection in unsafe { &CONNECTIONS }.iter().filter(|connection| connection.used) {
        if unsafe { RESET_COUNT } == RESET_SLOTS {
            break;
        }
        let index = (unsafe { RESET_HEAD } + unsafe { RESET_COUNT }) % RESET_SLOTS;
        reset_frame(unsafe { &mut RESETS[index] }, mac, connection);
        unsafe {
            RESET_LENGTHS[index] = RESET_FRAME as u16;
            RESET_COUNT += 1;
        }
    }
    for connection in unsafe { &mut CONNECTIONS }.iter_mut() {
        connection.used = false;
    }
}

pub fn peek_reset(output: &mut [u8]) -> Option<usize> {
    if unsafe { RESET_COUNT } == 0 {
        return None;
    }
    let index = unsafe { RESET_HEAD };
    let length = unsafe { RESET_LENGTHS[index] } as usize;
    if output.len() < length {
        return None;
    }
    output[..length].copy_from_slice(&unsafe { RESETS[index] }[..length]);
    Some(length)
}

pub fn reset_sent() {
    if unsafe { RESET_COUNT } == 0 {
        return;
    }
    unsafe {
        RESET_HEAD = (RESET_HEAD + 1) % RESET_SLOTS;
        RESET_COUNT -= 1;
    }
}

fn ring() -> Option<&'static mut Ring> {
    unsafe { RING.as_mut().map(|(_, pointer)| &mut **pointer) }
}

fn sync_listeners() {
    if let Some(ring) = ring() {
        unsafe {
            ring.listener_count = LISTENER_COUNT as u32;
            ring.listeners = LISTENERS;
        }
    }
}

pub fn active() -> bool {
    ring().is_some_and(|ring| ring.state == RING_ACTIVE)
}

pub fn date<T: Target>() -> Option<u64> {
    let ring = ring().filter(|ring| ring.state == RING_ACTIVE)?;
    if ring.date_seconds == 0 {
        return None;
    }
    let elapsed = T::clock_us().saturating_sub(ring.date_micros) / 1_000_000;
    Some(ring.date_seconds.saturating_add(elapsed))
}

pub fn take_lost() -> bool {
    let lost = unsafe { core::mem::take(&mut LOST) };
    lost
}

pub fn attach<T: Target>(handle: u64, mac: u64) -> i64 {
    let owner = T::current_id();
    if !crate::modules::is_network_module::<T>(owner) || handle == 0 {
        return -1;
    }
    if !active() {
        snapshot_listeners::<T>();
    }
    if active() && unsafe { OWNER } != owner {
        detach::<T>(unsafe { OWNER });
    }
    if let Some((reference, _)) = unsafe { RING.take() } {
        messages::release_shared::<T>(reference);
    }
    let Some(reference) = messages::retain_shared::<T>(owner, handle) else {
        return -8;
    };
    if reference.len() < RING_PAGES * PAGE_SIZE as usize {
        messages::release_shared::<T>(reference);
        return -1;
    }
    let (date_seconds, date_micros) = T::date().map_or((0, 0), |seconds| (seconds, T::clock_us()));
    let mut pages = RingPages([core::ptr::null_mut(); RING_PAGES]);
    for (number, page) in pages.0.iter_mut().enumerate() {
        let Some(pointer) = reference.page::<T>(number).and_then(T::page_pointer) else {
            messages::release_shared::<T>(reference);
            return -1;
        };
        *page = pointer;
    }
    let pointer = pages.page(0).cast::<Ring>();
    unsafe {
        (*core::ptr::addr_of_mut!(BACKLOG)).clear();
        PAGES = pages;
        pointer.cast::<u8>().write_bytes(0, PAGE_SIZE as usize);
        (*pointer).state = RING_ACTIVE;
        (*pointer).generation = GENERATION.wrapping_add(1);
        (*pointer).mac = mac.to_le_bytes()[..6].try_into().unwrap();
        (*pointer).date_seconds = date_seconds;
        (*pointer).date_micros = date_micros;
        (*pointer).listeners = LISTENERS;
        (*pointer).listener_count = LISTENER_COUNT as u32;
        RING = Some((reference, pointer));
        OWNER = owner;
        LOST = false;
        GENERATION = (*pointer).generation;
    }
    T::notify(EVENT_NETWORK);
    T::notify(EVENT_MESSAGE);
    0
}

/// Attaches the ring with this handle. With 0, the module says that it has taken or
/// queued frames, or has news for programs.
pub fn attach_call<T: Target>(handle: u64) -> i64 {
    if handle == 0 {
        if !active() || unsafe { OWNER } != T::current_id() {
            return -1;
        }
        T::exchange_frames();
        return 0;
    }
    let Some(mac) = T::network_mac() else {
        return -1;
    };
    let mut bytes = [0; 8];
    bytes[..6].copy_from_slice(&mac);
    attach::<T>(handle, u64::from_le_bytes(bytes))
}

pub fn detach<T: Target>(owner: u32) {
    if unsafe { OWNER } != owner || unsafe { RING.is_none() } {
        return;
    }
    queue_resets();
    if let Some((reference, pointer)) = unsafe { RING.take() } {
        unsafe {
            (*pointer).state = RING_LOST;
            (*pointer).to_module = FrameQueue::EMPTY;
            (*pointer).to_kernel = FrameQueue::EMPTY;
        }
        messages::release_shared::<T>(reference);
    }
    unsafe {
        OWNER = 0;
        (*core::ptr::addr_of_mut!(BACKLOG)).clear();
        LOST = true;
    }
    T::notify(EVENT_NETWORK);
    T::notify(EVENT_FRAMES);
    T::notify(EVENT_MESSAGE);
}

/// Hands over frames that did not fit before.
pub fn pump<T: Target>() {
    let moved = move_all(|| {
        uninterrupted::<T, _>(|| {
            let Some(ring) = ring().filter(|ring| ring.state == RING_ACTIVE) else {
                return false;
            };
            // SAFETY: The interrupts are off, so this is the only use.
            unsafe { &mut *core::ptr::addr_of_mut!(BACKLOG) }.move_one(ring, &pages())
        })
    });
    if moved {
        T::notify(EVENT_FRAMES);
    }
}

#[inline(never)]
pub fn receive<T: Target>(frame: &[u8]) -> bool {
    pump::<T>();
    uninterrupted::<T, _>(|| {
        observe_tcp(frame);
        let Some(ring) = ring().filter(|ring| ring.state == RING_ACTIVE) else {
            return false;
        };
        // SAFETY: The interrupts are off, so this is the only use.
        let taken = unsafe { &mut *core::ptr::addr_of_mut!(BACKLOG) }.add(ring, &pages(), frame);
        if taken {
            T::notify(EVENT_FRAMES);
        }
        taken
    })
}

pub fn peek_frame(output: &mut [u8]) -> Option<usize> {
    let ring = ring().filter(|ring| ring.state == RING_ACTIVE)?;
    module::peek(ring, &pages(), Direction::ToKernel, output)
}

pub fn frame_sent<T: Target>() {
    if let Some(ring) = ring().filter(|ring| ring.state == RING_ACTIVE) {
        // The module may wait for a place.
        let full = ring.to_kernel.is_full();
        module::discard(ring, Direction::ToKernel);
        if full {
            T::notify(EVENT_FRAMES);
        }
    }
}

pub fn bind(owner: u32, fd: u64, port: u16) {
    let mut found = None;
    for (index, listener) in unsafe { &mut LISTENERS }.iter_mut().enumerate() {
        if listener.owner == owner && listener.fd == fd {
            found = Some(index);
            listener.port = port;
            listener.listening = 0;
            break;
        }
    }
    if found.is_none() && unsafe { LISTENER_COUNT } < MAX_LISTENERS {
        let index = unsafe { LISTENER_COUNT };
        unsafe { LISTENERS[index] = Listener { owner, fd, port, listening: 0 } };
        unsafe { LISTENER_COUNT += 1 };
    }
    sync_listeners();
}

pub fn listening(owner: u32, fd: u64) {
    for listener in unsafe { &mut LISTENERS }.iter_mut() {
        if listener.owner == owner && listener.fd == fd {
            listener.listening = 1;
        }
    }
    sync_listeners();
}

pub fn closed(owner: u32, fd: u64) {
    let mut index = 0;
    while index < unsafe { LISTENER_COUNT } {
        let listener = unsafe { LISTENERS[index] };
        if listener.owner == owner && listener.fd == fd {
            for next in index + 1..unsafe { LISTENER_COUNT } {
                unsafe { LISTENERS[next - 1] = LISTENERS[next] };
            }
            unsafe { LISTENER_COUNT -= 1 };
            unsafe { LISTENERS[LISTENER_COUNT] = Listener::EMPTY };
            sync_listeners();
            return;
        }
        index += 1;
    }
}

pub fn release<T: Target>(pid: u32) {
    if pid != 0 {
        if let Some(ring) = ring().filter(|ring| ring.state == RING_ACTIVE) {
            unsafe {
                if ring.dead_count < MAX_DEAD as u32 {
                    let index = (ring.dead_head + ring.dead_count) as usize % MAX_DEAD;
                    ring.dead[index] = pid;
                    ring.dead_count += 1;
                } else {
                    ring.dead_overflow = 1;
                }
                ring.event = 1;
            }
            T::notify(EVENT_FRAMES);
        }
    }
    let mut index = 0;
    while index < unsafe { LISTENER_COUNT } {
        if unsafe { LISTENERS[index] }.owner == pid {
            for next in index + 1..unsafe { LISTENER_COUNT } {
                unsafe { LISTENERS[next - 1] = LISTENERS[next] };
            }
            unsafe { LISTENER_COUNT -= 1 };
            unsafe { LISTENERS[LISTENER_COUNT] = Listener::EMPTY };
        } else {
            index += 1;
        }
    }
    sync_listeners();
}

pub fn snapshot_listeners<T: Target>() {
    T::network(|stack| {
        stack.for_each_listener(|owner, fd, port| {
            if unsafe { LISTENER_COUNT } == MAX_LISTENERS {
                return;
            }
            if unsafe { &LISTENERS }.iter().any(|listener| {
                listener.owner == owner && listener.fd == fd
            }) {
                return;
            }
            let index = unsafe { LISTENER_COUNT };
            unsafe {
                LISTENERS[index] = Listener { owner, fd, port, listening: 1 };
                LISTENER_COUNT += 1;
            }
        });
    });
    sync_listeners();
}

pub fn listener_snapshot() -> ([Listener; MAX_LISTENERS], usize) {
    unsafe { (LISTENERS, LISTENER_COUNT) }
}

pub fn restore_listeners_into(stack: &mut super::stack::Stack) {
    let (listeners, count) = listener_snapshot();
    for listener in &listeners[..count] {
        if listener.listening != 0 {
            let _ = stack.restore_listener(listener.owner, listener.fd, listener.port);
        }
    }
}

/// Whether the module has said that `fd`, a listener of this program, has no
/// connection waiting. Then `accept` needs no message to it.
pub fn nothing_to_accept(owner: u32, fd: u64) -> bool {
    let Some(ring) = ring().filter(|ring| ring.state == RING_ACTIVE) else {
        return false;
    };
    // SAFETY: A reference is valid. The module changes the word.
    let acceptable = unsafe { core::ptr::addr_of!(ring.acceptable).read_volatile() };
    let (listeners, count) = listener_snapshot();
    none_waiting(&listeners[..count], acceptable, owner, fd)
}

fn none_waiting(listeners: &[Listener], acceptable: u32, owner: u32, fd: u64) -> bool {
    fd < u64::from(u32::BITS)
        && acceptable & 1 << fd == 0
        && listeners.iter().any(|listener| {
            listener.owner == owner && listener.fd == fd && listener.listening != 0
        })
}

pub fn take_event() -> bool {
    let Some(ring) = ring() else {
        return false;
    };
    // Writing only when it is set cannot wipe out one which the module sets meanwhile.
    let event = ring.event != 0;
    if event {
        ring.event = 0;
    }
    event
}

pub fn restore_listeners() {
    if let Some(ring) = ring().filter(|ring| ring.state == RING_ACTIVE) {
        ring.event = 1;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::cell::{Cell, UnsafeCell};
    use std::boxed::Box;

    /// The ring's pages, with a timer that switches to the other user of the backlog
    /// as soon as a page is touched while the interrupts are on.
    struct Preempting<'a> {
        memory: &'a UnsafeCell<[[u64; 512]; RING_PAGES]>,
        interrupts_off: &'a Cell<bool>,
        other: Option<&'a dyn Fn()>,
        fired: Cell<bool>,
    }

    impl Pages for Preempting<'_> {
        fn page(&self, number: usize) -> *mut u8 {
            if !self.interrupts_off.get() && !self.fired.replace(true) {
                if let Some(other) = self.other {
                    other();
                }
            }
            unsafe { self.memory.get().cast::<[u64; 512]>().add(number).cast() }
        }
    }

    #[test]
    fn two_users_of_the_backlog_move_each_frame_once() {
        let memory = Box::new(UnsafeCell::new([[0; 512]; RING_PAGES]));
        let interrupts_off = Cell::new(false);
        let ring = UnsafeCell::new(Ring::EMPTY);
        let backlog = UnsafeCell::new(Box::new(Backlog::EMPTY));
        let plain = Preempting {
            memory: &memory, interrupts_off: &interrupts_off, other: None, fired: Cell::new(false),
        };
        // Fill the ring, so that two frames wait.
        unsafe {
            for number in 0..module::FRAME_SLOTS as u8 + 2 {
                assert!((**backlog.get()).add(&mut *ring.get(), &plain, &[number; 60]));
            }
            assert_eq!((**backlog.get()).count, 2);
            let mut output = [0; MAX_FRAME];
            for _ in 0..2 {
                module::pop(&mut *ring.get(), &plain, Direction::ToModule, &mut output).unwrap();
            }
        }

        let locked = |pages: &Preempting| {
            move_all(|| {
                let before = interrupts_off.replace(true);
                let moved = unsafe { (**backlog.get()).move_one(&mut *ring.get(), pages) };
                interrupts_off.set(before);
                moved
            })
        };
        let other = || {
            locked(&plain);
        };
        let first = Preempting {
            memory: &memory, interrupts_off: &interrupts_off, other: Some(&other), fired: Cell::new(false),
        };
        assert!(locked(&first));

        assert_eq!(unsafe { (**backlog.get()).count }, 0);
        let mut output = [0; MAX_FRAME];
        let mut arrived = std::vec::Vec::new();
        while module::pop(unsafe { &mut *ring.get() }, &plain, Direction::ToModule, &mut output).is_some() {
            arrived.push(output[0]);
        }
        assert_eq!(arrived, (2..module::FRAME_SLOTS as u8 + 2).collect::<std::vec::Vec<_>>());
    }

    #[test]
    fn accept_is_answered_at_once_only_for_a_listener_with_nothing_waiting() {
        let listeners = [
            Listener { owner: 7, fd: 2, port: 80, listening: 1 },
            Listener { owner: 7, fd: 3, port: 81, listening: 0 },
        ];
        assert!(none_waiting(&listeners, 0, 7, 2));
        assert!(!none_waiting(&listeners, 1 << 2, 7, 2), "one waits");
        assert!(!none_waiting(&listeners, 0, 8, 2), "another program");
        assert!(!none_waiting(&listeners, 0, 7, 3), "not listening");
        assert!(!none_waiting(&listeners, 0, 7, 100));
    }
}
