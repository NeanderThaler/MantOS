//! x86-64 side of the shared scheduler: stacks, page tables, interrupts and the
//! switch itself. [`mantos_core::sched`] makes every decision.

use core::arch::asm;

use mantos_core::blocks::order_for;
use mantos_core::sched::{used_stack, Scheduler, Switch, Threads, Wait};

use crate::arch::x86_64::user::{self, UserStart};
use crate::process::{physical, ProcessState};

use mantos_core::sched::{EVENT_ALL, EVENT_PROCESS, FIRST_PROCESS_THREAD, IDLE_THREAD};

pub const SPAWN_ERROR: usize = usize::MAX;
pub const STACK_SIZE: u64 = 32768;
const STACK_ORDER: usize = order_for(STACK_SIZE as usize);
/// The lowest word of each stack. A thread that overwrites it used too much.
const STACK_GUARD: u64 = 0x5afe_57ac_5afe_57ac;
const KERNEL_PAGE_DIRECTORY: u64 = 0x70000;

pub type ThreadEntry = extern "C" fn();

/// What a thread needs while it does not run.
#[derive(Clone, Copy)]
struct Context {
    rsp: u64,
    entry: ThreadEntry,
    page_directory: u64,
    /// The lowest address of its kernel stack, or 0 if it has none.
    stack: u64,
    start: UserStart,
}

extern "C" fn empty_entry() {}

impl Context {
    const EMPTY: Self = Self {
        rsp: 0,
        entry: empty_entry,
        page_directory: 0,
        stack: 0,
        start: UserStart::empty(),
    };
}

static mut SCHEDULER: Scheduler<Context> = Scheduler::new();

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

