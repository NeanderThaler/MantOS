//! Starting, switching and ending threads on a machine.
//!
//! [`Scheduler`] decides and a [`Machine`] touches the processor. The code here
//! joins them, in an order that is safe with interrupts. Every [`Machine`] gets
//! [`Threads`], which the process rules use.

use crate::blocks::order_for;
use crate::process::Process;
use crate::runtime::ThreadStart;
use crate::sched::{
    used_stack, Places, Scheduler, State, Switch, Wait, EVENT_ALL, EVENT_PROCESS,
    FIRST_PROCESS_THREAD, IDLE_THREAD,
};

/// Returned by [`spawn`] if there is no place or memory for the thread.
pub const SPAWN_ERROR: usize = usize::MAX;

pub type ThreadEntry = extern "C" fn();

/// What the kernel needs from a machine for threads and for processes.
pub trait Hardware {
    /// Disables interrupts and returns the previous state.
    fn interrupt_save() -> usize;
    fn interrupt_restore(saved: usize);
    fn enable_interrupts();
    /// Memory for the kernel: `4096 << order` bytes, aligned to their size.
    fn allocate_block(order: usize) -> Option<*mut u8>;
    fn free_block(block: *mut u8, order: usize);
}

/// The threads of a machine, as the process rules see them.
pub trait Threads: Hardware + Sized {
    /// The size of the kernel stack of each thread.
    const STACK_SIZE: usize;

    fn current_thread() -> usize;
    /// The process-table record of the running thread, including additional threads.
    fn current_thread_process() -> usize;
    /// The number returned by `THREAD_NUMBER` for the running thread.
    fn current_thread_number() -> u32;
    /// The number of the running process, or `None` in a kernel thread.
    fn current_process() -> Option<usize>;
    fn current_id() -> u32;
    fn process_state(process: usize) -> State;
    fn yield_now();
    /// Prevents a thread switch without disabling interrupts.
    fn hold();
    /// Releases one hold and performs a switch that waited for it.
    fn release();
    /// Clears scheduler holds without performing a switch.
    fn clear_hold();
    fn block_current();
    fn wake(thread: usize);
    /// Sleeps until an event or for a number of ticks. Returns at once if there
    /// was an event since the last call, so that none is missed between looking
    /// for work and waiting. Returns `false` if the time ran out.
    fn wait_event(ticks: u32) -> bool {
        Self::wait_event_kind(ticks, EVENT_ALL)
    }
    /// Like [`wait_event`](Self::wait_event), but only for the kinds in `mask`.
    fn wait_event_kind(ticks: u32, mask: u32) -> bool;
    /// Tells the threads interested in one event kind that it may have changed.
    fn notify(kind: u32);
    /// Keeps events for the next wait of the running thread.
    fn return_event(mask: u32);
    /// All timer ticks and those spent idle.
    fn cpu_stats() -> (u64, u64);
    /// Makes the thread of a loaded process ready to run. Returns `false` if there
    /// is no memory for it.
    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool;
    /// Starts an additional thread of `program` in its address space.
    fn start_additional_thread(
        thread: usize,
        program: usize,
        id: u32,
        memory: &Process,
        start: ThreadStart,
    ) -> bool;
    /// Stops the thread of another process.
    fn stop_thread(process: usize);
    /// Makes the thread of an ended process available again.
    /// Returns how many bytes of its kernel stack the thread used at most.
    fn release_thread(process: usize) -> usize;
    fn exit_thread() -> !;
}

/// What the scheduler keeps of a thread while it does not run.
#[derive(Clone, Copy)]
pub struct Context<R> {
    /// The lowest address of its kernel stack, or 0 if it has none.
    pub stack: usize,
    /// Where a kernel thread starts.
    pub entry: Option<ThreadEntry>,
    pub registers: R,
}

