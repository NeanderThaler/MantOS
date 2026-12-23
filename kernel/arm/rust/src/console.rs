//! Text output of the kernel and of programs, on the serial port of the BCM2835.
//!
//! Pins are left as the firmware set them, so the text may stay invisible on a
//! board. The start of it is also kept in memory, where a self-test can read it.

use core::fmt;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use crate::board::{drain, now};
use crate::interrupts::{interrupt_restore, interrupt_save};
use mantos_core::text_log;

const UART: usize = 0x2020_1000;
const DATA: *mut u32 = UART as *mut u32;
const FLAGS: *const u32 = (UART + 0x18) as *const u32;
const BAUD_INTEGER: *mut u32 = (UART + 0x24) as *mut u32;
const BAUD_FRACTION: *mut u32 = (UART + 0x28) as *mut u32;
const LINE_CONTROL: *mut u32 = (UART + 0x2c) as *mut u32;
const CONTROL: *mut u32 = (UART + 0x30) as *mut u32;
const TRANSMIT_FULL: u32 = 1 << 5;
/// One character takes 87 microseconds.
const TIMEOUT_MICROS: u32 = 1000;

const KEPT: usize = 2048;
static mut TEXT: [u8; KEPT] = [0; KEPT];
static mut LENGTH: usize = 0;

/// Sets 115200 baud, assuming the 48 MHz clock of current firmware.
///
/// # Safety
/// Nothing else may use the serial port.
pub unsafe fn initialize() {
    drain();
    write_volatile(CONTROL, 0);
    write_volatile(BAUD_INTEGER, 26);
    write_volatile(BAUD_FRACTION, 3);
    write_volatile(LINE_CONTROL, 0x70); // 8 bits, with buffer
    write_volatile(CONTROL, 0x101); // transmit only
    drain();
}

fn record(bytes: &[u8]) {
    if let Ok(text) = core::str::from_utf8(bytes) {
        let ticks = crate::sched::cpu_stats().0;
        let status = interrupt_save();
        text_log::write(text, ticks);
        interrupt_restore(status);
    }
}

fn write_unlogged(bytes: &[u8]) {
    let status = interrupt_save();
    unsafe {
        let free = &mut (&mut *addr_of_mut!(TEXT))[LENGTH..];
        let kept = bytes.len().min(free.len());
        free[..kept].copy_from_slice(&bytes[..kept]);
        LENGTH += kept;

        drain();
        for &byte in bytes {
            let start = now();
            while read_volatile(FLAGS) & TRANSMIT_FULL != 0 {
                if now().wrapping_sub(start) > TIMEOUT_MICROS {
                    break;
                }
            }
            write_volatile(DATA, byte.into());
        }
        drain();
    }
    interrupt_restore(status);
}

/// Drops characters rather than wait forever for a port that does not send.
pub fn write(bytes: &[u8]) {
    record(bytes);
    write_unlogged(bytes);
}

/// The first text since the last call of [`forget`].
pub fn text() -> &'static [u8] {
    unsafe { &(&*addr_of!(TEXT))[..LENGTH] }
}

pub fn forget() {
    unsafe { LENGTH = 0 };
}

pub struct Console;

impl mantos_core::console::Console for Console {
    fn write_byte(byte: u8) {
        write(&[byte]);
    }

    fn write_text(text: &str) {
        write(text.as_bytes());
    }

    fn write_character(character: char) {
        write(character.encode_utf8(&mut [0; 4]).as_bytes());
    }

    fn write_screen(text: &str) {
        write_unlogged(text.as_bytes());
    }

    /// Reads the USB keyboard only for the process that owns the display.
    fn read_key() -> Option<u8> {
        crate::screen::input_allowed(crate::sched::current_id())
            .then(crate::input::read_key)
            .flatten()
    }

    fn clear() {}

    fn set_cursor(_: usize, _: usize) -> bool {
        false
    }
}

impl fmt::Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write(text.as_bytes());
        Ok(())
    }
}