/// Makes sure that the scheduler has a place for a thread.
fn make_place(thread: usize) -> bool {
    let order = order_for(size_of::<Threads<Context>>());
    while !scheduler().has(thread) {
        let Some(block) = physical::allocate_block(order) else {
            return false;
        };
        if !scheduler().grow(unsafe { &mut *block.cast() }, Context::EMPTY) {
            physical::free_block(block, order);
            return false;
        }
    }
    true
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

/// Returns `false` if there is no memory. A kernel thread keeps its stack for the
/// next one in its place.
unsafe fn initialize_kernel_thread(thread: usize, entry: ThreadEntry, id: u32) -> bool {
    if !make_place(thread) {
        return false;
    }
    let mut stack = scheduler().context(thread).stack;
    if stack == 0 {
        let Some(block) = physical::allocate_block(STACK_ORDER) else {
            return false;
        };
        stack = block as u64;
    }
    let rsp = prepare_stack(stack, thread_trampoline, 0);
    *scheduler().context(thread) = Context { rsp, entry, stack, ..Context::EMPTY };
    scheduler().make_ready(thread, id);
    true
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

/// Returns the thread, or `SPAWN_ERROR` if there is no place or memory for it.
pub fn spawn(entry: ThreadEntry) -> usize {
    let flags = interrupt_save();
    let spawned = scheduler().free_kernel_thread().filter(|&thread| {
        let id = scheduler().allocate_id();
        unsafe { initialize_kernel_thread(thread, entry, id) }
    });
    interrupt_restore(flags);
    spawned.unwrap_or(SPAWN_ERROR)
}

/// Makes the thread of a process ready to enter its program. Returns `false` if
/// there is no memory for it.
pub fn spawn_user(process: usize, id: u32, start: UserStart, page_directory: u64) -> bool {
    spawn_user_at(process, process, id, id, start, page_directory)
}

/// Makes an additional thread of a program ready to enter its program.
pub fn spawn_user_at(
    process: usize,
    program: usize,
    program_id: u32,
    id: u32,
    start: UserStart,
    page_directory: u64,
) -> bool {
    let thread = FIRST_PROCESS_THREAD + process;
    let flags = interrupt_save();
    if scheduler().state(thread) == ProcessState::Exited {
        reap_user(process);
    }
    let stack = make_place(thread).then(|| physical::allocate_block(STACK_ORDER)).flatten();
    if let Some(stack) = stack {
        assert_eq!(scheduler().state(thread), ProcessState::Empty);
        let stack = stack as u64;
        let context = scheduler().context(thread);
        *context = Context { page_directory, stack, start, ..Context::EMPTY };
        let start = core::ptr::addr_of!(context.start) as u64;
        context.rsp = unsafe { prepare_stack(stack, user_mode_trampoline, start) };
        scheduler().set_program(thread, program, program_id);
        scheduler().make_ready(thread, id);
        scheduler().notify(EVENT_PROCESS);
    }
    interrupt_restore(flags);
    stack.is_some()
}

pub fn process_state(process: usize) -> ProcessState {
    locked(|scheduler| scheduler.state(FIRST_PROCESS_THREAD + process))
}

/// Frees the thread of an ended process and its stack. Returns how much of it was used.
pub fn reap_user(process: usize) -> usize {
    let thread = FIRST_PROCESS_THREAD + process;
    locked(|scheduler| {
        if scheduler.state(thread) == ProcessState::Exited {
            let stack = scheduler.context(thread).stack;
            let used = unsafe { used_stack(stack as *const usize, STACK_SIZE as usize) };
            scheduler.release(thread, Context::EMPTY);
            physical::free_block(stack as *mut u8, STACK_ORDER);
            return used;
        }
        0
    })
}

pub fn kill_user(process: usize) {
    locked(|scheduler| scheduler.end(FIRST_PROCESS_THREAD + process));
}

pub fn current_process() -> Option<usize> {
    locked(|scheduler| scheduler.current_process())
}

#[cfg(not(test))]
pub fn current_program() -> Option<usize> {
    mantos_core::sched::current_program()
}
#[cfg(test)]
pub fn current_program() -> Option<usize> {
    locked(|scheduler| scheduler.current_program())
}

#[cfg(not(test))]
pub fn current_program_id() -> Option<u32> {
    mantos_core::sched::current_program_id()
}
#[cfg(test)]
pub fn current_program_id() -> Option<u32> {
    locked(|scheduler| scheduler.current_program_id())
}

/// How much of its kernel stack the running thread has used at most.
pub fn stack_used() -> usize {
    locked(|scheduler| {
        let thread = scheduler.current();
        match scheduler.context(thread).stack {
            0 => 0,
            // SAFETY: A thread with a stack has all of it readable.
            stack => unsafe { used_stack(stack as *const usize, STACK_SIZE as usize) },
        }
    })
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
    let user_slot = index >= FIRST_PROCESS_THREAD;
    let context = scheduler().context(index);
    let page_directory = if user_slot {
        user::set_kernel_stack_top(context.stack + STACK_SIZE);
        context.page_directory
    } else {
        KERNEL_PAGE_DIRECTORY
    };
    user::set_active(user_slot);
    user::set_fs_base(if user_slot { context.start.thread_pointer } else { 0 });
    asm!("mov cr3, {}", in(reg) page_directory, options(nostack));
}

/// Lets the next thread run. Interrupts must be disabled.
fn schedule() {
    let Some(Switch { from, to }) = scheduler().switch() else {
        return;
    };
    unsafe {
        // What lies below the stack may be damaged already, so nothing can go on.
        assert_eq!((scheduler().context(from).stack as *const u64).read(), STACK_GUARD);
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

/// Prevents a thread switch without disabling interrupts.
pub fn hold() {
    locked(|scheduler| scheduler.hold());
}

/// Releases one hold and performs a switch that waited for it.
pub fn release() {
    let flags = interrupt_save();
    if scheduler().release_hold() && flags & (1 << 9) != 0 {
        schedule();
    }
    interrupt_restore(flags);
}

/// Clears holds when a fault ends the running thread.
pub fn clear_hold() {
    let flags = interrupt_save();
    scheduler().clear_hold();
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

/// Tells the threads interested in one event kind that it may have changed.
pub fn notify(kind: u32) {
    locked(|scheduler| scheduler.notify(kind));
}

/// Sleeps until an event or for a number of ticks. Returns at once if there
/// was an event since the last call, so that none is missed between looking
/// for work and waiting. Returns `false` if the time ran out.
pub fn wait_event(ticks: u32) -> bool {
    wait_event_kind(ticks, EVENT_ALL)
}

/// Like [`wait_event`], but only for the kinds in `mask`.
pub fn wait_event_kind(ticks: u32, mask: u32) -> bool {
    let flags = interrupt_save();
    if scheduler().wait_event_kind(ticks, mask) == Wait::Reschedule {
        schedule();
    }
    let happened = scheduler().take_event(mask) != 0;
    interrupt_restore(flags);
    happened
}

/// Hands back events that a kernel function used up for the current process.
pub fn return_event(mask: u32) {
    locked(|scheduler| scheduler.return_event(mask));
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
        assert!(initialize_kernel_thread(IDLE_THREAD, idle_entry, 0));
        let first = scheduler().start();
        activate_slot(first);
        start_thread(scheduler().context(first).rsp);
    }
}

pub fn exit_current() -> ! {
    let _ = interrupt_save();
    let current = scheduler().current();
    if scheduler().state(current) != ProcessState::Exited {
        scheduler().end(current);
    }
    schedule();
    loop {
        unsafe { asm!("sti; hlt", options(nostack)) };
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
