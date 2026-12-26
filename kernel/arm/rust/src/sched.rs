//! ARM side of the shared scheduler: stacks, blocking interrupts and the switch
//! itself. [`mantos_core::sched`] makes every decision, and
//! [`mantos_core::switching`] joins both for the threads.

use core::ptr::addr_of_mut;

use mantos_core::runtime::ThreadStart;
use mantos_core::sched::{Scheduler, FIRST_PROCESS_THREAD};
use mantos_core::switching::{self, Context, Hardware, Machine, ThreadEntry, Threads};

use crate::interrupts::{interrupt_restore, interrupt_save, wait_for_interrupt};
use crate::target::Pi;
use crate::{memory, process};

pub use mantos_core::sched::State;
pub use mantos_core::switching::SPAWN_ERROR;

pub const STACK_SIZE: usize = 32768;
/// `switch_context` keeps the user stack pointer and return address, r4 to r12
/// and its own return address on the stack.
const SAVED_WORDS: usize = 12;
const USER_STACK: usize = 0;
const R4: usize = 2;
const ARGUMENT: usize = 3;
const THREAD_POINTER: usize = 4;
/// The lowest word of each stack. A thread that overwrites it used too much.
const STACK_GUARD: usize = 0x5afe_57ac;

/// What a thread needs while it does not run.
#[derive(Clone, Copy)]
pub struct Registers {
    sp: usize,
    /// Address space, as [`memory`] describes it.
    space: usize,
    thread_pointer: usize,
}

static mut SCHEDULER: Scheduler<Context<Registers>> = Scheduler::new();

extern "C" {
    fn switch_context(old_sp: *mut usize, new_sp: usize);
    fn start_thread(new_sp: usize) -> !;
    fn thread_trampoline();
    fn program_trampoline();
}

/// Prepares a stack so that the first switch to it returns to a trampoline.
unsafe fn prepare_stack(stack: usize, trampoline: unsafe extern "C" fn()) -> *mut usize {
    (stack as *mut u8).write_bytes(0, STACK_SIZE);
    (stack as *mut usize).write(STACK_GUARD);
    let sp = ((stack + STACK_SIZE) as *mut usize).sub(SAVED_WORDS);
    sp.add(SAVED_WORDS - 1).write(trampoline as *const () as usize);
    sp
}

#[cfg(target_arch = "arm")]
fn set_thread_pointer(pointer: usize) {
    unsafe {
        core::arch::asm!("mcr p15, 0, {}, c13, c0, 3", in(reg) pointer, options(nostack));
    }
}

#[cfg(not(target_arch = "arm"))]
fn set_thread_pointer(_pointer: usize) {}

impl Hardware for Pi {
    fn interrupt_save() -> usize {
        interrupt_save() as usize
    }

    fn interrupt_restore(saved: usize) {
        interrupt_restore(saved as u32);
    }

    fn enable_interrupts() {
        crate::interrupts::enable_interrupts();
    }

    fn allocate_block(order: usize) -> Option<*mut u8> {
        memory::allocate_block(order)
    }

    fn free_block(block: *mut u8, order: usize) {
        memory::free_block(block, order);
    }
}

impl Machine for Pi {
    type Registers = Registers;
    const NO_REGISTERS: Registers = Registers { sp: 0, space: 0, thread_pointer: 0 };
    const STACK_BYTES: usize = STACK_SIZE;
    const STACK_GUARD: usize = STACK_GUARD;
    const USER_STACK_END: u64 = memory::STACK_END as u64;

    fn scheduler() -> *mut Scheduler<Context<Registers>> {
        addr_of_mut!(SCHEDULER)
    }

    fn interrupts_enabled(saved: usize) -> bool {
        saved as u32 & crate::interrupts::INTERRUPTS_DISABLED == 0
    }

    unsafe fn prepare_kernel(registers: &mut Registers, stack: usize) {
        registers.sp = prepare_stack(stack, thread_trampoline) as usize;
        registers.space = memory::kernel_space();
    }

    unsafe fn prepare_user(
        registers: &mut Registers,
        stack: usize,
        space: u64,
        start: ThreadStart,
    ) {
        let sp = prepare_stack(stack, program_trampoline);
        sp.add(USER_STACK).write(start.stack_top);
        sp.add(R4).write(start.entry);
        sp.add(ARGUMENT).write(start.argument);
        sp.add(THREAD_POINTER).write(start.thread_pointer);
        *registers = Registers {
            sp: sp as usize,
            space: space as usize,
            thread_pointer: start.thread_pointer,
        };
    }

    unsafe fn switch(to: usize, from: *mut Context<Registers>, next: *mut Context<Registers>) {
        memory::activate((*next).registers.space);
        set_thread_pointer(if to >= FIRST_PROCESS_THREAD {
            (*next).registers.thread_pointer
        } else {
            0
        });
        let old_sp = addr_of_mut!((*from).registers.sp);
        let new_sp = (*next).registers.sp;
        switch_context(old_sp, new_sp);
    }

    /// The first thread is one of the kernel, in the address space which is active.
    unsafe fn begin(_first: usize, next: *mut Context<Registers>) -> ! {
        start_thread((*next).registers.sp)
    }

    extern "C" fn idle() {
        loop {
            // An interrupt may have made a thread ready. One that arrives after this
            // check still ends the wait, and is handled once they are enabled.
            let status = interrupt_save();
            switching::schedule::<Pi>();
            wait_for_interrupt();
            interrupt_restore(status);
        }
    }

    fn after_exit() -> ! {
        unreachable!("an ended thread ran again")
    }

    fn account_tick(process: usize) {
        process::account_tick(process);
    }
}

pub fn spawn(entry: ThreadEntry) -> usize {
    switching::spawn::<Pi>(entry)
}

pub fn yield_now() {
    Pi::yield_now();
}

pub fn hold() {
    Pi::hold();
}

pub fn release() {
    Pi::release();
}

pub fn clear_hold() {
    Pi::clear_hold();
}

/// Whether the current thread is in a no-switch section.
pub fn is_held() -> bool {
    switching::is_held::<Pi>()
}

pub fn block_current() {
    Pi::block_current();
}

pub fn wake(thread: usize) {
    Pi::wake(thread);
}

pub fn notify(kind: u32) {
    Pi::notify(kind);
}

pub fn return_event(mask: u32) {
    Pi::return_event(mask);
}

pub fn wait_event(ticks: u32) -> bool {
    Pi::wait_event(ticks)
}

pub fn wait_event_kind(ticks: u32, mask: u32) -> bool {
    Pi::wait_event_kind(ticks, mask)
}

/// The state of a thread. Kernel threads come before those of processes.
pub fn state(thread: usize) -> State {
    switching::state::<Pi>(thread)
}

pub fn current_slot() -> usize {
    Pi::current_thread()
}

pub fn cpu_stats() -> (u64, u64) {
    Pi::cpu_stats()
}

pub(crate) fn on_timer_tick() {
    switching::on_timer_tick::<Pi>();
}

/// Runs the threads spawned so far.
///
/// # Safety
/// Call once, after [`memory::initialize`] and [`crate::interrupts::initialize`].
pub unsafe fn start() -> ! {
    switching::start::<Pi>()
}

#[no_mangle]
extern "C" fn thread_main() {
    switching::run_entry::<Pi>();
}

#[no_mangle]
extern "C" fn scheduler_exit() -> ! {
    Pi::exit_thread()
}
