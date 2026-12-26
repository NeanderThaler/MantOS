use crate::drivers::port::inb;
use crate::drivers::{mouse, INPUT};

pub use mantos_core::keyboard_layout::{layout, layout_name, translate};

pub fn init() {
    // SAFETY: Interrupts are still off while the system starts.
    unsafe { INPUT.reset_keys() };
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
    // SAFETY: The callers run with interrupts off, so they are one producer.
    unsafe { INPUT.push_scancode(scancode, layout()) };
}

pub fn read() -> Option<u8> {
    // SAFETY: The shell's system call is the only consumer.
    unsafe { INPUT.read_key() }
}
