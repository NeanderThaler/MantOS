//! Microseconds since the start of the kernel, from the counter of the board, which
//! wraps after 71 minutes.

use core::ptr::addr_of_mut;

use mantos_core::time::Timer32;

use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::platform;

static mut CLOCK: Option<Timer32> = None;

/// # Safety
/// Call once, before threads run.
pub unsafe fn start() {
    CLOCK = Some(Timer32::new(platform::now()));
}

/// The timer interrupt calls this too, so that no wrap is missed.
pub fn now_us() -> u64 {
    let status = interrupt_save();
    let clock = unsafe { &mut *addr_of_mut!(CLOCK) };
    let result = clock.as_mut().map_or(0, |clock| clock.read(platform::now()));
    interrupt_restore(status);
    result
}
