//! x86-64 side of the shared scheduler: stacks, page tables, interrupts and the
//! switch itself. [`mantos_core::sched`] makes every decision.

use core::arch::asm;

use mantos_core::sched::{Scheduler, Switch, Wait};

use crate::arch::x86_64::user::{self, UserStart};
use crate::process::ProcessState;

pub use mantos_core::sched::{
    FIRST_PROCESS_THREAD as USER_SLOT_BASE, IDLE_THREAD as IDLE_INDEX, MAX_THREADS,
};
use mantos_core::sched::MAX_PROCESSES as USER_SLOT_COUNT;

pub const SPAWN_ERROR: usize = MAX_THREADS;
pub const STACK_SIZE: u64 = 16384;
pub const KERNEL_STACK_BASE: u64 = 0x500000;
const KERNEL_PAGE_DIRECTORY: u64 = 0x70000;

pub type ThreadEntry = extern "C" fn();

/// What a thread needs while it does not run.
#[derive(Clone, Copy)]
struct Context {
    rsp: u64,
    entry: ThreadEntry,
    page_directory: u64,
    kernel_stack_top: u64,
    start: UserStart,
}

extern "C" fn empty_entry() {}

impl Context {
    const EMPTY: Self = Self {
        rsp: 0,
        entry: empty_entry,
        page_directory: 0,
        kernel_stack_top: 0,
        start: UserStart::empty(),
    };
}

static mut SCHEDULER: Scheduler<Context> = Scheduler::new(Context::EMPTY);

extern "C" {
    fn switch_context(old_rsp: *mut u64, new_rsp: u64);
    fn start_thread(new_rsp: u64) -> !;
    fn thread_trampoline();
    fn user_mode_trampoline();
}

/// Call this with interrupts disabled and do not keep the reference across a
/// switch: other threads use the scheduler meanwhile.
fn scheduler() -> &'static mut Scheduler<Context> {
    unsafe { &mut *core::ptr::addr_of_mut!(SCHEDULER) }
}

