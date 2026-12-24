//! ARM side of the shared scheduler: stacks, blocking interrupts and the switch
//! itself. [`mantos_core::sched`] makes every decision. The PC has the same
//! functions in `kernel/x64/src/sched/mod.rs`.

use core::ptr::addr_of_mut;

use mantos_core::blocks::order_for;
use mantos_core::sched::{
    used_stack, Scheduler, Switch, Threads, Wait, EVENT_ALL, EVENT_PROCESS, FIRST_PROCESS_THREAD,
    IDLE_THREAD,
};

use crate::interrupts::{interrupt_restore, interrupt_save, wait_for_interrupt};
use crate::{memory, process};

pub use mantos_core::sched::State;

pub const SPAWN_ERROR: usize = usize::MAX;
pub const STACK_SIZE: usize = 32768;
const STACK_ORDER: usize = order_for(STACK_SIZE);
/// `switch_context` keeps the user stack pointer and return address, r4 to r12
/// and its own return address on the stack.
const SAVED_WORDS: usize = 12;
const USER_STACK: usize = 0;
const R4: usize = 2;
const ARGUMENT: usize = 3;
const THREAD_POINTER: usize = 4;
/// The lowest word of each stack. A thread that overwrites it used too much.
const STACK_GUARD: usize = 0x5afe_57ac;

pub type ThreadEntry = extern "C" fn();

/// What a thread needs while it does not run.
#[derive(Clone, Copy)]
struct Context {
    sp: usize,
    entry: Option<ThreadEntry>,
    /// Address space, as [`memory`] describes it.
    space: usize,
    /// The lowest address of its stack, or 0 if it has none.
    stack: usize,
    argument: usize,
    thread_pointer: usize,
}

impl Context {
    const EMPTY: Self = Self {
        sp: 0,
        entry: None,
        space: 0,
        stack: 0,
        argument: 0,
        thread_pointer: 0,
    };
}

static mut SCHEDULER: Scheduler<Context> = Scheduler::new();

extern "C" {
    fn switch_context(old_sp: *mut usize, new_sp: usize);
    fn start_thread(new_sp: usize) -> !;
    fn thread_trampoline();
    fn program_trampoline();
}

/// Call this with interrupts disabled and do not keep the reference across a
/// switch: other threads use the scheduler meanwhile.
fn scheduler() -> &'static mut Scheduler<Context> {
    unsafe { &mut *addr_of_mut!(SCHEDULER) }
}

/// Runs a short scheduler operation with interrupts disabled.
fn locked<T>(operation: impl FnOnce(&mut Scheduler<Context>) -> T) -> T {
    let status = interrupt_save();
    let result = operation(scheduler());
    interrupt_restore(status);
    result
}

/// Makes sure that the scheduler has a place for a thread.
fn make_place(thread: usize) -> bool {
    let order = order_for(size_of::<Threads<Context>>());
    while !scheduler().has(thread) {
        let Some(block) = memory::allocate_block(order) else {
            return false;
        };
        if !scheduler().grow(unsafe { &mut *block.cast() }, Context::EMPTY) {
            memory::free_block(block, order);
            return false;
        }
    }
    true
}

/// Prepares a stack so that the first switch to it returns to a trampoline.
unsafe fn prepare_stack(stack: usize, trampoline: unsafe extern "C" fn()) -> *mut usize {
    (stack as *mut u8).write_bytes(0, STACK_SIZE);
    (stack as *mut usize).write(STACK_GUARD);
    let sp = ((stack + STACK_SIZE) as *mut usize).sub(SAVED_WORDS);
    sp.add(SAVED_WORDS - 1).write(trampoline as *const () as usize);
    sp
}

