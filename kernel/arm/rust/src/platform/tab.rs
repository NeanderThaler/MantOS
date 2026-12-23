//! The Galaxy Tab S. The kernel needs these functions of its drivers. Define each
//! one in `src/tab` with `#[no_mangle]` and exactly this signature, for example
//! `#[no_mangle] pub extern "Rust" fn mantos_tab_now() -> u32`. Linking an image
//! fails while one is missing.
//!
//! The device registers of [`super::TAB`] are mapped at their physical addresses,
//! so the same addresses work before and after memory protection is on. The screen
//! memory and the log are not: get their current address from
//! [`super::window_address`].

use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering::SeqCst};

use crate::console::Console;
use crate::interrupts::{self, Fault, TICK_MICROS};
use crate::memory_map::MemoryMap;

unsafe extern "Rust" {
    /// Microseconds of a free running counter that wraps at 2^32. Must work from
    /// the first call of the entry, before anything else was initialized.
    safe fn mantos_tab_now() -> u32;
    /// Prepares the text output. Called once, before memory protection is on.
    fn mantos_tab_console_initialize();
    /// Writes text. Interrupts are disabled; it must not wait forever.
    safe fn mantos_tab_console_write(bytes: &[u8]);
    /// Sets up the GIC: all sources disabled, the CPU interface open for IRQ.
    /// Interrupts must arrive as IRQ, not as FIQ. Called once, with memory
    /// protection on and interrupts disabled.
    fn mantos_tab_interrupts_initialize();
    /// Starts a timer interrupt every `period_micros` and enables it in the GIC.
    fn mantos_tab_tick_start(period_micros: u32);
    /// Called for every IRQ: acknowledges it at the GIC, clears it at the timer
    /// and signals its end, then returns whether it was the tick. The tick must
    /// stay periodic by itself. Spurious interrupts return `false`.
    fn mantos_tab_tick_acknowledge() -> bool;
    /// Restarts the countdown of the watchdog, which then resets the tablet after
    /// at least 12 seconds.
    fn mantos_tab_watchdog_feed();
    /// Called first at entry, with memory protection off. Arms the watchdog.
    fn mantos_tab_report_start();
    /// Records the outcome, 0 or the number of the failed stage, and resets the
    /// tablet. May be called with interrupts disabled.
    fn mantos_tab_report_finish(stage: u32) -> !;
    /// Leaves a crash message on the screen for a while, then resets the tablet.
    safe fn mantos_tab_crash_reset() -> !;
}

pub fn now() -> u32 {
    mantos_tab_now()
}

/// # Safety
/// Call once.
pub unsafe fn console_initialize() {
    mantos_tab_console_initialize();
    // With a log to write into, a fault can report itself, even while memory
    // protection is switched on.
    interrupts::install_vectors();
}

/// Writes what stopped the kernel to the log and the screen, then resets.
fn crash(message: core::fmt::Arguments) -> ! {
    static CRASHING: AtomicBool = AtomicBool::new(false);
    // A fault while reporting one must not report again; the watchdog resets.
    if CRASHING.swap(true, SeqCst) {
        loop {}
    }
    let _ = writeln!(Console, "\nMANTOS crashed: {message}");
    mantos_tab_crash_reset()
}

pub fn kernel_fault(fault: &Fault) -> ! {
    let kind = match fault.kind {
        1 => "undefined instruction",
        2 => "system call by the kernel",
        3 => "instruction fetch failed",
        4 => "data access failed",
        _ => "fast interrupt",
    };
    let &Fault { instruction, status, address, thread, .. } = fault;
    crash(format_args!(
        "{kind} at {instruction:#010x}, address {address:#010x}, status {status:#x}, thread {thread}"
    ))
}

pub fn panic(info: &PanicInfo) -> ! {
    crash(format_args!("{info}"))
}

pub fn console_write(bytes: &[u8]) {
    mantos_tab_console_write(bytes);
}

/// # Safety
/// Nothing else may use the interrupt controller.
pub unsafe fn interrupts_initialize() {
    mantos_tab_interrupts_initialize();
}

/// # Safety
/// Nothing else may use the timer of the tick.
pub unsafe fn tick_start() {
    mantos_tab_tick_start(TICK_MICROS);
}

/// # Safety
/// Call only from the interrupt handler.
pub unsafe fn tick_acknowledge() -> bool {
    mantos_tab_tick_acknowledge()
}

/// # Safety
/// Nothing else may use the watchdog meanwhile.
pub unsafe fn feed_watchdog() {
    mantos_tab_watchdog_feed();
}

/// # Safety
/// Call once at entry.
pub unsafe fn report_start() {
    mantos_tab_report_start();
}

/// # Safety
/// Call once, after [`report_start`], when everything else is finished.
pub unsafe fn report_finish(stage: u32) -> ! {
    mantos_tab_report_finish(stage)
}

/// The tablet has no usable device tree, so there is nothing to check.
///
/// # Safety
/// None; the signature is that of the Pi.
pub unsafe fn check_boot(_: usize) -> bool {
    true
}

/// # Safety
/// None; the signature is that of the Pi.
pub unsafe fn memory_map(_: usize) -> Option<MemoryMap> {
    MemoryMap::fixed(&super::TAB)
}
