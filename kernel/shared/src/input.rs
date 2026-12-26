//! The keyboard and mouse queues of both kernels.
//!
//! Both queues have one producer and one consumer. The producer writes the
//! entries and then publishes them by storing the head with `Release`; the
//! consumer reads the head with `Acquire` before it reads them. It frees them by
//! storing the tail with `Release`, which the producer reads with `Acquire`. The
//! indices only count up and wrap. Each side reads its own index `Relaxed`.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::hid::{KeyEvent, MouseEvent};
use crate::keyboard_layout::{alt_gr_code, Layout};

/// Bytes of scancodes which wait for a program.
pub const KEY_CAPACITY: usize = 256;
pub const MOUSE_CAPACITY: usize = 64;
/// A mouse event as `SYS_GFX_MOUSE` gives it to a program.
pub const MOUSE_EVENT_BYTES: usize = 10;

/// `dx` and `dy`, a byte each for left, right, middle and overflow, then
/// `wheel`, all little endian.
pub fn mouse_bytes(event: MouseEvent) -> [u8; MOUSE_EVENT_BYTES] {
    let mut bytes = [0; MOUSE_EVENT_BYTES];
    bytes[..2].copy_from_slice(&event.dx.to_le_bytes());
    bytes[2..4].copy_from_slice(&event.dy.to_le_bytes());
    bytes[4..8].copy_from_slice(
        &[event.left, event.right, event.middle, event.overflow].map(u8::from),
    );
    bytes[8..].copy_from_slice(&event.wheel.to_le_bytes());
    bytes
}

/// The length must be a power of two, so that the wrapping indices stay in step.
struct Ring<T: Copy, const N: usize> {
    entries: UnsafeCell<[T; N]>,
    head: AtomicUsize,
    tail: AtomicUsize,
    lost: AtomicUsize,
}

impl<T: Copy, const N: usize> Ring<T, N> {
    const fn new(empty: T) -> Self {
        Self {
            entries: UnsafeCell::new([empty; N]),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            lost: AtomicUsize::new(0),
        }
    }

    /// Queues all of `items`, or none of them and counts that.
    ///
    /// # Safety
    /// Only one producer at a time.
    unsafe fn push(&self, items: &[T]) {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) + items.len() > N {
            self.lost.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let entries = self.entries.get().cast::<T>();
        for (offset, item) in items.iter().enumerate() {
            entries.add(head.wrapping_add(offset) % N).write(*item);
        }
        self.head
            .store(head.wrapping_add(items.len()), Ordering::Release);
    }

    /// # Safety
    /// Only one consumer at a time.
    unsafe fn pop(&self) -> Option<T> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let item = self.entries.get().cast::<T>().add(tail % N).read();
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(item)
    }

    fn is_empty(&self) -> bool {
        self.head.load(Ordering::Acquire) == self.tail.load(Ordering::Acquire)
    }

    fn reset(&self) {
        self.head.store(0, Ordering::Relaxed);
        self.tail.store(0, Ordering::Relaxed);
        self.lost.store(0, Ordering::Relaxed);
    }
}

/// What AltGr needs to know about the keys before, as PS/2 set-1 bytes.
struct AltGr {
    /// The last byte was the 0xE0 prefix.
    extended: bool,
    alt_gr: bool,
    control: bool,
}

impl AltGr {
    const fn new() -> Self {
        Self {
            extended: false,
            alt_gr: false,
            control: false,
        }
    }

    /// A byte behind the prefix. AltGr is the right Alt key.
    fn extended(&mut self, byte: u8) {
        match byte {
            0x38 => self.alt_gr = true,
            0xB8 => self.alt_gr = false,
            _ => {}
        }
    }

    /// A byte without the prefix. Returns what a program gets for it.
    fn plain(&mut self, byte: u8, layout: Layout) -> ([u8; 3], usize) {
        match byte {
            0x1D => self.control = true,
            0x9D => self.control = false,
            _ => {}
        }
        if self.alt_gr {
            if let Some(code) = alt_gr_code(byte & 0x7F, layout) {
                if byte & 0x80 != 0 {
                    return ([code | 0x80, 0, 0], 1);
                }
                // Control is released around the character, or it would be a shortcut.
                if self.control {
                    return ([0x9D, code, 0x1D], 3);
                }
                return ([code, 0, 0], 1);
            }
        }
        ([byte, 0, 0], 1)
    }
}

/// The input which waits for a program. An event which does not fit is dropped
/// whole and counted; what it says about AltGr and Control is kept.
///
/// The `unsafe` methods need one caller at a time for each role. The key
/// producer is `push_scancode` or `push_key`.
pub struct Input {
    keys: Ring<u8, KEY_CAPACITY>,
    mouse: Ring<MouseEvent, MOUSE_CAPACITY>,
    /// Only the key producer uses it.
    alt_gr: UnsafeCell<AltGr>,
}