/// The processor side of the threads of one machine.
pub trait Machine: Hardware + Sized + 'static {
    /// The registers and the address space of a thread.
    type Registers: Copy;
    const NO_REGISTERS: Self::Registers;
    const STACK_BYTES: usize;
    /// The lowest word of each stack. A thread that overwrites it used too much.
    const STACK_GUARD: usize;
    /// Where the stack of the first thread of a program ends, if it names none.
    const USER_STACK_END: u64;

    /// The one scheduler of the machine.
    fn scheduler() -> *mut Scheduler<Context<Self::Registers>>;
    /// Whether interrupts were enabled before the call that returned `saved`.
    fn interrupts_enabled(saved: usize) -> bool;

    /// Clears a stack, writes the guard and prepares both so that the first
    /// switch to it calls [`run_entry`] and then ends the thread.
    ///
    /// # Safety
    /// `stack` is the lowest address of an unused stack of [`STACK_BYTES`](Self::STACK_BYTES).
    unsafe fn prepare_kernel(registers: &mut Self::Registers, stack: usize);
    /// The same, but the first switch enters a program. `registers` stays where
    /// it is until the thread ends.
    ///
    /// # Safety
    /// As for [`prepare_kernel`](Self::prepare_kernel).
    unsafe fn prepare_user(
        registers: &mut Self::Registers,
        stack: usize,
        space: u64,
        start: ThreadStart,
    );
    /// Allocates target-specific state for a new thread.
    fn init_thread_state(_registers: &mut Self::Registers) -> bool {
        true
    }
    /// Releases target-specific state when a thread is reset or released.
    fn free_thread_state(_registers: &mut Self::Registers) {}
    /// Takes over the address space of thread `to`, saves the running registers
    /// in `from` and continues with those in `next`.
    ///
    /// # Safety
    /// Interrupts are disabled. Both are places of the scheduler, `next` is the
    /// one of thread `to`.
    unsafe fn switch(
        to: usize,
        from: *mut Context<Self::Registers>,
        next: *mut Context<Self::Registers>,
    );
    /// Continues with the first thread and leaves the current stack.
    ///
    /// # Safety
    /// As for [`switch`](Self::switch), but nothing is saved.
    unsafe fn begin(first: usize, next: *mut Context<Self::Registers>) -> !;
    /// The idle thread. It must not lose an interrupt which arrives between
    /// [`schedule`] and the wait.
    extern "C" fn idle();
    /// An ended thread got here because no switch happened.
    fn after_exit() -> !;
    /// Counts a timer tick for a process.
    fn account_tick(process: usize);
}

/// Call this with interrupts disabled and do not keep the reference across a
/// switch: other threads use the scheduler meanwhile.
fn scheduler<M: Machine>() -> &'static mut Scheduler<Context<M::Registers>> {
    unsafe { &mut *M::scheduler() }
}

/// Runs a short scheduler operation with interrupts disabled.
fn locked<M: Machine, T>(operation: impl FnOnce(&mut Scheduler<Context<M::Registers>>) -> T) -> T {
    let saved = M::interrupt_save();
    let result = operation(scheduler::<M>());
    M::interrupt_restore(saved);
    result
}

fn empty<M: Machine>() -> Context<M::Registers> {
    Context { stack: 0, entry: None, registers: M::NO_REGISTERS }
}

/// Makes sure that the scheduler has a place for a thread.
fn make_place<M: Machine>(thread: usize) -> bool {
    let order = order_for(size_of::<Places<Context<M::Registers>>>());
    while !scheduler::<M>().has(thread) {
        let Some(block) = M::allocate_block(order) else {
            return false;
        };
        if !scheduler::<M>().grow(unsafe { &mut *block.cast() }, empty::<M>()) {
            M::free_block(block, order);
            return false;
        }
    }
    true
}

