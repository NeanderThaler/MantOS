//! Exceptions and the timer tick. [`crate::platform`] has the interrupt
//! controller and timer of the board, [`crate::cpu`] the processor.

use core::arch::{asm, global_asm};
use core::ptr::{addr_of, addr_of_mut, write_volatile};

use crate::{cpu, platform, sched};

pub use crate::cpu::{fault_address, wait_for_interrupt};

global_asm!(include_str!("interrupts.S"), options(raw));

pub const TICKS_PER_SECOND: u32 = 100;
pub(crate) const TICK_MICROS: u32 = 1_000_000 / TICKS_PER_SECOND;

pub(crate) const INTERRUPTS_DISABLED: u32 = 1 << 7;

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
    unsafe { cpu::let_interrupts_happen() };
    interrupt_restore(status);
}

/// Installs the exception handlers and starts the tick. No interrupt arrives
/// before the first thread runs.
///
/// # Safety
/// Call once, in supervisor mode with interrupts disabled. Nothing else may use
/// interrupts or the timer of the tick.
pub unsafe fn initialize() {
    install_vectors();

    cpu::drain();
    platform::interrupts_initialize();
    start_timer();
    crate::clock::start();
    cpu::drain();
}

/// Handles the kernel's own faults from here on.
///
/// # Safety
/// As for [`initialize`].
pub(crate) unsafe fn install_vectors() {
    extern "C" {
        static exception_vectors: u8;
    }
    cpu::set_vectors(addr_of!(exception_vectors));
}

/// The checks replace this function to simulate a dead timer.
#[no_mangle]
#[inline(never)]
unsafe extern "C" fn start_timer() {
    platform::tick_start();
}

/// Runs with interrupts disabled on the stack of the interrupted thread, which
/// may have been in the middle of accessing another device.
#[no_mangle]
unsafe extern "C" fn kernel_interrupt() {
    cpu::drain();
    let tick = platform::tick_acknowledge();
    cpu::drain();
    if tick {
        crate::clock::now_us();
        sched::on_timer_tick();
    }
}

/// Whether the last forbidden access found nothing at its address.
fn nothing_there() -> bool {
    // The large stack crosses the 4 MiB of one table, so the next may be missing, too.
    const TRANSLATION_OF_SECTION: u32 = 0b0101;
    const TRANSLATION_OF_PAGE: u32 = 0b0111;
    // Bit 10 belongs to the kind of fault as well.
    matches!(cpu::fault_status() & 0x40f, TRANSLATION_OF_SECTION | TRANSLATION_OF_PAGE)
}

/// Returns if the program can repeat the instruction. Otherwise it ends.
#[no_mangle]
extern "C" fn program_data_abort(instruction: u32) {
    const DATA_ACCESS: u32 = 4;
    if !nothing_there() || !crate::process::grow_stack(fault_address()) {
        crate::process::process_fault(DATA_ACCESS, instruction);
    }
}

/// Records the fault and stops, as the board does it.
#[no_mangle]
unsafe extern "C" fn kernel_fault(kind: u32, instruction: u32) -> ! {
    let fault = Fault {
        kind,
        instruction,
        status: cpu::fault_status(),
        address: fault_address(),
        thread: sched::current_slot() as u32,
    };
    write_volatile(addr_of_mut!(KERNEL_FAULT), fault);
    cpu::drain();
    platform::kernel_fault(&*addr_of!(KERNEL_FAULT))
}
