//! Text output of the kernel and of programs, on the console of the board.
//!
//! The Pi writes to its serial port and leaves the pins as the firmware set them,
//! so the text may stay invisible on a board. The start of it is also kept in
//! memory, where a self-test can read it.

use core::fmt;
use core::ptr::{addr_of, addr_of_mut};

use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::platform;

const KEPT: usize = 2048;
static mut TEXT: [u8; KEPT] = [0; KEPT];
static mut LENGTH: usize = 0;

/// # Safety
/// Nothing else may use the console of the board.
pub unsafe fn initialize() {
    platform::console_initialize();
}

/// Drops characters rather than wait forever for a port that does not send.
pub fn write(bytes: &[u8]) {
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
        Self::write_text(text);
    }

    /// Reads the USB keyboard, or on the tablet the on-screen keyboard.
    fn read_key() -> Option<u8> {
        // There it belongs to the shell; `status` must not take its keys.
        #[cfg(feature = "tab")]
        if !crate::screen::has_focus(crate::sched::current_id()) {
            return None;
        }
        crate::input::read_key()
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