// SAFETY: The callers of the unsafe methods keep one producer and one consumer.
unsafe impl Sync for Input {}

impl Default for Input {
    fn default() -> Self {
        Self::new()
    }
}

impl Input {
    pub const fn new() -> Self {
        Self {
            keys: Ring::new(0),
            mouse: Ring::new(MouseEvent::EMPTY),
            alt_gr: UnsafeCell::new(AltGr::new()),
        }
    }

    /// Queues one byte as a PS/2 keyboard sends it.
    ///
    /// # Safety
    /// Only one key producer at a time.
    pub unsafe fn push_scancode(&self, byte: u8, layout: Layout) {
        let state = &mut *self.alt_gr.get();
        if byte == 0xE0 {
            state.extended = true;
        } else if state.extended {
            state.extended = false;
            state.extended(byte);
        } else {
            let (bytes, length) = state.plain(byte, layout);
            self.keys.push(&bytes[..length]);
            return;
        }
        self.keys.push(&[byte]);
    }

    /// Queues the bytes of one key, together with its prefix.
    ///
    /// # Safety
    /// Only one key producer at a time.
    pub unsafe fn push_key(&self, event: KeyEvent, layout: Layout) {
        let state = &mut *self.alt_gr.get();
        let byte = event.scancode | if event.pressed { 0 } else { 0x80 };
        if event.extended {
            state.extended(byte);
            self.keys.push(&[0xE0, byte]);
        } else {
            let (bytes, length) = state.plain(byte, layout);
            self.keys.push(&bytes[..length]);
        }
    }

    /// # Safety
    /// Only one mouse producer at a time.
    pub unsafe fn push_mouse(&self, event: MouseEvent) {
        self.mouse.push(&[event]);
    }

    /// # Safety
    /// Only one key consumer at a time.
    pub unsafe fn read_key(&self) -> Option<u8> {
        self.keys.pop()
    }

    /// # Safety
    /// Only one mouse consumer at a time.
    pub unsafe fn read_mouse(&self) -> Option<MouseEvent> {
        self.mouse.pop()
    }

    pub fn has_mouse(&self) -> bool {
        !self.mouse.is_empty()
    }

    /// Keyboard events which did not fit since the last reset.
    pub fn lost_keys(&self) -> usize {
        self.keys.lost.load(Ordering::Relaxed)
    }

    pub fn lost_mouse(&self) -> usize {
        self.mouse.lost.load(Ordering::Relaxed)
    }

    /// Empties the key queue and forgets which keys are held.
    ///
    /// # Safety
    /// No key producer or consumer may run.
    pub unsafe fn reset_keys(&self) {
        self.keys.reset();
        *self.alt_gr.get() = AltGr::new();
    }

