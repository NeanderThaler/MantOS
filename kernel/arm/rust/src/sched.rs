//! ARM side of the shared scheduler: stacks, blocking interrupts and the switch
//! itself. [`mantos_core::sched`] makes every decision. The PC has the same
//! functions in `kernel/x64/src/sched/mod.rs`.

use core::ptr::{addr_of, addr_of_mut};

use mantos_core::sched::{Scheduler, Switch, Wait, FIRST_PROCESS_THREAD};

use crate::interrupts::{interrupt_restore, interrupt_save, wait_for_interrupt};
use crate::{memory, process};

pub use mantos_core::sched::{State, IDLE_THREAD, MAX_THREADS};

pub const SPAWN_ERROR: usize = MAX_THREADS;
pub const STACK_SIZE: usize = 16384;
/// `switch_context` keeps the user stack pointer and return address, r4 to r12
/// and its own return address on the stack.
const SAVED_WORDS: usize = 12;
const USER_STACK: usize = 0;
const R4: usize = 2;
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
}

impl Context {
    const EMPTY: Self = Self {
        sp: 0,
        entry: None,
        space: 0,
    };
}

#[repr(C, align(8))]
struct Stack([u8; STACK_SIZE]);

static mut SCHEDULER: Scheduler<Context> = Scheduler::new(Context::EMPTY);
static mut STACKS: [Stack; MAX_THREADS] = [const { Stack([0; STACK_SIZE]) }; MAX_THREADS];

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

/// Prepares a stack so that the first switch to it returns to a trampoline.
unsafe fn prepare_stack(thread: usize, trampoline: unsafe extern "C" fn()) -> *mut usize {
    let stack = addr_of_mut!(STACKS[thread]);
    stack.write_bytes(0, 1);
    stack.cast::<usize>().write(STACK_GUARD);
    let sp = stack.add(1).cast::<usize>().sub(SAVED_WORDS);
    sp.add(SAVED_WORDS - 1).write(trampoline as *const () as usize);
    sp
}

unsafe fn initialize_slot(thread: usize, entry: ThreadEntry, id: u32) {
    *scheduler().context(thread) = Context {
        sp: prepare_stack(thread, thread_trampoline) as usize,
        entry: Some(entry),
        space: memory::kernel_space(),
    };
    scheduler().make_ready(thread, id);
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

/// Returns the thread, or `SPAWN_ERROR` if all are in use.
pub fn spawn(entry: ThreadEntry) -> usize {
    let status = interrupt_save();
    let slot = scheduler().free_kernel_thread();
    if let Some(thread) = slot {
        let id = scheduler().allocate_id();
        unsafe { initialize_slot(thread, entry, id) };
    }
    interrupt_restore(status);
    slot.unwrap_or(SPAWN_ERROR)
}

/// Makes the thread of a process ready to enter its program.
pub fn spawn_user(process: usize, id: u32, entry: usize, stack: usize, space: usize) -> bool {
    let thread = FIRST_PROCESS_THREAD + process;
    let status = interrupt_save();
    let free = scheduler().state(thread) == State::Empty;
    if free {
        unsafe {
            let sp = prepare_stack(thread, program_trampoline);
            sp.add(USER_STACK).write(stack);
            sp.add(R4).write(entry);
            *scheduler().context(thread) = Context {
                sp: sp as usize,
                entry: None,
                space,
            };
        }
        scheduler().make_ready(thread, id);
        scheduler().notify();
    }
    interrupt_restore(status);
    free
}

pub fn process_state(process: usize) -> State {
    state(FIRST_PROCESS_THREAD + process)
}

/// Makes the thread of an ended process available again.
pub fn reap_user(process: usize) {
    locked(|scheduler| scheduler.release(FIRST_PROCESS_THREAD + process, Context::EMPTY));
}

pub fn kill_user(process: usize) {
    locked(|scheduler| scheduler.end(FIRST_PROCESS_THREAD + process));
}

pub fn current_process() -> Option<usize> {
    locked(|scheduler| scheduler.current_process())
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

/// Lets the next thread run. Interrupts must be disabled.
fn schedule() {
    let Some(Switch { from, to }) = scheduler().switch() else {
        return;
    };
    unsafe {
        // The thread below may be damaged already, so nothing can continue.
        assert_eq!(addr_of!(STACKS[from]).cast::<usize>().read(), STACK_GUARD);
        memory::activate(scheduler().context(to).space);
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

pub fn block_current() {
    let status = interrupt_save();
    scheduler().block_current();
    schedule();
    interrupt_restore(status);
}

pub fn wake(thread: usize) {
    locked(|scheduler| scheduler.wake(thread));
}

/// Tells every thread that something may have changed.
pub fn notify() {
    locked(|scheduler| scheduler.notify());
}

/// Keeps an event for the next wait of the running thread.
pub fn return_event() {
    locked(|scheduler| scheduler.return_event());
}

/// Sleeps until an event or for a number of ticks. Returns at once if there
/// was an event since the last call. Returns `false` if the time ran out.
pub fn wait_event(ticks: u32) -> bool {
    let status = interrupt_save();
    if scheduler().wait_event(ticks) == Wait::Reschedule {
        schedule();
    }
    let happened = scheduler().take_event();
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
    initialize_slot(IDLE_THREAD, idle_entry, 0);
    let first = scheduler().start();
    start_thread(scheduler().context(first).sp)
}

pub fn exit_current() -> ! {
    let _ = interrupt_save();
    let current = scheduler().current();
    scheduler().end(current);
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