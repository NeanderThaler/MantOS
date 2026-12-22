//! ARM side of the shared scheduler: stacks, blocking interrupts and the switch
//! itself. [`mantos_core::sched`] makes every decision. The PC has the same
//! functions in `kernel/x64/src/sched/mod.rs`.

use core::ptr::addr_of_mut;

use mantos_core::sched::{Scheduler, Switch, Wait, KERNEL_THREADS};

use crate::interrupts::{interrupt_restore, interrupt_save, wait_for_interrupt};

pub use mantos_core::sched::{State, IDLE_THREAD, MAX_THREADS};

pub const SPAWN_ERROR: usize = MAX_THREADS;
pub const STACK_SIZE: usize = 16384;
/// `switch_context` keeps r4 to r12 and the return address on the stack.
const SAVED_WORDS: usize = 10;

pub type ThreadEntry = extern "C" fn();

/// What a thread needs while it does not run.
#[derive(Clone, Copy)]
struct Context {
    sp: usize,
    entry: Option<ThreadEntry>,
}

impl Context {
    const EMPTY: Self = Self { sp: 0, entry: None };
}

#[repr(C, align(8))]
struct Stack([u8; STACK_SIZE]);

static mut SCHEDULER: Scheduler<Context> = Scheduler::new(Context::EMPTY);
/// One for each kernel thread, then one for the idle thread.
static mut STACKS: [Stack; KERNEL_THREADS + 1] = [const { Stack([0; STACK_SIZE]) }; KERNEL_THREADS + 1];

extern "C" {
    fn switch_context(old_sp: *mut usize, new_sp: usize);
    fn start_thread(new_sp: usize) -> !;
    fn thread_trampoline();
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

/// Prepares a stack so that the first switch to it returns to the trampoline.
unsafe fn initialize_slot(thread: usize, entry: ThreadEntry, id: u32) {
    let stack = if thread == IDLE_THREAD { KERNEL_THREADS } else { thread };
    let stack = addr_of_mut!(STACKS[stack]);
    stack.write_bytes(0, 1);
    let sp = stack.add(1).cast::<usize>().sub(SAVED_WORDS);
    sp.add(SAVED_WORDS - 1).write(thread_trampoline as *const () as usize);
    *scheduler().context(thread) = Context {
        sp: sp as usize,
        entry: Some(entry),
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
    scheduler().tick();
    schedule();
}

/// Runs the threads spawned so far.
///
/// # Safety
/// Call once, after [`crate::interrupts::initialize`].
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