/// Returns `false` if there is no memory. A kernel thread keeps its stack for the
/// next one in its place.
unsafe fn initialize_kernel_thread<M: Machine>(thread: usize, entry: ThreadEntry, id: u32) -> bool {
    if !make_place::<M>(thread) {
        return false;
    }
    let mut stack = scheduler::<M>().context(thread).stack;
    if stack == 0 {
        let Some(block) = M::allocate_block(order_for(M::STACK_BYTES)) else {
            return false;
        };
        stack = block as usize;
    }
    M::free_thread_state(&mut scheduler::<M>().context(thread).registers);
    let context = scheduler::<M>().context(thread);
    *context = Context { stack, entry: Some(entry), registers: M::NO_REGISTERS };
    M::prepare_kernel(&mut context.registers, stack);
    if !M::init_thread_state(&mut context.registers) {
        M::free_block(stack as *mut u8, order_for(M::STACK_BYTES));
        *context = empty::<M>();
        return false;
    }
    scheduler::<M>().make_ready(thread, id);
    true
}

/// Returns the thread, or [`SPAWN_ERROR`] if there is no place or memory for it.
pub fn spawn<M: Machine>(entry: ThreadEntry) -> usize {
    let saved = M::interrupt_save();
    let spawned = scheduler::<M>().free_kernel_thread().filter(|&thread| {
        let id = scheduler::<M>().allocate_id();
        unsafe { initialize_kernel_thread::<M>(thread, entry, id) }
    });
    M::interrupt_restore(saved);
    spawned.unwrap_or(SPAWN_ERROR)
}

/// Makes the thread of a process ready to enter its program.
fn spawn_user<M: Machine>(
    process: usize,
    program: usize,
    program_id: u32,
    id: u32,
    space: u64,
    start: ThreadStart,
) -> bool {
    let thread = FIRST_PROCESS_THREAD + process;
    let saved = M::interrupt_save();
    if scheduler::<M>().state(thread) == State::Exited {
        M::release_thread(process);
    }
    let order = order_for(M::STACK_BYTES);
    let mut stack = make_place::<M>(thread).then(|| M::allocate_block(order)).flatten();
    if let Some(block) = stack {
        assert_eq!(scheduler::<M>().state(thread), State::Empty);
        let stack_address = block as usize;
        let context = scheduler::<M>().context(thread);
        *context = Context { stack: stack_address, ..empty::<M>() };
        unsafe { M::prepare_user(&mut context.registers, stack_address, space, start) };
        if !M::init_thread_state(&mut context.registers) {
            M::free_block(block, order);
            *context = empty::<M>();
            stack = None;
        } else {
            scheduler::<M>().set_program(thread, program, program_id);
            scheduler::<M>().make_ready(thread, id);
            scheduler::<M>().notify(EVENT_PROCESS);
        }
    }
    M::interrupt_restore(saved);
    stack.is_some()
}

/// How much of its kernel stack the running thread has used at most.
pub fn stack_used<M: Machine>() -> usize {
    locked::<M, _>(|scheduler| {
        let current = scheduler.current();
        match scheduler.context(current).stack {
            0 => 0,
            // SAFETY: A thread with a stack has all of it readable.
            stack => unsafe { used_stack(stack as *const usize, M::STACK_BYTES) },
        }
    })
}

/// Lets the next thread run. Interrupts must be disabled.
pub fn schedule<M: Machine>() {
    let Some(Switch { from, to }) = scheduler::<M>().switch() else {
        return;
    };
    let from: *mut _ = scheduler::<M>().context(from);
    let next: *mut _ = scheduler::<M>().context(to);
    unsafe {
        // What lies below the stack may be damaged already, so nothing can go on.
        assert_eq!(((*from).stack as *const usize).read(), M::STACK_GUARD);
        M::switch(to, from, next);
    }
}

/// Runs in the timer interrupt, with interrupts disabled.
pub fn on_timer_tick<M: Machine>() {
    if let Some(process) = scheduler::<M>().tick() {
        M::account_tick(process);
    }
    schedule::<M>();
}

/// The state of a thread. Kernel threads come before those of processes.
pub fn state<M: Machine>(thread: usize) -> State {
    locked::<M, _>(|scheduler| scheduler.state(thread))
}