/// Runs a short scheduler operation with interrupts disabled.
fn locked<T>(operation: impl FnOnce(&mut Scheduler<Context>) -> T) -> T {
    let flags = interrupt_save();
    let result = operation(scheduler());
    interrupt_restore(flags);
    result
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

fn is_user_slot(index: usize) -> bool {
    (USER_SLOT_BASE..USER_SLOT_BASE + USER_SLOT_COUNT).contains(&index)
}

pub fn kernel_stack_top(index: usize) -> u64 {
    (KERNEL_STACK_BASE + index as u64 * STACK_SIZE + STACK_SIZE) & !0xf
}

/// Clears a stack and prepares it so that the first switch to it returns to
/// `trampoline`. `argument` lies on top. Returns the stack pointer to load.
unsafe fn prepare_stack(stack_top: u64, trampoline: unsafe extern "C" fn(), argument: u64) -> u64 {
    core::ptr::write_bytes((stack_top - STACK_SIZE) as *mut u8, 0, STACK_SIZE as usize);
    let entry_rsp = stack_top - 8;
    (entry_rsp as *mut u64).write(argument);
    ((entry_rsp - 8) as *mut u64).write(trampoline as *const () as usize as u64);
    entry_rsp - 56
}

unsafe fn initialize_kernel_slot(index: usize, entry: ThreadEntry, id: u32) {
    let rsp = prepare_stack(kernel_stack_top(index), thread_trampoline, 0);
    *scheduler().context(index) = Context {
        rsp,
        entry,
        ..Context::EMPTY
    };
    scheduler().make_ready(index, id);
}

extern "C" fn idle_entry() {
    loop {
        // An interrupt may have made a thread ready. `sti` takes effect after
        // `hlt`, so one that arrives after this check still ends the halt.
        let _ = interrupt_save();
        schedule();
        unsafe { asm!("sti", "hlt", options(nostack)) };
    }
}

pub fn spawn(entry: ThreadEntry) -> usize {
    let flags = interrupt_save();
    let slot = scheduler().free_kernel_thread();
    if let Some(index) = slot {
        let id = scheduler().allocate_id();
        unsafe { initialize_kernel_slot(index, entry, id) };
    }
    interrupt_restore(flags);
    slot.unwrap_or(SPAWN_ERROR)
}

pub fn spawn_user(
    process_index: usize,
    pid: u32,
    entry: u64,
    stack: u64,
    page_directory: u64,
    kernel_stack_top: u64,
) -> Result<usize, usize> {
    if process_index >= USER_SLOT_COUNT {
        return Err(SPAWN_ERROR);
    }
    let slot = USER_SLOT_BASE + process_index;
    let flags = interrupt_save();
    if scheduler().state(slot) != ProcessState::Empty {
        interrupt_restore(flags);
        return Err(slot);
    }
    let context = scheduler().context(slot);
    *context = Context {
        rsp: 0,
        entry: empty_entry,
        page_directory,
        kernel_stack_top,
        start: UserStart { entry, stack },
    };
    let start = core::ptr::addr_of!(context.start) as u64;
    context.rsp = unsafe { prepare_stack(kernel_stack_top, user_mode_trampoline, start) };
    scheduler().make_ready(slot, pid);
    scheduler().notify();
    interrupt_restore(flags);
    Ok(slot)
}

pub fn process_state(process_index: usize) -> ProcessState {
    if process_index >= USER_SLOT_COUNT {
        return ProcessState::Empty;
    }
    locked(|scheduler| scheduler.state(USER_SLOT_BASE + process_index))
}

pub fn reap_user(process_index: usize) {
    if process_index < USER_SLOT_COUNT {
        locked(|scheduler| scheduler.release(USER_SLOT_BASE + process_index, Context::EMPTY));
    }
}

pub fn kill_user(process_index: usize) {
    if process_index < USER_SLOT_COUNT {
        locked(|scheduler| scheduler.end(USER_SLOT_BASE + process_index));
    }
}

pub fn current_process() -> Option<usize> {
    locked(|scheduler| scheduler.current_process())
}

pub fn current_slot() -> usize {
    locked(|scheduler| scheduler.current())
}

pub fn current_id() -> u32 {
    locked(|scheduler| scheduler.current_id())
}

/// All timer ticks and those spent idle.
pub fn cpu_stats() -> (u64, u64) {
    locked(|scheduler| scheduler.ticks())
}

unsafe fn activate_slot(index: usize) {
    let user_slot = is_user_slot(index);
    let context = scheduler().context(index);
    let page_directory = if user_slot {
        user::set_kernel_stack_top(context.kernel_stack_top);
        context.page_directory
    } else {
        KERNEL_PAGE_DIRECTORY
    };
    user::set_active(user_slot);
    asm!("mov cr3, {}", in(reg) page_directory, options(nostack));
}

/// Lets the next thread run. Interrupts must be disabled.
fn schedule() {
    let Some(Switch { from, to }) = scheduler().switch() else {
        return;
    };
    unsafe {
        activate_slot(to);
        let old_rsp = core::ptr::addr_of_mut!(scheduler().context(from).rsp);
        let new_rsp = scheduler().context(to).rsp;
        switch_context(old_rsp, new_rsp);
    }
}

pub fn yield_now() {
    let flags = interrupt_save();
    schedule();
    interrupt_restore(flags);
}

pub fn block_current() {
    let flags = interrupt_save();
    scheduler().block_current();
    schedule();
    interrupt_restore(flags);
}

pub fn wake(index: usize) {
    locked(|scheduler| scheduler.wake(index));
}

/// Tells every thread that something may have changed: input, output, network
/// traffic, or the start or end of a process. Threads look for themselves.
pub fn notify() {
    locked(|scheduler| scheduler.notify());
}

/// Sleeps until an event or for a number of ticks. Returns at once if there
/// was an event since the last call, so that none is missed between looking
/// for work and waiting. Returns `false` if the time ran out.
pub fn wait_event(ticks: u32) -> bool {
    let flags = interrupt_save();
    if scheduler().wait_event(ticks) == Wait::Reschedule {
        schedule();
    }
    let happened = scheduler().take_event();
    interrupt_restore(flags);
    happened
}

/// Hands an event back that a kernel function used up while waiting for
/// something else on behalf of the current process.
pub fn return_event() {
    locked(|scheduler| scheduler.return_event());
}

/// Runs in the timer interrupt, with interrupts disabled.
pub fn on_timer_tick() {
    if let Some(process) = scheduler().tick() {
        crate::process::account_tick(process);
    }
    schedule();
}

pub fn start() -> ! {
    let _ = interrupt_save();
    unsafe {
        initialize_kernel_slot(IDLE_INDEX, idle_entry, 0);
        let first = scheduler().start();
        activate_slot(first);
        start_thread(scheduler().context(first).rsp);
    }
}

pub fn exit_current() -> ! {
    let _ = interrupt_save();
    let current = scheduler().current();
    scheduler().end(current);
    schedule();
    loop {
        unsafe { asm!("sti; hlt", options(nomem, nostack)) };
    }
}

#[no_mangle]
extern "C" fn thread_main() {
    let entry = locked(|scheduler| {
        let current = scheduler.current();
        scheduler.context(current).entry
    });
    entry();
}

#[no_mangle]
extern "C" fn scheduler_exit() -> ! {
    exit_current()
}
