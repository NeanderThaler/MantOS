//! Bounded ARM keyboard and mouse queues for boot HID events.
//!
//! The USB polling context is the sole producer; syscall consumers run with
//! interrupts disabled. Atomics are 32-bit on ARMv6 and do not require a
//! 64-bit atomic instruction.

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicUsize, Ordering};

use mantos_core::hid::{KeyEvent, MouseEvent};
use mantos_core::keyboard_layout::{alt_gr_code, layout};

use crate::hid::InputEvent;

pub const KEY_QUEUE_CAPACITY: usize = 256;
pub const MOUSE_QUEUE_CAPACITY: usize = 64;

static mut KEYS: [u8; KEY_QUEUE_CAPACITY] = [0; KEY_QUEUE_CAPACITY];
static mut MOUSE: [MouseEvent; MOUSE_QUEUE_CAPACITY] = [MouseEvent::EMPTY; MOUSE_QUEUE_CAPACITY];
static KEY_HEAD: AtomicUsize = AtomicUsize::new(0);
static KEY_TAIL: AtomicUsize = AtomicUsize::new(0);
static MOUSE_HEAD: AtomicUsize = AtomicUsize::new(0);
static MOUSE_TAIL: AtomicUsize = AtomicUsize::new(0);
static KEY_DROPPED: AtomicUsize = AtomicUsize::new(0);
static MOUSE_DROPPED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct AltGrState {
    alt_gr: bool,
    control: bool,
}

impl AltGrState {
    const fn new() -> Self {
        Self {
            alt_gr: false,
            control: false,
        }
    }
}

static mut ALT_GR_STATE: AltGrState = AltGrState::new();

/// Encodes one key event into at most three PS/2 set-1 bytes. State changes are
/// retained even when the queue cannot accept the complete event.
fn encode_key(state: &mut AltGrState, event: KeyEvent) -> ([u8; 3], usize) {
    let pressed = event.pressed;
    let release = if pressed { 0 } else { 0x80 };
    if event.extended {
        if event.scancode == 0x38 {
            state.alt_gr = pressed;
        }
        return ([0xe0, event.scancode | release, 0], 2);
    }

    if event.scancode == 0x1d {
        state.control = pressed;
    }
    if state.alt_gr {
        if let Some(code) = alt_gr_code(event.scancode & 0x7f, layout()) {
            if !pressed {
                return ([code | 0x80, 0, 0], 1);
            }
            if state.control {
                return ([0x9d, code, 0x1d], 3);
            }
            return ([code, 0, 0], 1);
        }
    }
    ([event.scancode | release, 0, 0], 1)
}

fn push_key(event: KeyEvent) {
    let state = unsafe { &mut *addr_of_mut!(ALT_GR_STATE) };
    let (bytes, len) = encode_key(state, event);
    let head = KEY_HEAD.load(Ordering::Relaxed);
    let tail = KEY_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) + len > KEY_QUEUE_CAPACITY {
        KEY_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    for (offset, byte) in bytes.iter().take(len).enumerate() {
        unsafe { KEYS[head.wrapping_add(offset) % KEY_QUEUE_CAPACITY] = *byte };
    }
    KEY_HEAD.store(head.wrapping_add(len), Ordering::Release);
}