/// Returns `false` if there is no memory. A kernel thread keeps its stack for the
/// next one in its place.
unsafe fn initialize_kernel_thread(thread: usize, entry: ThreadEntry, id: u32) -> bool {
    if !make_place(thread) {
        return false;
    }
    let mut stack = scheduler().context(thread).stack;
    if stack == 0 {
        let Some(block) = memory::allocate_block(STACK_ORDER) else {
            return false;
        };
        stack = block as usize;
    }
    *scheduler().context(thread) = Context {
        sp: prepare_stack(stack, thread_trampoline) as usize,
        entry: Some(entry),
        space: memory::kernel_space(),
        stack,
        argument: 0,
        thread_pointer: 0,
    };
    scheduler().make_ready(thread, id);
    true
}

extern "C" fn idle_entry() {
    loop {
        // An interrupt may have made a thread ready. One that arrives after this
        // check still ends the wait, and is handled once they are enabled.
        let status = interrupt_save();
        schedule();
        wait_for_interrupt();
        interrupt_restore(status);
    }
}

/// Returns the thread, or `SPAWN_ERROR` if there is no place or memory for it.
pub fn spawn(entry: ThreadEntry) -> usize {
    let status = interrupt_save();
    let spawned = scheduler().free_kernel_thread().filter(|&thread| {
        let id = scheduler().allocate_id();
        unsafe { initialize_kernel_thread(thread, entry, id) }
    });
    interrupt_restore(status);
    spawned.unwrap_or(SPAWN_ERROR)
}

/// Makes the thread of a process ready to enter its program. Returns `false` if
/// there is no memory for it.
pub fn spawn_user(
    process: usize,
    id: u32,
    entry: usize,
    stack_end: usize,
    space: usize,
    argument: usize,
    thread_pointer: usize,
) -> bool {
    spawn_user_at(
        process,
        process,
        id,
        id,
        entry,
        stack_end,
        space,
        argument,
        thread_pointer,
    )
}

/// Makes an additional thread of a program ready to enter its program.
pub fn spawn_user_at(
    process: usize,
    program: usize,
    program_id: u32,
    id: u32,
    entry: usize,
    stack_end: usize,
    space: usize,
    argument: usize,
    thread_pointer: usize,
) -> bool {
    let thread = FIRST_PROCESS_THREAD + process;
    let status = interrupt_save();
    if scheduler().state(thread) == State::Exited {
        reap_user(process);
    }
    let stack = make_place(thread).then(|| memory::allocate_block(STACK_ORDER)).flatten();
    if let Some(stack) = stack {
        assert_eq!(scheduler().state(thread), State::Empty);
        let stack = stack as usize;
        unsafe {
            let sp = prepare_stack(stack, program_trampoline);
            sp.add(USER_STACK).write(stack_end);
            sp.add(R4).write(entry);
            sp.add(ARGUMENT).write(argument);
            sp.add(THREAD_POINTER).write(thread_pointer);
            let context = Context {
                sp: sp as usize,
                entry: None,
                space,
                stack,
                argument,
                thread_pointer,
            };
            *scheduler().context(thread) = context;
        }
        scheduler().set_program(thread, program, program_id);
        scheduler().make_ready(thread, id);
        scheduler().notify(EVENT_PROCESS);
    }
    interrupt_restore(status);
    stack.is_some()
}

pub fn process_state(process: usize) -> State {
    state(FIRST_PROCESS_THREAD + process)
}

