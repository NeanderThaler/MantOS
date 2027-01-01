//! x86-64 side of the shared scheduler: stacks, page tables, interrupts and the
//! switch itself. [`mantos_core::sched`] makes every decision, and
//! [`mantos_core::switching`] joins both for the threads.

use core::arch::asm;

use mantos_core::runtime::ThreadStart;
use mantos_core::sched::{Scheduler, FIRST_PROCESS_THREAD};
use mantos_core::switching::{self, Context, Hardware, Machine, ThreadEntry, Threads};

use crate::arch::x86_64::page_tables::KERNEL_PML4;
use crate::arch::x86_64::user::{self, UserStart};
use crate::process::{memory, physical, Pc};

pub const STACK_SIZE: u64 = 32768;
/// The lowest word of each stack. A thread that overwrites it used too much.
const STACK_GUARD: u64 = 0x5afe_57ac_5afe_57ac;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct FxState([u8; 512]);

impl FxState {
    const fn new() -> Self {
        let mut bytes = [0; 512];
        bytes[0] = 0x7f;
        bytes[1] = 0x03;
        // FXSAVE uses an 8-bit abridged tag word; one means an empty register.
        bytes[4] = 0xff;
        bytes[24] = 0x80;
        bytes[25] = 0x1f;
        bytes[28] = 0xbf;
        bytes[29] = 0xff;
        Self(bytes)
    }
}

#[cfg(not(test))]
static DEFAULT_FX_STATE: FxState = FxState::new();

/// What a thread needs while it does not run.
#[derive(Clone, Copy)]
pub struct Registers {
    rsp: u64,
    page_directory: u64,
    start: UserStart,
    fx: *mut FxState,
}

static mut SCHEDULER: Scheduler<Context<Registers>> = Scheduler::new();

pub fn init_fp() {
    let flags = interrupt_save();
    #[cfg(not(test))]
    unsafe {
        asm!("mov rax, cr4", "or rax, 0x200", "mov cr4, rax", out("rax") _, options(nostack));
        // Clear EM and TS without touching PE or the other CR0 bits.
        asm!("mov rax, cr0", "and rax, -13", "mov cr0, rax", out("rax") _, options(nostack));
        asm!("fxrstor [{}]", in(reg) core::ptr::addr_of!(DEFAULT_FX_STATE), options(nostack));
    }
    interrupt_restore(flags);
}

#[cfg(not(test))]
fn default_fx_state() -> FxState {
    DEFAULT_FX_STATE
}

fn save_fp(state: *mut FxState) {
    if state.is_null() {
        return;
    }
    #[cfg(not(test))]
    unsafe {
        asm!("fxsave [{}]", in(reg) state, options(nostack));
    }
    #[cfg(test)]
    let _ = state;
}

fn restore_fp(state: *const FxState) {
    if state.is_null() {
        return;
    }
    #[cfg(not(test))]
    unsafe {
        asm!("fxrstor [{}]", in(reg) state, options(nostack));
    }
    #[cfg(test)]
    let _ = state;
}

extern "C" {
    fn switch_context(old_rsp: *mut u64, new_rsp: u64);
    fn start_thread(new_rsp: u64) -> !;
    fn thread_trampoline();
    fn user_mode_trampoline();
}

#[cfg(not(test))]
pub fn interrupt_save() -> u64 {
    let flags: u64;
    unsafe {
        asm!("pushfq", "pop {}", "cli", out(reg) flags);
    }
    flags
}

#[cfg(test)]
pub fn interrupt_save() -> u64 {
    0
}

#[cfg(not(test))]
pub fn interrupt_restore(flags: u64) {
    if flags & (1 << 9) != 0 {
        unsafe { asm!("sti", options(nostack)) };
    }
}

#[cfg(test)]
pub fn interrupt_restore(_flags: u64) {}

/// Lets waiting interrupts happen in the middle of a long operation. Another
/// thread may run meanwhile, or stop this one.
pub fn handle_pending() {
    let flags = interrupt_save();
    #[cfg(not(test))]
    unsafe {
        asm!("sti", "nop", "cli", options(nostack))
    };
    interrupt_restore(flags);
}

/// Clears a stack and prepares it so that the first switch to it returns to
/// `trampoline`. `argument` lies on top. Returns the stack pointer to load.
unsafe fn prepare_stack(stack: u64, trampoline: unsafe extern "C" fn(), argument: u64) -> u64 {
    core::ptr::write_bytes(stack as *mut u8, 0, STACK_SIZE as usize);
    (stack as *mut u64).write(STACK_GUARD);
    let entry_rsp = stack + STACK_SIZE - 8;
    (entry_rsp as *mut u64).write(argument);
    ((entry_rsp - 8) as *mut u64).write(trampoline as *const () as usize as u64);
    entry_rsp - 56
}

unsafe fn activate_slot(index: usize, context: *const Context<Registers>) {
    let context = &*context;
    let user_slot = index >= FIRST_PROCESS_THREAD;
    let page_directory = if user_slot {
        user::set_kernel_stack_top(context.stack as u64 + STACK_SIZE);
        context.registers.page_directory
    } else {
        KERNEL_PML4
    };
    user::set_active(user_slot);
    user::set_fs_base(if user_slot { context.registers.start.thread_pointer } else { 0 });
    asm!("mov cr3, {}", in(reg) page_directory, options(nostack));
}

impl Hardware for Pc {
    fn interrupt_save() -> usize {
        interrupt_save() as usize
    }

    fn interrupt_restore(saved: usize) {
        interrupt_restore(saved as u64);
    }

    fn enable_interrupts() {
        crate::arch::x86_64::idt::enable_interrupts();
    }

    fn allocate_block(order: usize) -> Option<*mut u8> {
        physical::allocate_block(order)
    }

