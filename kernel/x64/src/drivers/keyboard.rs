use core::sync::atomic::{AtomicUsize, Ordering};

use crate::drivers::mouse;
use crate::drivers::port::inb;
use mantos_core::keyboard_layout::{alt_gr_code, Layout};

pub use mantos_core::keyboard_layout::{layout, layout_name, translate};

const QUEUE_CAPACITY: usize = 128;

struct AltGrState {
    extended: bool,
    alt_gr: bool,
    control: bool,
}

impl AltGrState {
    const fn new() -> Self {
        Self {
            extended: false,
            alt_gr: false,
            control: false,
        }
    }

    fn feed(&mut self, scancode: u8, layout: Layout) -> ([u8; 3], usize) {
        if scancode == 0xE0 {
            self.extended = true;
            return ([scancode, 0, 0], 1);
        }
        if self.extended {
            self.extended = false;
            match scancode {
                0x38 => self.alt_gr = true,
                0xB8 => self.alt_gr = false,
                _ => {}
            }
            return ([scancode, 0, 0], 1);
        }
        match scancode {
            0x1D => self.control = true,
            0x9D => self.control = false,
            _ => {}
        }
        if self.alt_gr {
            if let Some(code) = alt_gr_code(scancode & 0x7F, layout) {
                if scancode & 0x80 != 0 {
                    return ([code | 0x80, 0, 0], 1);
                }
                if self.control {
                    return ([0x9D, code, 0x1D], 3);
                }
                return ([code, 0, 0], 1);
            }
        }
        ([scancode, 0, 0], 1)
    }
}

// The interrupt handlers, which do not nest, are the only producers and `read` is the sole consumer.
static mut SCANCODES: [u8; QUEUE_CAPACITY] = [0; QUEUE_CAPACITY];
static mut ALT_GR_STATE: AltGrState = AltGrState::new();
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);

pub fn init() {
    TAIL.store(0, Ordering::Relaxed);
    HEAD.store(0, Ordering::Relaxed);
    unsafe {
        ALT_GR_STATE = AltGrState::new();
    }
}

const STATUS_PORT: u16 = 0x64;
const OUTPUT_FULL: u8 = 0x01;
const FROM_MOUSE: u8 = 0x20;

/// Takes what waits in the PS/2 controller, from keyboard and mouse. Their interrupt
/// handlers and the timer call this: on real hardware an interrupt can be missing,
/// and a byte that stays there stops the keyboard too.
pub fn drain_controller() -> bool {
    let mut any = false;
    for _ in 0..16 {
        let status = inb(STATUS_PORT);
        if status & OUTPUT_FULL == 0 {
            break;
        }
        let byte = inb(0x60);
        if status & FROM_MOUSE != 0 {
            mouse::process_byte(byte);
        } else {
            take(byte);
        }
        any = true;
    }
    any
}

/// Queues a scancode, from the PS/2 controller or a USB keyboard.
pub(crate) fn take(scancode: u8) {
    let state = unsafe { &mut *core::ptr::addr_of_mut!(ALT_GR_STATE) };
    let (bytes, len) = state.feed(scancode, layout());
    let head = HEAD.load(Ordering::Relaxed);
    let tail = TAIL.load(Ordering::Acquire);

    if head.wrapping_sub(tail) + len <= QUEUE_CAPACITY {
        for (offset, byte) in bytes.iter().take(len).enumerate() {
            unsafe {
                SCANCODES[(head + offset) % QUEUE_CAPACITY] = *byte;
            }
        }
        HEAD.store(head.wrapping_add(len), Ordering::Release);
    }
}

pub fn read() -> Option<u8> {
    let tail = TAIL.load(Ordering::Relaxed);
    let head = HEAD.load(Ordering::Acquire);

    if tail == head {
        return None;
    }

    let scancode = unsafe { SCANCODES[tail % QUEUE_CAPACITY] };
    TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(scancode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(bytes: &[u8], layout: Layout) -> ([u8; 21], usize) {
        let mut state = AltGrState::new();
        let mut output = [0; 21];
        let mut len = 0;
        for &byte in bytes {
            let (encoded, encoded_len) = state.feed(byte, layout);
            output[len..len + encoded_len].copy_from_slice(&encoded[..encoded_len]);
            len += encoded_len;
        }
        (output, len)
    }

    #[test]
    fn german_alt_gr_produces_private_codes() {
        let (output, len) = run(
            &[0xE0, 0x38, 0x10, 0x90, 0xE0, 0xB8, 0x10],
            Layout::German,
        );
        assert_eq!(&output[..len], &[0xE0, 0x38, 0x60, 0xE0, 0xE0, 0xB8, 0x10]);
    }

    #[test]
    fn alt_gr_with_control_synthesizes_control_release() {
        let (output, len) = run(&[0xE0, 0x38, 0x1D, 0x10], Layout::German);
        assert_eq!(&output[..len], &[0xE0, 0x38, 0x1D, 0x9D, 0x60, 0x1D]);
    }

    #[test]
    fn extended_keys_are_not_mapped_while_alt_gr_is_held() {
        let (output, len) = run(&[0xE0, 0x38, 0xE0, 0x1C], Layout::German);
        assert_eq!(&output[..len], &[0xE0, 0x38, 0xE0, 0x1C]);
    }

    #[test]
    fn english_alt_gr_input_is_unchanged() {
        let (output, len) = run(&[0xE0, 0x38, 0x10, 0x90, 0xE0, 0xB8, 0x10], Layout::English);
        assert_eq!(&output[..len], &[0xE0, 0x38, 0x10, 0x90, 0xE0, 0xB8, 0x10]);
    }
}