/// Frees the thread of an ended process and its stack. Returns how much of it was used.
pub fn reap_user(process: usize) -> usize {
    let thread = FIRST_PROCESS_THREAD + process;
    locked(|scheduler| {
        if scheduler.state(thread) == State::Exited {
            let stack = scheduler.context(thread).stack;
            let used = unsafe { used_stack(stack as *const usize, STACK_SIZE) };
            scheduler.release(thread, Context::EMPTY);
            memory::free_block(stack as *mut u8, STACK_ORDER);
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

pub fn state(thread: usize) -> State {
    locked(|scheduler| scheduler.state(thread))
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

#[cfg(target_arch = "arm")]
fn set_thread_pointer(pointer: usize) {
    unsafe {
        core::arch::asm!("mcr p15, 0, {}, c13, c0, 3", in(reg) pointer, options(nostack));
    }
}

#[cfg(not(target_arch = "arm"))]
fn set_thread_pointer(_pointer: usize) {}

/// Lets the next thread run. Interrupts must be disabled.
fn schedule() {
    let Some(Switch { from, to }) = scheduler().switch() else {
        return;
    };
    unsafe {
        // The thread below may be damaged already, so nothing can continue.
        assert_eq!((scheduler().context(from).stack as *const usize).read(), STACK_GUARD);
        memory::activate(scheduler().context(to).space);
        set_thread_pointer(if to >= FIRST_PROCESS_THREAD {
            scheduler().context(to).thread_pointer
        } else {
            0
        });
        let old_sp = addr_of_mut!(scheduler().context(from).sp);
        let new_sp = scheduler().context(to).sp;
        switch_context(old_sp, new_sp);
    }
}

pub fn yield_now() {
    let status = interrupt_save();
    schedule();
    interrupt_restore(status);
}

/// Prevents a thread switch without disabling interrupts.
pub fn hold() {
    locked(|scheduler| scheduler.hold());
}

/// Releases one hold and performs a switch that waited for it.
pub fn release() {
    let status = interrupt_save();
    if scheduler().release_hold() && status & crate::interrupts::INTERRUPTS_DISABLED == 0 {
        schedule();
    }
    interrupt_restore(status);
}

/// Clears holds when a fault ends the running thread.
pub fn clear_hold() {
    let status = interrupt_save();
    scheduler().clear_hold();
    interrupt_restore(status);
}

/// Whether the current thread is in a no-switch section.
pub fn is_held() -> bool {
    let status = interrupt_save();
    let held = scheduler().is_held();
    interrupt_restore(status);
    held
}

pub fn block_current() {
    let status = interrupt_save();
    scheduler().block_current();
    schedule();
    interrupt_restore(status);
}

pub fn wake(thread: usize) {
    locked(|scheduler| scheduler.wake(thread));
}

/// Tells the threads interested in one event kind that it may have changed.
pub fn notify(kind: u32) {
    locked(|scheduler| scheduler.notify(kind));
}

/// Keeps events for the next wait of the running thread.
pub fn return_event(mask: u32) {
    locked(|scheduler| scheduler.return_event(mask));
}

/// Sleeps until an event or for a number of ticks. Returns at once if there
/// was an event since the last call. Returns `false` if the time ran out.
pub fn wait_event(ticks: u32) -> bool {
    wait_event_kind(ticks, EVENT_ALL)
}

/// Like [`wait_event`], but only for the kinds in `mask`.
pub fn wait_event_kind(ticks: u32, mask: u32) -> bool {
    let status = interrupt_save();
    if scheduler().wait_event_kind(ticks, mask) == Wait::Reschedule {
        schedule();
    }
    let happened = scheduler().take_event(mask) != 0;
    interrupt_restore(status);
    happened
}

/// Runs in the timer interrupt, with interrupts disabled.
pub(crate) fn on_timer_tick() {
    if let Some(process) = scheduler().tick() {
        process::account_tick(process);
    }
    schedule();
}

/// Runs the threads spawned so far.
///
/// # Safety
/// Call once, after [`memory::initialize`] and [`crate::interrupts::initialize`].
pub unsafe fn start() -> ! {
    let _ = interrupt_save();
    assert!(initialize_kernel_thread(IDLE_THREAD, idle_entry, 0));
    let first = scheduler().start();
    start_thread(scheduler().context(first).sp)
}

pub fn exit_current() -> ! {
    let _ = interrupt_save();
    let current = scheduler().current();
    if scheduler().state(current) != State::Exited {
        scheduler().end(current);
    }
    schedule();
    unreachable!("an ended thread ran again")
}

#[no_mangle]
extern "C" fn thread_main() {
    let entry = locked(|scheduler| {
        let current = scheduler.current();
        scheduler.context(current).entry
    });
    if let Some(entry) = entry {
        entry();
    }
}

#[no_mangle]
extern "C" fn scheduler_exit() -> ! {
    exit_current()
}