    fn free_block(block: *mut u8, order: usize) {
        physical::free_block(block, order);
    }
}

impl Machine for Pc {
    type Registers = Registers;
    const NO_REGISTERS: Registers = Registers {
        rsp: 0,
        page_directory: 0,
        start: UserStart::empty(),
        fx: core::ptr::null_mut(),
    };
    const STACK_BYTES: usize = STACK_SIZE as usize;
    const STACK_GUARD: usize = STACK_GUARD as usize;
    const USER_STACK_END: u64 = memory::USER_STACK_TOP;

    fn scheduler() -> *mut Scheduler<Context<Registers>> {
        core::ptr::addr_of_mut!(SCHEDULER)
    }

    fn interrupts_enabled(saved: usize) -> bool {
        saved & (1 << 9) != 0
    }

    unsafe fn prepare_kernel(registers: &mut Registers, stack: usize) {
        registers.rsp = prepare_stack(stack as u64, thread_trampoline, 0);
    }

    unsafe fn prepare_user(
        registers: &mut Registers,
        stack: usize,
        space: u64,
        start: ThreadStart,
    ) {
        registers.page_directory = space;
        registers.start = UserStart {
            entry: start.entry as u64,
            stack: start.stack_top as u64,
            argument: start.argument as u64,
            thread_pointer: start.thread_pointer as u64,
        };
        let start = core::ptr::addr_of!(registers.start) as u64;
        registers.rsp = prepare_stack(stack as u64, user_mode_trampoline, start);
    }

    fn init_thread_state(registers: &mut Registers) -> bool {
        #[cfg(not(test))]
        {
            let Some(block) = physical::allocate_block(0) else {
                return false;
            };
            let state = block.cast::<FxState>();
            unsafe { state.write(default_fx_state()) };
            registers.fx = state;
        }
        #[cfg(test)]
        {
            registers.fx = std::boxed::Box::into_raw(std::boxed::Box::new(FxState::new()));
        }
        true
    }

    fn free_thread_state(registers: &mut Registers) {
        #[cfg(not(test))]
        if !registers.fx.is_null() {
            physical::free_block(registers.fx.cast::<u8>(), 0);
            registers.fx = core::ptr::null_mut();
        }
        #[cfg(test)]
        if !registers.fx.is_null() {
            unsafe { drop(std::boxed::Box::from_raw(registers.fx)) };
            registers.fx = core::ptr::null_mut();
        }
    }

    unsafe fn switch(to: usize, from: *mut Context<Registers>, next: *mut Context<Registers>) {
        activate_slot(to, next);
        save_fp((*from).registers.fx);
        restore_fp((*next).registers.fx);
        let old_rsp = core::ptr::addr_of_mut!((*from).registers.rsp);
        let new_rsp = (*next).registers.rsp;
        switch_context(old_rsp, new_rsp);
    }

    unsafe fn begin(first: usize, next: *mut Context<Registers>) -> ! {
        activate_slot(first, next);
        restore_fp((*next).registers.fx);
        start_thread((*next).registers.rsp);
    }

    extern "C" fn idle() {
        loop {
            // An interrupt may have made a thread ready. `sti` takes effect after
            // `hlt`, so one that arrives after this check still ends the halt.
            let _ = interrupt_save();
            switching::schedule::<Pc>();
            unsafe { asm!("sti", "hlt", options(nostack)) };
        }
    }

    fn after_exit() -> ! {
        loop {
            unsafe { asm!("sti; hlt", options(nostack)) };
        }
    }

    fn account_tick(process: usize) {
        crate::process::account_tick(process);
    }
}

pub fn spawn(entry: ThreadEntry) -> usize {
    switching::spawn::<Pc>(entry)
}

#[cfg(qca_firmware)]
pub fn yield_now() {
    Pc::yield_now();
}

pub fn hold() {
    Pc::hold();
}

pub fn release() {
    Pc::release();
}

pub fn clear_hold() {
    Pc::clear_hold();
}

pub fn notify(kind: u32) {
    Pc::notify(kind);
}

pub fn wait_event_kind(ticks: u32, mask: u32) -> bool {
    Pc::wait_event_kind(ticks, mask)
}

/// How much of its kernel stack the running thread has used at most.
pub fn stack_used() -> usize {
    switching::stack_used::<Pc>()
}

pub fn on_timer_tick() {
    switching::on_timer_tick::<Pc>();
}

pub fn start() -> ! {
    unsafe { switching::start::<Pc>() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fx_state_is_aligned_and_has_the_architecture_defaults() {
        assert_eq!(core::mem::align_of::<FxState>(), 16);
        assert_eq!(core::mem::size_of::<FxState>(), 512);
        assert!(core::mem::size_of::<mantos_core::sched::Places<Context<Registers>>>()
            <= STACK_SIZE as usize);
        let state = FxState::new();
        assert_eq!(&state.0[..8], &[0x7f, 0x03, 0, 0, 0xff, 0, 0, 0]);
        assert_eq!(&state.0[24..32], &[0x80, 0x1f, 0, 0, 0xbf, 0xff, 0, 0]);
    }

    #[test]
    fn fx_allocation_is_initialized_and_released_once() {
        let mut registers = <Pc as Machine>::NO_REGISTERS;
        assert!(<Pc as Machine>::init_thread_state(&mut registers));
        assert!(!registers.fx.is_null());
        <Pc as Machine>::free_thread_state(&mut registers);
        assert!(registers.fx.is_null());
        <Pc as Machine>::free_thread_state(&mut registers);
    }
}

#[no_mangle]
extern "C" fn thread_main() {
    switching::run_entry::<Pc>();
}

#[no_mangle]
extern "C" fn scheduler_exit() -> ! {
    Pc::exit_thread()
}