    /// # Safety
    /// No mouse producer or consumer may run.
    pub unsafe fn reset_mouse(&self) {
        self.mouse.reset();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    // Each test has its own `Input` and one thread, so the unsafe methods are sound.
    fn scancodes(input: &Input, bytes: &[u8], layout: Layout) {
        for &byte in bytes {
            unsafe { input.push_scancode(byte, layout) };
        }
    }

    fn key(input: &Input, scancode: u8, extended: bool, pressed: bool) {
        let event = KeyEvent::new(scancode, extended, pressed);
        unsafe { input.push_key(event, Layout::German) };
    }

    fn keys(input: &Input) -> Vec<u8> {
        core::iter::from_fn(|| unsafe { input.read_key() }).collect()
    }

    fn typed(bytes: &[u8], layout: Layout) -> Vec<u8> {
        let input = Input::new();
        scancodes(&input, bytes, layout);
        keys(&input)
    }

    fn moved(input: &Input, dx: i16) {
        let event = MouseEvent {
            dx,
            ..MouseEvent::EMPTY
        };
        unsafe { input.push_mouse(event) };
    }

    #[test]
    fn german_alt_gr_produces_private_codes() {
        assert_eq!(
            typed(&[0xE0, 0x38, 0x10, 0x90, 0xE0, 0xB8, 0x10], Layout::German),
            [0xE0, 0x38, 0x60, 0xE0, 0xE0, 0xB8, 0x10]
        );
    }

    #[test]
    fn alt_gr_with_control_synthesizes_control_release() {
        assert_eq!(
            typed(&[0xE0, 0x38, 0x1D, 0x10], Layout::German),
            [0xE0, 0x38, 0x1D, 0x9D, 0x60, 0x1D]
        );
    }

    #[test]
    fn extended_keys_are_not_mapped_while_alt_gr_is_held() {
        assert_eq!(
            typed(&[0xE0, 0x38, 0xE0, 0x1C], Layout::German),
            [0xE0, 0x38, 0xE0, 0x1C]
        );
    }

    #[test]
    fn english_alt_gr_input_is_unchanged() {
        let bytes = [0xE0, 0x38, 0x10, 0x90, 0xE0, 0xB8, 0x10];
        assert_eq!(typed(&bytes, Layout::English), bytes);
    }

    #[test]
    fn key_events_give_the_bytes_of_a_ps2_keyboard() {
        let input = Input::new();
        key(&input, 0x38, true, true);
        key(&input, 0x10, false, true);
        key(&input, 0x10, false, false);
        key(&input, 0x38, true, false);
        assert_eq!(keys(&input), [0xE0, 0x38, 0x60, 0xE0, 0xE0, 0xB8]);
    }

    #[test]
    fn key_events_handle_alt_gr_with_control() {
        let input = Input::new();
        key(&input, 0x38, true, true);
        key(&input, 0x1D, false, true);
        key(&input, 0x10, false, true);
        key(&input, 0x10, false, false);
        key(&input, 0x1D, false, false);
        key(&input, 0x38, true, false);
        assert_eq!(
            keys(&input),
            [0xE0, 0x38, 0x1D, 0x9D, 0x60, 0x1D, 0xE0, 0x9D, 0xE0, 0xB8]
        );
    }

    #[test]
    fn key_queue_wraps_without_losing_event_bytes() {
        let input = Input::new();
        input.keys.head.store(usize::MAX - 1, Ordering::Relaxed);
        input.keys.tail.store(usize::MAX - 1, Ordering::Relaxed);
        key(&input, 0x1C, true, true);
        key(&input, 0x1E, false, true);
        key(&input, 0x1C, true, false);
        assert_eq!(keys(&input), [0xE0, 0x1C, 0x1E, 0xE0, 0x9C]);
    }

    #[test]
    fn a_key_which_does_not_fit_is_dropped_whole() {
        let input = Input::new();
        for _ in 0..KEY_CAPACITY - 1 {
            key(&input, 0x1E, false, true);
        }
        key(&input, 0x38, true, true);
        assert_eq!(input.lost_keys(), 1);
        assert_eq!(keys(&input), [0x1E; KEY_CAPACITY - 1]);
        // AltGr counts as held although its bytes are lost.
        key(&input, 0x10, false, true);
        assert_eq!(keys(&input), [0x60]);
    }

    #[test]
    fn alt_gr_with_control_is_dropped_whole() {
        let input = Input::new();
        scancodes(&input, &[0xE0, 0x38, 0x1D], Layout::German);
        for _ in 0..KEY_CAPACITY - 5 {
            scancodes(&input, &[0x39], Layout::German);
        }
        scancodes(&input, &[0x10], Layout::German);
        assert_eq!(input.lost_keys(), 1);
        assert_eq!(keys(&input).len(), KEY_CAPACITY - 2);
    }

    #[test]
    fn a_full_queue_can_split_a_scancode_from_its_prefix() {
        let input = Input::new();
        for _ in 0..KEY_CAPACITY - 1 {
            scancodes(&input, &[0x1E], Layout::German);
        }
        scancodes(&input, &[0xE0, 0x1C], Layout::German);
        assert_eq!(input.lost_keys(), 1);
        assert_eq!(keys(&input).last(), Some(&0xE0));
    }

    #[test]
    fn bounds_the_mouse_queue_and_counts_lost_events() {
        let input = Input::new();
        assert!(!input.has_mouse());
        for index in 0..MOUSE_CAPACITY {
            moved(&input, index as i16);
        }
        moved(&input, 0);
        assert_eq!(input.lost_mouse(), 1);
        assert!(input.has_mouse());
        for index in 0..MOUSE_CAPACITY {
            assert_eq!(unsafe { input.read_mouse() }.unwrap().dx, index as i16);
        }
        assert!(unsafe { input.read_mouse() }.is_none());
    }

    #[test]
    fn a_reset_empties_one_queue_and_releases_alt_gr() {
        let input = Input::new();
        scancodes(&input, &[0xE0, 0x38, 0xE0], Layout::German);
        moved(&input, 1);
        unsafe { input.reset_keys() };
        assert!(input.has_mouse());
        scancodes(&input, &[0x10], Layout::German);
        assert_eq!(keys(&input), [0x10]);
        unsafe { input.reset_mouse() };
        assert!(!input.has_mouse());
    }

    #[test]
    fn a_program_gets_a_mouse_event_as_ten_bytes() {
        let event = MouseEvent {
            dx: -2,
            dy: 0x0102,
            left: true,
            right: false,
            middle: true,
            overflow: false,
            wheel: -1,
        };
        assert_eq!(
            mouse_bytes(event),
            [0xFE, 0xFF, 0x02, 0x01, 1, 0, 1, 0, 0xFF, 0xFF]
        );
    }
}
