use crate::drivers::port::{inb, outb};
use crate::drivers::{mouse, INPUT};

pub use mantos_core::keyboard_layout::{layout, layout_name, translate};

pub fn init() {
    // SAFETY: Interrupts are still off while the system starts.
    unsafe { INPUT.reset_keys() };
}

const DATA_PORT: u16 = 0x60;
const STATUS_PORT: u16 = 0x64;
const OUTPUT_FULL: u8 = 0x01;
const INPUT_FULL: u8 = 0x02;
const FROM_MOUSE: u8 = 0x20;
const RECEIVE_ERROR: u8 = 0xc0;
const ECHO: u8 = 0xee;
const POLL_LIMIT: usize = 100_000;

/// Ask the keyboard itself; a working controller does not imply one is attached.
pub fn detected() -> bool {
    let flags = crate::sched::interrupt_save();
    let detected = probe();
    crate::sched::interrupt_restore(flags);
    detected
}

fn probe() -> bool {
    if inb(STATUS_PORT) == 0xff {
        return false;
    }
    drain_controller();
    for _ in 0..POLL_LIMIT {
        let status = inb(STATUS_PORT);
        if status == 0xff {
            return false;
        }
        if status & INPUT_FULL == 0 {
            outb(DATA_PORT, ECHO);
            for _ in 0..POLL_LIMIT {
                let status = inb(STATUS_PORT);
                if status & OUTPUT_FULL == 0 {
                    core::hint::spin_loop();
                    continue;
                }
                let byte = inb(DATA_PORT);
                if status & RECEIVE_ERROR != 0 {
                    continue;
                }
                if status & FROM_MOUSE != 0 {
                    mouse::process_byte(byte);
                } else if byte == ECHO {
                    return true;
                } else {
                    take(byte);
                }
            }
            return false;
        }
        core::hint::spin_loop();
    }
    false
}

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
        let byte = inb(DATA_PORT);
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
