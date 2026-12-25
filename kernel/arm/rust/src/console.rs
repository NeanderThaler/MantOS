//! Text output of the kernel and of programs, on the console of the board.
//!
//! The Pi writes to its serial port and leaves the pins as the firmware set them,
//! so the text may stay invisible on a board. The start of it is also kept in
//! memory, where a self-test can read it.

use core::fmt;
use core::ptr::{addr_of, addr_of_mut};

use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::platform;
use mantos_core::text_log;

const KEPT: usize = 2048;
static mut TEXT: [u8; KEPT] = [0; KEPT];
static mut LENGTH: usize = 0;

/// # Safety
/// Nothing else may use the console of the board.
pub unsafe fn initialize() {
    platform::console_initialize();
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
    }
    platform::console_write(bytes);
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

    /// Reads the USB keyboard, or on the tablet the on-screen keyboard, only for
    /// the process that owns the display.
    fn read_key() -> Option<u8> {
        crate::screen::input_allowed(crate::process::current_id())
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