/// Whether the current thread is in a no-switch section.
pub fn is_held<M: Machine>() -> bool {
    locked::<M, _>(|scheduler| scheduler.is_held())
}

/// Runs the threads spawned so far.
///
/// # Safety
/// Call once, after memory and interrupts of the machine are ready.
pub unsafe fn start<M: Machine>() -> ! {
    let _ = M::interrupt_save();
    assert!(initialize_kernel_thread::<M>(IDLE_THREAD, M::idle, 0));
    let first = scheduler::<M>().start();
    M::begin(first, scheduler::<M>().context(first))
}

/// Calls the function of the running kernel thread.
pub fn run_entry<M: Machine>() {
    let entry = locked::<M, _>(|scheduler| {
        let current = scheduler.current();
        scheduler.context(current).entry
    });
    if let Some(entry) = entry {
        entry();
    }
}

impl<M: Machine> Threads for M {
    const STACK_SIZE: usize = M::STACK_BYTES;

    fn current_thread() -> usize {
        locked::<M, _>(|scheduler| scheduler.current())
    }

    fn current_thread_process() -> usize {
        locked::<M, _>(|scheduler| scheduler.current_process()).unwrap_or(0)
    }

    fn current_thread_number() -> u32 {
        locked::<M, _>(|scheduler| scheduler.current_id())
    }

    fn current_process() -> Option<usize> {
        #[cfg(not(test))]
        {
            crate::sched::current_program()
        }
        #[cfg(test)]
        {
            locked::<M, _>(|scheduler| scheduler.current_program())
        }
    }

    fn current_id() -> u32 {
        #[cfg(not(test))]
        let program = crate::sched::current_program_id();
        #[cfg(test)]
        let program = locked::<M, _>(|scheduler| scheduler.current_program_id());
        program.unwrap_or_else(Self::current_thread_number)
    }

    fn process_state(process: usize) -> State {
        locked::<M, _>(|scheduler| scheduler.state(FIRST_PROCESS_THREAD + process))
    }

    fn yield_now() {
        let saved = M::interrupt_save();
        schedule::<M>();
        M::interrupt_restore(saved);
    }

    fn hold() {
        locked::<M, _>(|scheduler| scheduler.hold());
    }

    fn release() {
        let saved = M::interrupt_save();
        if scheduler::<M>().release_hold() && M::interrupts_enabled(saved) {
            schedule::<M>();
        }
        M::interrupt_restore(saved);
    }

    fn clear_hold() {
        locked::<M, _>(|scheduler| scheduler.clear_hold());
    }

    fn block_current() {
        let saved = M::interrupt_save();
        scheduler::<M>().block_current();
        schedule::<M>();
        M::interrupt_restore(saved);
    }

    fn wake(thread: usize) {
        locked::<M, _>(|scheduler| scheduler.wake(thread));
    }

    fn wait_event_kind(ticks: u32, mask: u32) -> bool {
        let saved = M::interrupt_save();
        if scheduler::<M>().wait_event_kind(ticks, mask) == Wait::Reschedule {
            schedule::<M>();
        }
        let happened = scheduler::<M>().take_event(mask) != 0;
        M::interrupt_restore(saved);
        happened
    }

    fn notify(kind: u32) {
        locked::<M, _>(|scheduler| scheduler.notify(kind));
    }

    fn return_event(mask: u32) {
        locked::<M, _>(|scheduler| scheduler.return_event(mask));
    }

    fn cpu_stats() -> (u64, u64) {
        locked::<M, _>(|scheduler| scheduler.ticks())
    }

    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool {
        let stack_end =
            if memory.stack_top == 0 { M::USER_STACK_END } else { memory.stack_top };
        let start = ThreadStart {
            entry: entry as usize,
            stack_top: stack_end as usize,
            argument: 0,
            thread_pointer: 0,
        };
        spawn_user::<M>(process, process, id, id, memory.page_directory, start)
    }

