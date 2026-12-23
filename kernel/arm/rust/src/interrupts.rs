//! Exceptions, the interrupt controller and the timer tick of the BCM2835.

use core::arch::{asm, global_asm};
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use crate::{board, sched};

global_asm!(include_str!("interrupts.S"), options(raw));

pub const TICKS_PER_SECOND: u32 = 100;
const TICK_MICROS: u32 = 1_000_000 / TICKS_PER_SECOND;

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

pub(crate) const INTERRUPTS_DISABLED: u32 = 1 << 7;
const HIGH_VECTORS: u32 = 1 << 13;

/// Why and where the kernel stopped. `kind` is zero until then; 1 to 5 are an
/// undefined instruction, a system call by the kernel, a failed instruction fetch, a failed
/// data access and a fast interrupt.
#[repr(C)]
pub struct Fault {
    pub kind: u32,
    pub instruction: u32,
    pub status: u32,
    pub address: u32,
    pub thread: u32,
}

#[no_mangle]
pub static mut KERNEL_FAULT: Fault = Fault {
    kind: 0,
    instruction: 0,
    status: 0,
    address: 0,
    thread: 0,
};

/// Disables interrupts and returns whether they were enabled, for
/// [`interrupt_restore`].
pub fn interrupt_save() -> u32 {
    let status: u32;
    unsafe { asm!("mrs {}, cpsr", "cpsid i", out(reg) status, options(nostack)) };
    status
}

pub fn interrupt_restore(status: u32) {
    if status & INTERRUPTS_DISABLED == 0 {
        unsafe { asm!("cpsie i", options(nostack)) };
    }
}

pub fn enable_interrupts() {
    unsafe { asm!("cpsie i", options(nostack)) };
}

/// Lets waiting interrupts happen in the middle of a long operation. Another
/// thread may run meanwhile, or stop this one.
pub fn handle_pending() {
    let status = interrupt_save();
    unsafe { asm!("cpsie i", "nop", "cpsid i", options(nostack)) };
    interrupt_restore(status);
}

/// Sleeps until an interrupt is pending, even while interrupts are disabled.
pub fn wait_for_interrupt() {
    board::drain();
    unsafe { asm!("mcr p15, 0, {}, c7, c0, 4", in(reg) 0u32, options(nostack)) };
}

/// Installs the exception handlers and starts the tick. No interrupt arrives
/// before the first thread runs.
///
/// # Safety
/// Call once, in supervisor mode with interrupts disabled. Nothing else may use
/// interrupts or channel 3 of the system timer.
pub unsafe fn initialize() {
    extern "C" {
        static exception_vectors: u8;
    }
    let mut control: u32;
    asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack));
    control &= !HIGH_VECTORS;
    asm!(
        "mcr p15, 0, {control}, c1, c0, 0",
        "mcr p15, 0, {vectors}, c12, c0, 0",
        "mcr p15, 0, {zero}, c7, c5, 4", // use both from the next instruction on
        control = in(reg) control,
        vectors = in(reg) addr_of!(exception_vectors),
        zero = in(reg) 0u32,
        options(nostack),
    );

    board::drain();
    // The firmware may have left its own interrupts enabled.
    write_volatile(FIQ_CONTROL, 0);
    write_volatile(IRQ_DISABLE_1, u32::MAX);
    write_volatile(IRQ_DISABLE_2, u32::MAX);
    write_volatile(IRQ_DISABLE_BASIC, u32::MAX);
    start_timer();
    board::clock_init();
    board::drain();
}

/// The checks replace this function to simulate a dead timer.
#[no_mangle]
#[inline(never)]
unsafe extern "C" fn start_timer() {
    set_next_tick(board::now());
    write_volatile(IRQ_ENABLE_1, TIMER_CHANNEL);
}

/// Plans the tick after `previous`. A tick that is already over would only come
/// when the counter wraps after 71 minutes, so late ones start a new rhythm.
unsafe fn set_next_tick(previous: u32) {
    let mut next = previous.wrapping_add(TICK_MICROS);
    write_volatile(TIMER_STATUS, TIMER_CHANNEL);
    write_volatile(TIMER_COMPARE_3, next);
    while next.wrapping_sub(board::now()) as i32 <= 0 {
        next = board::now().wrapping_add(TICK_MICROS);
        write_volatile(TIMER_COMPARE_3, next);
    }
}

/// Runs with interrupts disabled on the stack of the interrupted thread, which
/// may have been in the middle of accessing another device.
#[no_mangle]
unsafe extern "C" fn kernel_interrupt() {
    board::drain();
    let tick = read_volatile(IRQ_PENDING_1) & TIMER_CHANNEL != 0;
    if tick {
        set_next_tick(read_volatile(TIMER_COMPARE_3));
        board::clock_tick();
    }
    board::drain();
    if tick {
        sched::on_timer_tick();
    }
}

/// The memory address that the last forbidden access used.
pub fn fault_address() -> u32 {
    let address: u32;
    unsafe { asm!("mrc p15, 0, {}, c6, c0, 0", out(reg) address, options(nostack)) };
    address
}

/// Whether the last forbidden access found nothing at its address.
fn nothing_there() -> bool {
    const TRANSLATION_OF_PAGE: u32 = 0b0111;
    let status: u32;
    unsafe { asm!("mrc p15, 0, {}, c5, c0, 0", out(reg) status, options(nostack)) };
    // Bit 10 belongs to the kind of fault as well.
    status & 0x40f == TRANSLATION_OF_PAGE
}

/// Returns if the program can repeat the instruction. Otherwise it ends.
#[no_mangle]
extern "C" fn program_data_abort(instruction: u32) {
    const DATA_ACCESS: u32 = 4;
    if !nothing_there() || !crate::process::grow_stack(fault_address()) {
        crate::process::process_fault(DATA_ACCESS, instruction);
    }
}

/// Records the fault and stops. The watchdog then resets the board.
#[no_mangle]
unsafe extern "C" fn kernel_fault(kind: u32, instruction: u32) -> ! {
    let status: u32;
    asm!("mrc p15, 0, {}, c5, c0, 0", out(reg) status, options(nostack));
    write_volatile(
        addr_of_mut!(KERNEL_FAULT),
        Fault {
            kind,
            instruction,
            status,
            address: fault_address(),
            thread: sched::current_slot() as u32,
        },
    );
    board::drain();
    loop {}
}