fn push_mouse(event: MouseEvent) {
    let head = MOUSE_HEAD.load(Ordering::Relaxed);
    let tail = MOUSE_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= MOUSE_QUEUE_CAPACITY {
        MOUSE_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    unsafe { MOUSE[head % MOUSE_QUEUE_CAPACITY] = event };
    MOUSE_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

pub fn push(event: InputEvent) {
    match event {
        InputEvent::Key(event) => push_key(event),
        InputEvent::Mouse(event) => push_mouse(event),
    }
    #[cfg(target_arch = "arm")]
    crate::sched::notify(mantos_core::sched::EVENT_KEY);
}

pub fn read_key() -> Option<u8> {
    let tail = KEY_TAIL.load(Ordering::Relaxed);
    let head = KEY_HEAD.load(Ordering::Acquire);
    if tail == head {
        return None;
    }
    let byte = unsafe { KEYS[tail % KEY_QUEUE_CAPACITY] };
    KEY_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(byte)
}

pub fn has_mouse() -> bool {
    MOUSE_HEAD.load(Ordering::Acquire) != MOUSE_TAIL.load(Ordering::Acquire)
}

pub fn read_mouse() -> Option<MouseEvent> {
    let tail = MOUSE_TAIL.load(Ordering::Relaxed);
    let head = MOUSE_HEAD.load(Ordering::Acquire);
    if tail == head {
        return None;
    }
    let event = unsafe { MOUSE[tail % MOUSE_QUEUE_CAPACITY] };
    MOUSE_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(event)
}

pub fn dropped_keys() -> usize {
    KEY_DROPPED.load(Ordering::Relaxed)
}

pub fn dropped_mouse() -> usize {
    MOUSE_DROPPED.load(Ordering::Relaxed)
}

pub fn reset() {
    KEY_HEAD.store(0, Ordering::Relaxed);
    KEY_TAIL.store(0, Ordering::Relaxed);
    MOUSE_HEAD.store(0, Ordering::Relaxed);
    MOUSE_TAIL.store(0, Ordering::Relaxed);
    KEY_DROPPED.store(0, Ordering::Relaxed);
    MOUSE_DROPPED.store(0, Ordering::Relaxed);
    unsafe { ALT_GR_STATE = AltGrState::new() };
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    use super::*;

    pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn key(scancode: u8, extended: bool, pressed: bool) -> InputEvent {
        InputEvent::Key(KeyEvent::new(scancode, extended, pressed))
    }

    #[test]
    fn queues_extended_keys_and_altgr_like_the_pc_driver() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset();
        push(key(0x38, true, true));
        push(key(0x10, false, true));
        push(key(0x10, false, false));
        push(key(0x38, true, false));
        let mut bytes = [0; 8];
        let mut len = 0;
        while let Some(byte) = read_key() {
            bytes[len] = byte;
            len += 1;
        }
        assert_eq!(&bytes[..len], &[0xe0, 0x38, 0x60, 0xe0, 0xe0, 0xb8]);
    }

    #[test]
    fn altgr_and_control_match_the_pc_encoding() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset();
        push(key(0x38, true, true));
        push(key(0x1d, false, true));
        push(key(0x10, false, true));
        push(key(0x10, false, false));
        push(key(0x1d, false, false));
        push(key(0x38, true, false));
        let mut bytes = [0; 10];
        let mut len = 0;
        while let Some(byte) = read_key() {
            bytes[len] = byte;
            len += 1;
        }
        assert_eq!(
            &bytes[..len],
            &[0xe0, 0x38, 0x1d, 0x9d, 0x60, 0x1d, 0xe0, 0x9d, 0xe0, 0xb8]
        );
    }

    #[test]
    fn key_queue_wraps_without_losing_event_bytes() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset();
        let start = usize::MAX - 1;
        KEY_HEAD.store(start, Ordering::Relaxed);
        KEY_TAIL.store(start, Ordering::Relaxed);
        push(key(0x1c, true, true));
        push(key(0x1e, false, true));
        push(key(0x1c, true, false));
        let mut bytes = [0; 5];
        let mut len = 0;
        while let Some(byte) = read_key() {
            bytes[len] = byte;
            len += 1;
        }
        assert_eq!(&bytes[..len], &[0xe0, 0x1c, 0x1e, 0xe0, 0x9c]);
    }

    #[test]
    fn queues_bounded_mouse_events_and_reports_drops() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset();
        for index in 0..MOUSE_QUEUE_CAPACITY {
            push(InputEvent::Mouse(MouseEvent {
                dx: index as i16,
                ..MouseEvent::EMPTY
            }));
        }
        push(InputEvent::Mouse(MouseEvent::EMPTY));
        assert_eq!(dropped_mouse(), 1);
        for index in 0..MOUSE_QUEUE_CAPACITY {
            assert_eq!(read_mouse().unwrap().dx, index as i16);
        }
        assert!(read_mouse().is_none());
    }

    #[test]
    fn key_queue_drops_a_whole_event_when_it_does_not_fit() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset();
        for _ in 0..KEY_QUEUE_CAPACITY {
            push(key(0x1e, false, true));
        }
        push(key(0x38, true, true));
        assert_eq!(dropped_keys(), 1);
        assert_eq!(read_key(), Some(0x1e));
    }
}