    fn start_additional_thread(
        thread: usize,
        program: usize,
        id: u32,
        memory: &Process,
        start: ThreadStart,
    ) -> bool {
        spawn_user::<M>(thread, program, memory.id, id, memory.page_directory, start)
    }

    fn stop_thread(process: usize) {
        locked::<M, _>(|scheduler| scheduler.end(FIRST_PROCESS_THREAD + process));
    }

    fn release_thread(process: usize) -> usize {
        let thread = FIRST_PROCESS_THREAD + process;
        locked::<M, _>(|scheduler| {
            if scheduler.state(thread) == State::Exited {
                let stack = scheduler.context(thread).stack;
                let used = unsafe { used_stack(stack as *const usize, M::STACK_BYTES) };
                M::free_thread_state(&mut scheduler.context(thread).registers);
                scheduler.release(thread, empty::<M>());
                M::free_block(stack as *mut u8, order_for(M::STACK_BYTES));
                return used;
            }
            0
        })
    }

    fn exit_thread() -> ! {
        let _ = M::interrupt_save();
        let current = scheduler::<M>().current();
        if scheduler::<M>().state(current) != State::Exited {
            scheduler::<M>().end(current);
        }
        schedule::<M>();
        M::after_exit()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::sched::{EVENT_KEY, KERNEL_THREADS};
    use core::cell::{Cell, RefCell};
    use std::alloc::{alloc, dealloc, Layout};
    use std::boxed::Box;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::vec::Vec;

    /// A processor which only notes what it is asked to do. After a switch the
    /// test goes on as the thread which was switched to.
    struct Fake;

    #[derive(Clone, Copy, Default)]
    struct FakeRegisters {
        kernel: bool,
        space: u64,
        stack_top: usize,
    }

    std::thread_local! {
        static SCHEDULER: *mut Scheduler<Context<FakeRegisters>> =
            Box::into_raw(Box::new(Scheduler::new()));
        static ENABLED: Cell<bool> = const { Cell::new(true) };
        static BLOCKS: Cell<usize> = const { Cell::new(0) };
        static AVAILABLE: Cell<usize> = const { Cell::new(usize::MAX) };
        static SWITCHES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        static TICKED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        static ENTERED: Cell<u32> = const { Cell::new(0) };
    }

    fn layout(order: usize) -> Layout {
        Layout::from_size_align(4096 << order, 4096 << order).unwrap()
    }

    impl Hardware for Fake {
        fn interrupt_save() -> usize {
            usize::from(ENABLED.replace(false))
        }
        fn interrupt_restore(saved: usize) {
            ENABLED.set(saved != 0);
        }
        fn enable_interrupts() {
            ENABLED.set(true);
        }
        fn allocate_block(order: usize) -> Option<*mut u8> {
            AVAILABLE.set(AVAILABLE.get().checked_sub(1)?);
            BLOCKS.set(BLOCKS.get() + 1);
            Some(unsafe { alloc(layout(order)) })
        }
        fn free_block(block: *mut u8, order: usize) {
            BLOCKS.set(BLOCKS.get() - 1);
            unsafe { dealloc(block, layout(order)) };
        }
    }

    unsafe fn clear(stack: usize) {
        (stack as *mut u8).write_bytes(0, Fake::STACK_BYTES);
        (stack as *mut usize).write(Fake::STACK_GUARD);
    }

    impl Machine for Fake {
        type Registers = FakeRegisters;
        const NO_REGISTERS: FakeRegisters =
            FakeRegisters { kernel: false, space: 0, stack_top: 0 };
        const STACK_BYTES: usize = 4096;
        const STACK_GUARD: usize = 0x5afe;
        const USER_STACK_END: u64 = 0x8000;

        fn scheduler() -> *mut Scheduler<Context<FakeRegisters>> {
            SCHEDULER.with(|scheduler| *scheduler)
        }
        fn interrupts_enabled(saved: usize) -> bool {
            saved != 0
        }
        unsafe fn prepare_kernel(registers: &mut FakeRegisters, stack: usize) {
            clear(stack);
            registers.kernel = true;
        }
        unsafe fn prepare_user(
            registers: &mut FakeRegisters,
            stack: usize,
            space: u64,
            start: ThreadStart,
        ) {
            clear(stack);
            (registers.space, registers.stack_top) = (space, start.stack_top);
        }
        unsafe fn switch(
            to: usize,
            _: *mut Context<FakeRegisters>,
            _: *mut Context<FakeRegisters>,
        ) {
            assert!(!ENABLED.get(), "switch with interrupts enabled");
            SWITCHES.with_borrow_mut(|switches| switches.push(to));
        }
        unsafe fn begin(_: usize, _: *mut Context<FakeRegisters>) -> ! {
            panic!("begun")
        }
        extern "C" fn idle() {}
        fn after_exit() -> ! {
            panic!("ran on")
        }
        fn account_tick(process: usize) {
            TICKED.with_borrow_mut(|ticked| ticked.push(process));
        }
    }

    extern "C" fn entry() {
        ENTERED.set(ENTERED.get() + 1);
    }

    fn switches() -> Vec<usize> {
        SWITCHES.take()
    }

    fn context(thread: usize) -> Context<FakeRegisters> {
        *scheduler::<Fake>().context(thread)
    }

    /// The timer interrupts the running thread.
    fn tick() {
        let saved = Fake::interrupt_save();
        on_timer_tick::<Fake>();
        Fake::interrupt_restore(saved);
    }

    /// One kernel thread, which is running.
    fn started() {
        assert_eq!(spawn::<Fake>(entry), 0);
        assert!(catch_unwind(|| unsafe { start::<Fake>() }).is_err());
        ENABLED.set(true);
    }

    fn program(stack_top: u64) -> Process {
        Process { id: 7, page_directory: 0x7000, stack_top, ..Process::EMPTY }
    }

    const FIRST: usize = FIRST_PROCESS_THREAD;

    #[test]
    fn kernel_threads_run_their_function_and_keep_their_stack() {
        started();
        assert!(context(0).registers.kernel && context(IDLE_THREAD).registers.kernel);
        run_entry::<Fake>();
        assert_eq!(ENTERED.get(), 1);
        for thread in 1..KERNEL_THREADS {
            assert_eq!(spawn::<Fake>(entry), thread);
        }
        assert_eq!(spawn::<Fake>(entry), SPAWN_ERROR);
        let (stack, blocks) = (context(1).stack, BLOCKS.get());
        scheduler::<Fake>().end(1);
        assert_eq!(spawn::<Fake>(entry), 1);
        assert_eq!((context(1).stack, BLOCKS.get()), (stack, blocks));
        assert!(ENABLED.get());
        unsafe { (context(0).stack as *mut usize).add(512 - 2).write(1) };
        assert_eq!(stack_used::<Fake>(), 2 * size_of::<usize>());
    }

    #[test]
    fn a_thread_without_memory_is_not_started_and_leaks_nothing() {
        started();
        // The places exist already, so only the stack is missing.
        AVAILABLE.set(0);
        let blocks = BLOCKS.get();
        assert_eq!(spawn::<Fake>(entry), SPAWN_ERROR);
        assert!(!Fake::start_thread(0, 7, &program(0), 1));
        assert_eq!(Fake::process_state(0), State::Empty);
        assert_eq!(BLOCKS.get(), blocks);
        assert!(ENABLED.get());
    }

    #[test]
    fn program_threads_start_end_and_give_back_their_stacks() {
        started();
        let blocks = BLOCKS.get();
        assert!(Fake::start_thread(0, 7, &program(0), 1));
        let registers = context(FIRST).registers;
        assert_eq!((registers.space, registers.stack_top), (0x7000, 0x8000));
        let start = ThreadStart { entry: 1, stack_top: 0x6000, argument: 2, thread_pointer: 3 };
        assert!(Fake::start_additional_thread(1, 0, 8, &program(0), start));
        assert_eq!(context(FIRST + 1).registers.stack_top, 0x6000);
        assert_eq!(BLOCKS.get(), blocks + 2);

        Fake::yield_now();
        Fake::yield_now();
        assert_eq!(switches(), [FIRST, FIRST + 1]);
        // An additional thread has its own record, but belongs to the program.
        assert_eq!((Fake::current_thread_process(), Fake::current_thread_number()), (1, 8));
        assert_eq!((Fake::current_process(), Fake::current_id()), (Some(0), 7));

        // A running thread is not released.
        assert_eq!(Fake::release_thread(1), 0);
        Fake::stop_thread(0);
        unsafe { (context(FIRST).stack as *mut usize).add(512 - 4).write(1) };
        assert_eq!(Fake::release_thread(0), 4 * size_of::<usize>());
        assert_eq!(Fake::process_state(0), State::Empty);
        assert_eq!(BLOCKS.get(), blocks + 1);

        // Its own end switches away and never returns.
        assert!(catch_unwind(|| Fake::exit_thread()).is_err());
        assert_eq!(Fake::process_state(1), State::Exited);
        assert_eq!(switches(), [0]);

        // The next program in its place takes the ended thread away first.
        ENABLED.set(true);
        assert!(Fake::start_thread(1, 9, &program(0x5000), 1));
        assert_eq!(context(FIRST + 1).registers.stack_top, 0x5000);
        assert_eq!(BLOCKS.get(), blocks + 1);
    }

    #[test]
    fn a_hold_delays_the_switch_until_the_last_release() {
        started();
        assert_eq!(spawn::<Fake>(entry), 1);
        Fake::hold();
        Fake::hold();
        assert!(is_held::<Fake>());
        tick();
        Fake::release();
        assert_eq!(switches(), []);
        Fake::release();
        assert_eq!(switches(), [1]);

        // Whoever has disabled interrupts is not switched away by a release.
        Fake::hold();
        Fake::yield_now();
        let saved = Fake::interrupt_save();
        Fake::release();
        Fake::interrupt_restore(saved);
        assert_eq!(switches(), []);

        Fake::hold();
        Fake::clear_hold();
        assert!(!is_held::<Fake>());
    }

    #[test]
    fn a_blocked_thread_runs_again_after_a_wake() {
        started();
        Fake::block_current();
        assert_eq!(switches(), [IDLE_THREAD]);
        assert_eq!(state::<Fake>(0), State::Blocked);
        Fake::wake(0);
        Fake::yield_now();
        assert_eq!(switches(), [0]);
    }

    #[test]
    fn an_event_before_the_wait_is_not_lost() {
        started();
        Fake::notify(EVENT_KEY);
        assert!(Fake::wait_event(5));
        assert_eq!(switches(), []);
        Fake::return_event(EVENT_KEY);
        assert!(Fake::wait_event_kind(5, EVENT_KEY));
        assert!(!Fake::wait_event(0));
        assert_eq!(switches(), []);
        // Nothing happens, so idle runs until the time is up.
        Fake::wait_event(1);
        assert_eq!(switches(), [IDLE_THREAD]);
        assert_eq!(state::<Fake>(0), State::Blocked);
        tick();
        assert_eq!(switches(), [0]);
        assert!(ENABLED.get());
    }

    #[test]
    fn ticks_count_for_the_running_process() {
        started();
        tick();
        assert!(Fake::start_thread(0, 7, &program(0), 1));
        tick();
        tick();
        assert_eq!(TICKED.take(), [0]);
        assert_eq!(Fake::cpu_stats(), (3, 0));
    }

    #[test]
    fn a_damaged_stack_stops_the_machine_before_the_switch() {
        started();
        assert_eq!(spawn::<Fake>(entry), 1);
        unsafe { (context(0).stack as *mut usize).write(0) };
        assert!(catch_unwind(AssertUnwindSafe(Fake::yield_now)).is_err());
        assert_eq!(switches(), []);
    }
}
