use core::sync::atomic::{AtomicUsize, Ordering};

use crate::drivers::port::inb;

pub use super::keyboard_layout::{layout, layout_name, set_layout_from_config, translate};

const QUEUE_CAPACITY: usize = 128;

// The IRQ handler is the sole producer and `read` is the sole consumer.
static mut SCANCODES: [u8; QUEUE_CAPACITY] = [0; QUEUE_CAPACITY];
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);

pub fn init() {
    TAIL.store(0, Ordering::Relaxed);
    HEAD.store(0, Ordering::Relaxed);
}

pub fn on_irq() {
    let scancode = inb(0x60);
    let head = HEAD.load(Ordering::Relaxed);
    let tail = TAIL.load(Ordering::Acquire);

    if head.wrapping_sub(tail) < QUEUE_CAPACITY {
        unsafe {
            SCANCODES[head % QUEUE_CAPACITY] = scancode;
        }
        HEAD.store(head.wrapping_add(1), Ordering::Release);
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
