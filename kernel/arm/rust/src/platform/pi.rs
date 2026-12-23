//! The Raspberry Pi: serial port, interrupt controller and system timer of the
//! BCM2835, and the report on the LEDs.

use core::panic::PanicInfo;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use crate::board::{self, drain};
use crate::interrupts::{Fault, TICK_MICROS};
use crate::memory::MEMORY_START;
use crate::memory_map::MemoryMap;
use crate::native_card::{native_log_feed_watchdog, Report};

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

// The firmware uses channels 0 and 2 of the system timer.
const TIMER_CHANNEL: u32 = 1 << 3;
const TIMER_STATUS: *mut u32 = 0x2000_3000 as *mut u32;
const TIMER_COMPARE_3: *mut u32 = 0x2000_3018 as *mut u32;

const IRQ_PENDING_1: *const u32 = 0x2000_b204 as *const u32;
const FIQ_CONTROL: *mut u32 = 0x2000_b20c as *mut u32;
const IRQ_ENABLE_1: *mut u32 = 0x2000_b210 as *mut u32;
const IRQ_DISABLE_1: *mut u32 = 0x2000_b21c as *mut u32;
const IRQ_DISABLE_2: *mut u32 = 0x2000_b220 as *mut u32;
const IRQ_DISABLE_BASIC: *mut u32 = 0x2000_b224 as *mut u32;

static mut REPORT: Option<Report> = None;

/// A free running counter of microseconds.
pub fn now() -> u32 {
    board::now()
}

/// Sets 115200 baud, assuming the 48 MHz clock of current firmware.
///
/// # Safety
/// Nothing else may use the serial port.
pub unsafe fn console_initialize() {
    drain();
    write_volatile(CONTROL, 0);
    write_volatile(BAUD_INTEGER, 26);
    write_volatile(BAUD_FRACTION, 3);
    write_volatile(LINE_CONTROL, 0x70); // 8 bits, with buffer
    write_volatile(CONTROL, 0x101); // transmit only
    drain();
}

/// Drops characters rather than wait forever for a port that does not send.
/// Interrupts must be disabled.
pub fn console_write(bytes: &[u8]) {
    drain();
    for &byte in bytes {
        let start = now();
        unsafe {
            while read_volatile(FLAGS) & TRANSMIT_FULL != 0 {
                if now().wrapping_sub(start) > TIMEOUT_MICROS {
                    break;
                }
            }
            write_volatile(DATA, byte.into());
        }
    }
    drain();
}

/// Disables all interrupts that the firmware may have left enabled.
///
/// # Safety
/// Nothing else may use the interrupt controller.
pub unsafe fn interrupts_initialize() {
    write_volatile(FIQ_CONTROL, 0);
    write_volatile(IRQ_DISABLE_1, u32::MAX);
    write_volatile(IRQ_DISABLE_2, u32::MAX);
    write_volatile(IRQ_DISABLE_BASIC, u32::MAX);
}

/// Starts the tick.
///
/// # Safety
/// Nothing else may use channel 3 of the system timer.
pub unsafe fn tick_start() {
    set_next_tick(now());
    write_volatile(IRQ_ENABLE_1, TIMER_CHANNEL);
}

/// Whether the tick caused the interrupt. Then plans the next one.
///
/// # Safety
/// Call only from the interrupt handler.
pub unsafe fn tick_acknowledge() -> bool {
    let tick = read_volatile(IRQ_PENDING_1) & TIMER_CHANNEL != 0;
    if tick {
        set_next_tick(read_volatile(TIMER_COMPARE_3));
    }
    tick
}

/// Plans the tick after `previous`. A tick that is already over would only come
/// when the counter wraps after 71 minutes, so late ones start a new rhythm.
unsafe fn set_next_tick(previous: u32) {
    let mut next = previous.wrapping_add(TICK_MICROS);
    write_volatile(TIMER_STATUS, TIMER_CHANNEL);
    write_volatile(TIMER_COMPARE_3, next);
    while next.wrapping_sub(now()) as i32 <= 0 {
        next = now().wrapping_add(TICK_MICROS);
        write_volatile(TIMER_COMPARE_3, next);
    }
}

/// Restarts the countdown to the reset.
///
/// # Safety
/// Nothing else may use the watchdog meanwhile.
pub unsafe fn feed_watchdog() {
    native_log_feed_watchdog();
}

/// # Safety
/// Call once at entry.
pub unsafe fn report_start() {
    *addr_of_mut!(REPORT) = Some(Report::start());
}

/// Shows the outcome, 0 or the number of the failed stage, and resets the board.
///
/// # Safety
/// Call once, after [`report_start`], when everything else is finished.
pub unsafe fn report_finish(stage: u32) -> ! {
    (*addr_of_mut!(REPORT)).take().unwrap().finish(stage)
}

/// Stops after a fault of the kernel, whose record is in `KERNEL_FAULT`. The
/// watchdog then resets the board.
pub fn kernel_fault(_: &Fault) -> ! {
    loop {}
}

/// Stops after a panic of the kernel. The watchdog then resets the board.
pub fn panic(_: &PanicInfo) -> ! {
    loop {}
}

/// Whether the firmware leaves the memory of the kernel and programs alone.
///
/// # Safety
/// As for [`board::check_tree_with_image_end`].
pub unsafe fn check_boot(tree: usize) -> bool {
    board::check_tree_with_image_end(tree, MEMORY_START as u64).is_ok()
}

/// # Safety
/// [`check_boot`] must have accepted the tree.
pub unsafe fn memory_map(tree: usize) -> Option<MemoryMap> {
    MemoryMap::read(board::device_tree(tree), tree as u64)
}
