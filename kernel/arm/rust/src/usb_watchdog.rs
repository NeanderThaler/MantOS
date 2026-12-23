//! Tells the main thread whether the USB thread still works. Without it nobody can
//! reach the board, so the watchdog must end the run.

use core::sync::atomic::{AtomicU32, Ordering};

static STEPS: AtomicU32 = AtomicU32::new(0);

/// The USB thread has finished a round, a packet or a pause.
pub fn progress() {
    STEPS.fetch_add(1, Ordering::Relaxed);
}

/// Whether there was progress since the last call.
pub fn has_progressed() -> bool {
    STEPS.swap(0, Ordering::Relaxed) != 0
}
