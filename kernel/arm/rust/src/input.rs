//! The keyboard and mouse queues of the ARM kernel, filled from key and mouse events.
//!
//! The USB polling context is the sole producer; syscall consumers run with
//! interrupts disabled. Atomics are 32-bit on ARMv6 and do not require a
//! 64-bit atomic instruction.

use mantos_core::hid::MouseEvent;
use mantos_core::input::Input;
use mantos_core::keyboard_layout::layout;

use crate::hid::InputEvent;

static INPUT: Input = Input::new();

pub fn push(event: InputEvent) {
    // SAFETY: There is one producer, see above.
    unsafe {
        match event {
            InputEvent::Key(event) => INPUT.push_key(event, layout()),
            InputEvent::Mouse(event) => INPUT.push_mouse(event),
        }
    }
    #[cfg(target_arch = "arm")]
    crate::sched::notify(mantos_core::sched::EVENT_KEY);
}

pub fn read_key() -> Option<u8> {
    // SAFETY: There is one consumer at a time, see above.
    unsafe { INPUT.read_key() }
}

pub fn has_mouse() -> bool {
    INPUT.has_mouse()
}

pub fn read_mouse() -> Option<MouseEvent> {
    // SAFETY: There is one consumer at a time, see above.
    unsafe { INPUT.read_mouse() }
}

/// Empties the queues between tests.
#[cfg(test)]
pub(crate) fn reset() {
    // SAFETY: Only tests call it, and they hold the test lock.
    unsafe {
        INPUT.reset_keys();
        INPUT.reset_mouse();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    /// The queues exist once: one test at a time uses them.
    pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}
