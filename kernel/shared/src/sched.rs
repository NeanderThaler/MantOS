//! Which thread runs next, and how threads wait, wake up and end.
//!
//! [`Scheduler`] only decides. It never touches a register, a page table or an
//! interrupt flag. Each target keeps its saved registers in a context `C`,
//! performs the switches this returns, and must call every method with
//! interrupts disabled, because a timer interrupt also changes the table.
//!
//! The work for a decision does not depend on the number of threads.

use core::mem::MaybeUninit;
#[cfg(not(test))]
use core::sync::atomic::{AtomicU32, Ordering};

use crate::table::Table;

/// Kernel threads come first, then idle, then one thread for each process.
pub const KERNEL_THREADS: usize = 4;
pub const IDLE_THREAD: usize = KERNEL_THREADS;
pub const FIRST_PROCESS_THREAD: usize = IDLE_THREAD + 1;
/// Memory usually ends before this.
pub const MAX_PROCESSES: usize = 1 << 16;

const CHUNK: usize = 64;
const CHUNKS: usize = (FIRST_PROCESS_THREAD + MAX_PROCESSES).div_ceil(CHUNK);

pub const EVENT_KEY: u32 = 1;
pub const EVENT_NETWORK: u32 = 2;
pub const EVENT_PROCESS: u32 = 4;
pub const EVENT_MESSAGE: u32 = 8;
pub const EVENT_OTHER: u32 = 16;
pub const EVENT_ALL: u32 = 31;
const EVENT_KINDS: usize = 5;
const NO_PROGRAM: u32 = u32::MAX;

#[cfg(not(test))]
static CURRENT_PROGRAM: AtomicU32 = AtomicU32::new(NO_PROGRAM);
#[cfg(not(test))]
static CURRENT_PROGRAM_ID: AtomicU32 = AtomicU32::new(0);

/// Memory for more threads. See [`Scheduler::grow`].
pub type Threads<C> = [Thread<C>; CHUNK];

/// The state of a thread, and of the process it runs.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Empty,
    Ready,
    Running,
    Blocked,
    Exited,
}

pub struct Thread<C> {
    context: C,
    state: State,
    /// Whether it is in the list of the scheduler.
    listed: bool,
    id: u32,
    /// Neighbors in the list.
    next: Link,
    previous: Link,
    /// The first process-table record of the program, or `NO_PROGRAM`.
    program: u32,
    /// The program's PID, used instead of the additional thread's number.
    program_id: u32,
    /// The number of events of each kind when the thread last looked for them.
    seen: [u64; EVENT_KINDS],
    /// The event lists this thread belongs to.
    event_listed: u32,
    event_next: [Link; EVENT_KINDS],
    event_previous: [Link; EVENT_KINDS],
    /// The tick at which a listed, blocked thread continues without an event.
    deadline: u64,
}

/// A thread, or zero for none.
type Link = u32;

fn link(thread: usize) -> Link {
    thread as Link + 1
}

/// The target must save the registers of `from` and load those of `to`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Switch {
    pub from: usize,
    pub to: usize,
}

/// What a thread that asked to wait for an event has to do before it calls
/// [`Scheduler::take_event`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wait {
    /// Nothing: there was an event already.
    Continue,
    /// Let other threads run. The thread itself stays ready or is now blocked.
    Reschedule,
}

#[derive(Clone, Copy)]
struct EventList {
    first: Link,
    last: Link,
}

/// All zero at the start.
///
/// One list holds first the threads that can run, in turn, and then those that
/// wait for a time. Separate lists hold the threads interested in each event
/// kind. The running thread is not in any list, and neither is idle.
pub struct Scheduler<C: 'static> {
    threads: Table<Thread<C>, CHUNK, CHUNKS>,
    first: Link,
    last_ready: Link,
    last: Link,
    event_lists: [EventList; EVENT_KINDS],
    current: usize,
    started: bool,
    last_id: u32,
    ticks: u64,
    idle_ticks: u64,
    events: [u64; EVENT_KINDS],
    /// While this is not zero, the current thread goes on.
    holds: u32,
    /// A switch was refused because of a hold.
    switch_waits: bool,
}

impl<C: Copy> Scheduler<C> {
    pub const fn new() -> Self {
        Self {
            threads: Table::new(),
            first: 0,
            last_ready: 0,
            last: 0,
            event_lists: [EventList { first: 0, last: 0 }; EVENT_KINDS],
            current: 0,
            started: false,
            last_id: 0,
            ticks: 0,
            idle_ticks: 0,
            events: [0; EVENT_KINDS],
            holds: 0,
            switch_waits: false,
        }
    }

    /// Whether there is a place for this thread.
    pub fn has(&self, thread: usize) -> bool {
        thread < self.threads.len()
    }

    /// Adds places for threads. Returns `false` if there can be no more.
    pub fn grow(&mut self, memory: &'static mut MaybeUninit<Threads<C>>, context: C) -> bool {
        let places = memory.as_mut_ptr().cast::<Thread<C>>();
        for index in 0..CHUNK {
            let empty = Thread {
                context,
                state: State::Empty,
                listed: false,
                id: 0,
                program: NO_PROGRAM,
                program_id: 0,
                next: 0,
                previous: 0,
                seen: [0; EVENT_KINDS],
                event_listed: 0,
                event_next: [0; EVENT_KINDS],
                event_previous: [0; EVENT_KINDS],
                deadline: 0,
            };
            unsafe { places.add(index).write(empty) };
        }
        self.threads.grow(unsafe { memory.assume_init_mut() }).is_ok()
    }

    pub fn context(&mut self, thread: usize) -> &mut C {
        &mut self.threads[thread].context
    }

    pub fn state(&self, thread: usize) -> State {
        match self.threads.get(thread) {
            None => State::Empty,
            Some(thread) => thread.state,
        }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    /// The number of the running process, or `None` in a kernel thread.
    pub fn current_process(&self) -> Option<usize> {
        process_of(self.current).filter(|_| self.state(self.current) != State::Empty)
    }

    /// The first record of the running program, without searching the process table.
    pub fn current_program(&self) -> Option<usize> {
        #[cfg(not(test))]
        {
            let program = CURRENT_PROGRAM.load(Ordering::Acquire);
            return (program != NO_PROGRAM).then_some(program as usize);
        }
        #[cfg(test)]
        {
            let program = self.threads.get(self.current)?.program;
            (program != NO_PROGRAM).then_some(program as usize)
        }
    }

    fn publish_current(&self) {
        #[cfg(not(test))]
        {
            let entry = &self.threads[self.current];
            CURRENT_PROGRAM.store(entry.program, Ordering::Release);
            CURRENT_PROGRAM_ID.store(entry.program_id, Ordering::Release);
        }
    }

    /// Sets the program used by `current_program` while starting a user thread.
    pub fn set_program(&mut self, thread: usize, program: usize, id: u32) {
        let entry = &mut self.threads[thread];
        entry.program = program as u32;
        entry.program_id = id;
    }

    /// The PID of the running program, not of an additional thread.
    pub fn current_program_id(&self) -> Option<u32> {
        #[cfg(not(test))]
        {
            let program = CURRENT_PROGRAM.load(Ordering::Acquire);
            return (program != NO_PROGRAM)
                .then_some(CURRENT_PROGRAM_ID.load(Ordering::Acquire));
        }
        #[cfg(test)]
        {
            let thread = self.threads.get(self.current)?;
            (thread.program != NO_PROGRAM).then_some(thread.program_id)
        }
    }

    pub fn current_id(&self) -> u32 {
        self.threads.get(self.current).map_or(0, |thread| thread.id)
    }

    /// All ticks and those spent idle.
    pub fn ticks(&self) -> (u64, u64) {
        (self.ticks, self.idle_ticks)
    }

    /// A kernel thread that is unused or has ended.
    pub fn free_kernel_thread(&self) -> Option<usize> {
        (0..KERNEL_THREADS).find(|&thread| match self.state(thread) {
            State::Empty => true,
            State::Exited => !self.started || thread != self.current,
            _ => false,
        })
    }

    pub fn allocate_id(&mut self) -> u32 {
        self.last_id = self.last_id.checked_add(1).unwrap_or(1);
        self.last_id
    }

    // --- The list -------------------------------------------------------

    fn thread(&mut self, link: Link) -> &mut Thread<C> {
        &mut self.threads[link as usize - 1]
    }

    /// The thread behind another one, or the first behind none.
    fn behind(&self, link: Link) -> Link {
        match link {
            0 => self.first,
            link => self.threads[link as usize - 1].next,
        }
    }

    fn insert_behind(&mut self, previous: Link, thread: usize) {
        let (this, next) = (link(thread), self.behind(previous));
        let entry = &mut self.threads[thread];
        (entry.listed, entry.previous, entry.next) = (true, previous, next);
        self.connect(previous, this);
        self.connect(this, next);
    }

    fn remove(&mut self, thread: usize) {
        let entry = &mut self.threads[thread];
        if !entry.listed {
            return;
        }
        entry.listed = false;
        let (previous, next) = (entry.previous, entry.next);
        if self.last_ready == link(thread) {
            self.last_ready = previous;
        }
        self.connect(previous, next);
    }

    fn connect(&mut self, previous: Link, next: Link) {
        match previous {
            0 => self.first = next,
            previous => self.thread(previous).next = next,
        }
        match next {
            0 => self.last = previous,
            next => self.thread(next).previous = previous,
        }
    }

    fn line_up(&mut self, thread: usize) {
        self.remove(thread);
        self.threads[thread].state = State::Ready;
        self.insert_behind(self.last_ready, thread);
        self.last_ready = link(thread);
    }

    fn event_remove(&mut self, kind: usize, thread: usize) {
        let bit = 1 << kind;
        if self.threads[thread].event_listed & bit == 0 {
            return;
        }
        let entry = &mut self.threads[thread];
        entry.event_listed &= !bit;
        let (previous, next) = (entry.event_previous[kind], entry.event_next[kind]);
        match previous {
            0 => self.event_lists[kind].first = next,
            previous => self.threads[previous as usize - 1].event_next[kind] = next,
        }
        match next {
            0 => self.event_lists[kind].last = previous,
            next => self.threads[next as usize - 1].event_previous[kind] = previous,
        }
    }

    fn event_remove_all(&mut self, thread: usize) {
        for kind in 0..EVENT_KINDS {
            self.event_remove(kind, thread);
        }
    }

    fn event_insert_behind(&mut self, kind: usize, previous: Link, thread: usize) {
        let next = match previous {
            0 => self.event_lists[kind].first,
            previous => self.threads[previous as usize - 1].event_next[kind],
        };
        let this = link(thread);
        let entry = &mut self.threads[thread];
        entry.event_listed |= 1 << kind;
        entry.event_previous[kind] = previous;
        entry.event_next[kind] = next;
        match previous {
            0 => self.event_lists[kind].first = this,
            previous => self.threads[previous as usize - 1].event_next[kind] = this,
        }
        match next {
            0 => self.event_lists[kind].last = this,
            next => self.threads[next as usize - 1].event_previous[kind] = this,
        }
    }

    fn wake_waiter(&mut self, thread: usize) {
        self.event_remove_all(thread);
        self.line_up(thread);
    }

    // --------------------------------------------------------------------

    /// Makes a thread ready to run for the first time. Set its context first.
    pub fn make_ready(&mut self, thread: usize, id: u32) {
        let seen = self.events;
        let entry = &mut self.threads[thread];
        assert_eq!(entry.event_listed, 0);
        (entry.id, entry.seen, entry.state) = (id, seen, State::Ready);
        if thread != IDLE_THREAD {
            self.line_up(thread);
        }
    }

    /// Makes an ended thread available again. Returns `false` if it has not ended.
    pub fn release(&mut self, thread: usize, context: C) -> bool {
        if self.state(thread) != State::Exited {
            return false;
        }
        let entry = &mut self.threads[thread];
        (entry.state, entry.id, entry.program, entry.program_id, entry.context) =
            (State::Empty, 0, NO_PROGRAM, 0, context);
        true
    }

    /// Keeps this thread running without disabling timer interrupts.
    pub fn hold(&mut self) {
        self.holds += 1;
    }

    /// Ends one hold. Returns whether a switch has waited for the last one.
    pub fn release_hold(&mut self) -> bool {
        self.holds = self.holds.checked_sub(1).expect("no hold to release");
        self.holds == 0 && core::mem::take(&mut self.switch_waits)
    }

    /// Clears holds while containing a fault in the running thread.
    pub fn clear_hold(&mut self) {
        self.holds = 0;
    }

    /// Whether the current thread is in a no-switch section.
    pub fn is_held(&self) -> bool {
        self.holds != 0
    }

    fn check_not_held(&self, operation: &str) {
        assert_eq!(
            self.holds, 0,
            "cannot {operation} while a no-switch hold is active"
        );
    }

    /// Selects the first thread and starts the clock.
    pub fn start(&mut self) -> usize {
        self.started = true;
        (self.ticks, self.idle_ticks) = (0, 0);
        self.current = self.take_first().unwrap_or(IDLE_THREAD);
        self.threads[self.current].state = State::Running;
        self.publish_current();
        self.current
    }

    fn take_first(&mut self) -> Option<usize> {
        if self.last_ready == 0 {
            return None;
        }
        let thread = self.first as usize - 1;
        self.remove(thread);
        Some(thread)
    }

    /// Chooses the next thread in turn and marks it as running. The idle thread
    /// runs only if no other can, because it sleeps until the next interrupt.
    /// Returns `None` if the current one goes on.
    pub fn switch(&mut self) -> Option<Switch> {
        if self.holds != 0 {
            self.switch_waits = true;
            return None;
        }
        if !self.started {
            return None;
        }
        let from = self.current;
        if from != IDLE_THREAD && self.state(from) == State::Ready {
            // Something woke it before it stopped.
            self.remove(from);
            self.threads[from].state = State::Running;
        }
        let goes_on = self.threads[from].state == State::Running;
        let to = match self.take_first() {
            Some(to) => to,
            None if goes_on => return None,
            None => IDLE_THREAD,
        };
        if from == IDLE_THREAD {
            self.threads[from].state = State::Ready;
        } else if goes_on {
            self.line_up(from);
        }
        self.threads[to].state = State::Running;
        self.current = to;
        self.publish_current();
        Some(Switch { from, to })
    }

    /// Stops the current thread until [`wake`](Self::wake). Reschedule next.
    pub fn block_current(&mut self) {
        self.check_not_held("block the current thread");
        let thread = &mut self.threads[self.current];
        if thread.state == State::Running {
            thread.state = State::Blocked;
        }
    }

    pub fn wake(&mut self, thread: usize) {
        if self.state(thread) == State::Blocked {
            self.event_remove_all(thread);
            self.line_up(thread);
        }
    }

    /// Ends a thread. Tells the others, which may wait for it.
    pub fn end(&mut self, thread: usize) {
        if thread == self.current {
            self.check_not_held("end the current thread");
        }
        if self.state(thread) != State::Empty {
            self.remove(thread);
            self.event_remove_all(thread);
            self.threads[thread].state = State::Exited;
        }
        self.notify(EVENT_PROCESS);
    }

    /// Tells the threads interested in one event kind that it may have changed.
    pub fn notify(&mut self, kind: u32) {
        assert_ne!(kind, 0);
        assert_eq!(kind & (kind - 1), 0, "notify one kind at a time");
        let kind = kind.trailing_zeros() as usize;
        self.events[kind] = self.events[kind].wrapping_add(1);
        let mut place = self.event_lists[kind].first;
        while place != 0 {
            let thread = place as usize - 1;
            let next = self.threads[thread].event_next[kind];
            if self.threads[thread].state == State::Blocked {
                self.wake_waiter(thread);
            } else {
                self.event_remove_all(thread);
            }
            place = next;
        }
    }

    fn pending(&self, thread: usize, mask: u32) -> u32 {
        let mut pending = 0;
        for kind in 0..EVENT_KINDS {
            let bit = 1 << kind;
            if mask & bit != 0 && self.threads[thread].seen[kind] != self.events[kind] {
                pending |= bit;
            }
        }
        pending
    }

    /// Lets the current thread sleep until any event or for a number of ticks.
    pub fn wait_event(&mut self, ticks: u32) -> Wait {
        self.wait_event_kind(ticks, EVENT_ALL)
    }

    /// Lets the current thread sleep until one of `mask` or for a number of ticks.
    pub fn wait_event_kind(&mut self, ticks: u32, mask: u32) -> Wait {
        let current = self.current;
        let mask = mask & EVENT_ALL;
        let deadline = self.ticks + u64::from(ticks);
        let pending = self.pending(current, mask);
        let sleeping = ticks != 0
            && self.threads[current].state == State::Running
            && pending == 0;
        if sleeping {
            self.check_not_held("sleep the current thread");
        }
        if pending != 0 {
            return Wait::Continue;
        }
        if ticks != 0 && self.threads[current].state == State::Running {
            let thread = &mut self.threads[current];
            thread.state = State::Blocked;
            thread.deadline = deadline;
            // Most waits are equally long, so the place is near the end.
            let mut place = self.last;
            while place != self.last_ready && self.thread(place).deadline > deadline {
                place = self.thread(place).previous;
            }
            self.insert_behind(place, current);
            for kind in 0..EVENT_KINDS {
                if mask & (1 << kind) != 0 {
                    self.event_insert_behind(kind, self.event_lists[kind].last, current);
                }
            }
        }
        Wait::Reschedule
    }

    /// Reports and clears the events of the current thread in `mask`.
    pub fn take_event(&mut self, mask: u32) -> u32 {
        let current = self.current;
        let mut happened = 0;
        for kind in 0..EVENT_KINDS {
            let bit = 1 << kind;
            if mask & bit == 0 {
                continue;
            }
            let seen = core::mem::replace(&mut self.threads[current].seen[kind], self.events[kind]);
            if seen != self.events[kind] {
                happened |= bit;
            }
        }
        happened
    }

    /// Hands back events that a kernel function used up for the current process.
    pub fn return_event(&mut self, mask: u32) {
        for kind in 0..EVENT_KINDS {
            if mask & (1 << kind) != 0 {
                self.threads[self.current].seen[kind] = self.events[kind].wrapping_sub(1);
            }
        }
    }

    /// Counts one tick and ends waits whose time is up. Returns the process that
    /// used the tick. Reschedule next.
    pub fn tick(&mut self) -> Option<usize> {
        if !self.started {
            return None;
        }
        self.ticks += 1;
        let now = self.ticks;
        loop {
            let next = self.behind(self.last_ready);
            if next == 0 || self.thread(next).deadline > now {
                break;
            }
            self.event_remove_all(next as usize - 1);
            self.thread(next).state = State::Ready;
            self.last_ready = next;
        }
        if self.current == IDLE_THREAD {
            self.idle_ticks += 1;
            return None;
        }
        process_of(self.current).filter(|_| self.state(self.current) == State::Running)
    }
}

impl<C: Copy> Default for Scheduler<C> {
    fn default() -> Self {
        Self::new()
    }
}

/// How many bytes of its stack a thread used at most. Stacks start as zeros above the
/// guard word.
///
/// # Safety
/// `stack` is the lowest address of a readable stack of `size` bytes.
pub unsafe fn used_stack(stack: *const usize, size: usize) -> usize {
    let words = size / size_of::<usize>();
    let unused = (1..words).take_while(|&word| unsafe { stack.add(word).read() } == 0).count();
    size - (unused + 1) * size_of::<usize>()
}

#[cfg(not(test))]
pub fn current_program() -> Option<usize> {
    let program = CURRENT_PROGRAM.load(Ordering::Acquire);
    (program != NO_PROGRAM).then_some(program as usize)
}

#[cfg(not(test))]
pub fn current_program_id() -> Option<u32> {
    let program = CURRENT_PROGRAM.load(Ordering::Acquire);
    (program != NO_PROGRAM).then_some(CURRENT_PROGRAM_ID.load(Ordering::Acquire))
}

fn process_of(thread: usize) -> Option<usize> {
    thread.checked_sub(FIRST_PROCESS_THREAD)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    #[test]
    fn the_deepest_use_of_a_stack_is_found() {
        let word = size_of::<usize>();
        let mut stack = [0usize; 64];
        stack[0] = 0x5afe;
        assert_eq!(unsafe { used_stack(stack.as_ptr(), 64 * word) }, 0);
        // Zeros further up belong to the used part.
        stack[63] = 1;
        stack[40] = 1;
        assert_eq!(unsafe { used_stack(stack.as_ptr(), 64 * word) }, 24 * word);
        stack[1] = 1;
        assert_eq!(unsafe { used_stack(stack.as_ptr(), 64 * word) }, 63 * word);
    }

    fn grown(chunks: usize) -> Scheduler<()> {
        let mut scheduler = Scheduler::new();
        for _ in 0..chunks {
            assert!(scheduler.grow(Box::leak(Box::new(MaybeUninit::uninit())), ()));
        }
        scheduler
    }

    /// The given threads have started, and thread 0 is running.
    fn running(others: &[usize]) -> Scheduler<()> {
        let mut scheduler = grown(1);
        scheduler.make_ready(0, 1);
        scheduler.make_ready(IDLE_THREAD, 0);
        assert_eq!(scheduler.start(), 0);
        for &thread in others {
            scheduler.make_ready(thread, thread as u32);
        }
        scheduler
    }

    /// Lets the current thread wait, and returns the next one.
    fn wait(scheduler: &mut Scheduler<()>, ticks: u32) -> usize {
        scheduler.take_event(EVENT_ALL);
        assert_eq!(scheduler.wait_event(ticks), Wait::Reschedule);
        scheduler.switch().map_or(scheduler.current(), |switch| switch.to)
    }

    #[test]
    fn ready_threads_take_turns_before_idle() {
        let mut scheduler = running(&[1, 5]);
        let order: [usize; 4] = core::array::from_fn(|_| scheduler.switch().unwrap().to);
        assert_eq!(order, [1, 5, 0, 1]);
    }

    #[test]
    fn idle_runs_only_when_nothing_else_can() {
        let mut scheduler = running(&[]);
        // Idle would sleep until the next tick although this thread has work.
        assert_eq!(scheduler.switch(), None);
        assert_eq!(scheduler.state(0), State::Running);
        scheduler.block_current();
        assert_eq!(scheduler.switch().unwrap().to, IDLE_THREAD);
        assert_eq!(scheduler.state(0), State::Blocked);
        assert_eq!(scheduler.switch(), None);
        scheduler.wake(0);
        assert_eq!(scheduler.switch().unwrap().to, 0);
        // Waking idle would put it in the list.
        scheduler.wake(IDLE_THREAD);
        assert_eq!(scheduler.first, 0);
    }

    #[test]
    fn nothing_is_switched_or_counted_before_the_start() {
        let mut scheduler = Scheduler::<()>::new();
        assert_eq!((scheduler.current_id(), scheduler.current_process()), (0, None));
        assert_eq!(scheduler.state(MAX_PROCESSES), State::Empty);
        scheduler.notify(EVENT_OTHER);
        assert!(!scheduler.has(1) && scheduler.free_kernel_thread() == Some(0));
        scheduler = grown(1);
        scheduler.make_ready(1, 1);
        assert_eq!((scheduler.switch(), scheduler.tick()), (None, None));
        assert_eq!(scheduler.ticks(), (0, 0));
        assert_eq!(scheduler.start(), 1);
    }

    #[test]
    fn a_new_scheduler_is_all_zero_and_can_hold_every_process() {
        static SCHEDULER: Scheduler<u64> = Scheduler::new();
        let size = size_of_val(&SCHEDULER);
        let bytes = unsafe { core::slice::from_raw_parts((&raw const SCHEDULER).cast::<u8>(), size) };
        assert!(bytes.iter().all(|byte| *byte == 0));

        let mut scheduler = grown(CHUNKS);
        assert!(scheduler.has(FIRST_PROCESS_THREAD + MAX_PROCESSES - 1));
        assert!(!scheduler.grow(Box::leak(Box::new(MaybeUninit::uninit())), ()));
        scheduler.make_ready(FIRST_PROCESS_THREAD + MAX_PROCESSES - 1, 9);
        assert_eq!(scheduler.start(), FIRST_PROCESS_THREAD + MAX_PROCESSES - 1);
        assert_eq!(scheduler.current_process(), Some(MAX_PROCESSES - 1));
    }

    #[test]
    fn events_and_deadlines_wake_only_threads_that_wait_for_them() {
        let (two, three) = (FIRST_PROCESS_THREAD, FIRST_PROCESS_THREAD + 1);
        let mut scheduler = running(&[1, two, three]);
        assert_eq!(wait(&mut scheduler, 9), 1);
        assert_eq!(wait(&mut scheduler, 1), two);
        scheduler.block_current();
        assert_eq!(scheduler.switch().unwrap().to, three);
        scheduler.tick();
        let states = [0, 1, two].map(|thread| scheduler.state(thread));
        assert_eq!(states, [State::Blocked, State::Ready, State::Blocked]);
        assert_eq!(scheduler.switch().unwrap().to, 1);
        assert_eq!(scheduler.take_event(EVENT_ALL), 0, "its time was up");
        scheduler.notify(EVENT_OTHER);
        // This thread waits for the end of a process, not for events.
        assert_eq!(
            [0, two].map(|thread| scheduler.state(thread)),
            [State::Ready, State::Blocked]
        );
        scheduler.wake(two);
        let order: [usize; 3] = core::array::from_fn(|_| scheduler.switch().unwrap().to);
        assert_eq!(order, [three, 0, two]);
        assert_ne!(scheduler.take_event(EVENT_ALL), 0);
    }

    #[test]
    fn one_event_wakes_all_threads_waiting_for_it() {
        let (first, second) = (FIRST_PROCESS_THREAD, FIRST_PROCESS_THREAD + 1);
        let mut scheduler = running(&[first, second]);
        assert_eq!(scheduler.switch().unwrap().to, first);
        assert_eq!(scheduler.wait_event_kind(100, EVENT_MESSAGE), Wait::Reschedule);
        assert_eq!(scheduler.switch().unwrap().to, second);
        assert_eq!(scheduler.wait_event_kind(100, EVENT_MESSAGE), Wait::Reschedule);
        assert_eq!(scheduler.switch().unwrap().to, IDLE_THREAD);
        scheduler.notify(EVENT_MESSAGE);
        assert_eq!(scheduler.state(first), State::Ready);
        assert_eq!(scheduler.state(second), State::Ready);
    }

    #[test]
    fn selective_waits_keep_other_event_kinds() {
        let mut scheduler = running(&[]);
        scheduler.notify(EVENT_NETWORK);
        assert_eq!(scheduler.wait_event_kind(100, EVENT_KEY), Wait::Reschedule);
        scheduler.notify(EVENT_PROCESS);
        assert_eq!(scheduler.state(0), State::Blocked);
        scheduler.notify(EVENT_KEY);
        assert_eq!(scheduler.state(0), State::Ready);
        assert_eq!(scheduler.switch(), None);
        assert_eq!(scheduler.take_event(EVENT_KEY), EVENT_KEY);
        assert_eq!(scheduler.take_event(EVENT_NETWORK), EVENT_NETWORK);
        assert_eq!(scheduler.wait_event_kind(100, 0), Wait::Reschedule);
        assert_eq!(scheduler.state(0), State::Blocked);
    }

    #[test]
    fn repeated_events_of_one_kind_are_not_coalesced() {
        let mut scheduler = running(&[]);
        assert_eq!(scheduler.wait_event_kind(100, EVENT_KEY), Wait::Reschedule);
        scheduler.notify(EVENT_KEY);
        assert_eq!(scheduler.switch(), None);
        assert_eq!(scheduler.take_event(EVENT_KEY), EVENT_KEY);
        scheduler.notify(EVENT_KEY);
        assert_eq!(scheduler.wait_event_kind(100, EVENT_KEY), Wait::Continue);
        assert_eq!(scheduler.take_event(EVENT_KEY), EVENT_KEY);
    }

    #[test]
    fn an_event_before_the_wait_is_not_missed() {
        let mut scheduler = running(&[]);
        scheduler.notify(EVENT_OTHER);
        assert_eq!(scheduler.wait_event(100), Wait::Continue);
        assert_ne!(scheduler.take_event(EVENT_ALL), 0);
        // Without a time it only lets others run.
        assert_eq!(scheduler.wait_event(0), Wait::Reschedule);
        assert_eq!(scheduler.state(0), State::Running);
        scheduler.return_event(EVENT_ALL);
        assert_eq!(scheduler.wait_event(2), Wait::Continue);
        assert_eq!(wait(&mut scheduler, 2), IDLE_THREAD);
        scheduler.tick();
        assert_eq!(scheduler.state(0), State::Blocked);
        scheduler.tick();
        assert_eq!(scheduler.switch().unwrap().to, 0);
        assert_eq!(scheduler.take_event(EVENT_ALL), 0);
    }

    #[test]
    fn a_thread_that_is_woken_before_it_stops_goes_on() {
        let mut scheduler = running(&[]);
        assert_eq!(scheduler.wait_event(5), Wait::Reschedule);
        scheduler.notify(EVENT_OTHER);
        assert_eq!(scheduler.switch(), None);
        assert_eq!((scheduler.state(0), scheduler.first), (State::Running, 0));
        scheduler.block_current();
        scheduler.wake(0);
        scheduler.make_ready(1, 1);
        assert_eq!(scheduler.switch(), Some(Switch { from: 0, to: 1 }));
        assert_eq!(scheduler.switch(), Some(Switch { from: 1, to: 0 }));
    }

    #[test]
    fn ticks_are_charged_to_the_running_process() {
        let mut scheduler = running(&[FIRST_PROCESS_THREAD + 3]);
        assert_eq!(scheduler.tick(), None);
        scheduler.switch();
        assert_eq!(scheduler.current_process(), Some(3));
        assert_eq!(scheduler.tick(), Some(3));
        scheduler.end(FIRST_PROCESS_THREAD + 3);
        assert_eq!(scheduler.tick(), None);
        scheduler.switch();
        scheduler.block_current();
        scheduler.switch();
        scheduler.tick();
        assert_eq!(scheduler.ticks(), (4, 1));
    }

    #[test]
    fn threads_are_reused_only_after_they_ended() {
        let others: [usize; KERNEL_THREADS - 1] = core::array::from_fn(|i| i + 1);
        let mut scheduler = running(&others);
        assert_eq!(scheduler.free_kernel_thread(), None);
        assert!(!scheduler.release(1, ()));
        scheduler.end(1);
        assert_eq!(scheduler.free_kernel_thread(), Some(1));
        scheduler.end(0);
        scheduler.make_ready(1, 2);
        // The current thread still uses its stack.
        assert_eq!(scheduler.free_kernel_thread(), None);
        scheduler.switch();
        assert_eq!(scheduler.free_kernel_thread(), Some(0));
        assert!(scheduler.release(0, ()));
        assert_eq!(scheduler.state(0), State::Empty);
    }

    #[test]
    fn a_tick_wakes_a_waiter_while_holding_but_does_not_switch() {
        let mut scheduler = running(&[1]);
        assert_eq!(scheduler.wait_event(1), Wait::Reschedule);
        scheduler.hold();
        scheduler.tick();
        assert_eq!(scheduler.state(0), State::Ready);
        assert_eq!(scheduler.switch(), None);
        assert!(scheduler.release_hold());
        assert_eq!(scheduler.switch(), Some(Switch { from: 0, to: 1 }));
    }

    #[test]
    fn only_the_last_release_switches_and_only_if_a_switch_waits() {
        let mut scheduler = running(&[1]);
        scheduler.hold();
        scheduler.hold();
        assert_eq!(scheduler.switch(), None);
        assert!(!scheduler.release_hold());
        assert!(scheduler.release_hold());
        scheduler.hold();
        assert!(!scheduler.release_hold(), "a short hold must not cost the rest of the time slice");
    }

    #[test]
    #[should_panic(expected = "cannot block the current thread while a no-switch hold is active")]
    fn blocking_while_held_is_an_error() {
        let mut scheduler = running(&[]);
        scheduler.hold();
        scheduler.block_current();
    }

    #[test]
    #[should_panic(expected = "cannot sleep the current thread while a no-switch hold is active")]
    fn sleeping_while_held_is_an_error() {
        let mut scheduler = running(&[]);
        scheduler.hold();
        let _ = scheduler.wait_event(1);
    }

    #[test]
    #[should_panic(expected = "cannot end the current thread while a no-switch hold is active")]
    fn ending_current_while_held_is_an_error() {
        let mut scheduler = running(&[]);
        scheduler.hold();
        scheduler.end(0);
    }

    #[test]
    fn ending_another_thread_is_allowed_while_held() {
        let mut scheduler = running(&[1]);
        scheduler.hold();
        scheduler.end(1);
        assert_eq!(scheduler.state(1), State::Exited);
        scheduler.release_hold();
    }

    /// The same rules without any cleverness.
    struct Model {
        ready: Vec<usize>,
        /// Deadline, thread, and event mask, in wait insertion order.
        waiting: Vec<(u64, usize, u32)>,
        blocked: Vec<usize>,
        seen: Vec<[u64; EVENT_KINDS]>,
        events: [u64; EVENT_KINDS],
        current: Option<usize>,
        ticks: u64,
    }

    impl Default for Model {
        fn default() -> Self {
            Self {
                ready: Vec::new(),
                waiting: Vec::new(),
                blocked: Vec::new(),
                seen: std::vec![[0; EVENT_KINDS]; CHUNK],
                events: [0; EVENT_KINDS],
                current: None,
                ticks: 0,
            }
        }
    }

    impl Model {
        fn wake_all(&mut self, until: u64) {
            let mut due: Vec<(u64, usize)> = self
                .waiting
                .iter()
                .filter(|wait| wait.0 <= until)
                .map(|wait| (wait.0, wait.1))
                .collect();
            due.sort_by_key(|wait| wait.0);
            for (_, thread) in due {
                let place = self.waiting.iter().position(|wait| wait.1 == thread).unwrap();
                self.ready.push(self.waiting.remove(place).1);
            }
        }

        fn forget(&mut self, thread: usize) {
            self.ready.retain(|&other| other != thread);
            self.waiting.retain(|wait| wait.1 != thread);
            self.blocked.retain(|&other| other != thread);
        }

        fn threads(&self) -> Vec<usize> {
            let waiting = self.waiting.iter().map(|wait| wait.1);
            let queued = self.ready.iter().copied().chain(waiting);
            queued.chain(self.blocked.iter().copied()).chain(self.current).collect()
        }

        fn notify(&mut self, kind: u32) {
            let index = kind.trailing_zeros() as usize;
            self.events[index] = self.events[index].wrapping_add(1);
            let bit = 1 << index;
            let mut index = 0;
            while index < self.waiting.len() {
                if self.waiting[index].2 & bit != 0 {
                    self.ready.push(self.waiting.remove(index).1);
                } else {
                    index += 1;
                }
            }
        }

        fn pending(&self, thread: usize, mask: u32) -> u32 {
            let mut pending = 0;
            for kind in 0..EVENT_KINDS {
                let bit = 1 << kind;
                if mask & bit != 0 && self.seen[thread][kind] != self.events[kind] {
                    pending |= bit;
                }
            }
            pending
        }

        fn take(&mut self, thread: usize, mask: u32) -> u32 {
            let mut happened = 0;
            for kind in 0..EVENT_KINDS {
                let bit = 1 << kind;
                if mask & bit != 0 {
                    if self.seen[thread][kind] != self.events[kind] {
                        happened |= bit;
                    }
                    self.seen[thread][kind] = self.events[kind];
                }
            }
            happened
        }

        fn switch(&mut self) {
            self.ready.extend(self.current);
            self.current = (!self.ready.is_empty()).then(|| self.ready.remove(0));
        }
    }

    fn compare(scheduler: &mut Scheduler<()>, model: &mut Model) {
        let mut listed = Vec::new();
        let (mut previous, mut next) = (0, scheduler.first);
        let mut ready = 0;
        while next != 0 {
            listed.push(next as usize - 1);
            assert_eq!(scheduler.thread(next).previous, previous);
            assert!(scheduler.thread(next).listed);
            previous = next;
            if next == scheduler.last_ready {
                ready = listed.len();
            }
            next = scheduler.behind(next);
        }
        assert_eq!(scheduler.last, previous);
        let mut waiting = model.waiting.clone();
        waiting.sort_by_key(|wait| wait.0);
        assert_eq!(listed[..ready], model.ready);
        assert!(listed[ready..].iter().eq(waiting.iter().map(|wait| &wait.1)));
        assert_eq!(scheduler.current(), model.current.unwrap_or(IDLE_THREAD));
        for (threads, state) in [(&model.ready, State::Ready), (&model.blocked, State::Blocked)] {
            assert!(threads.iter().all(|&thread| scheduler.state(thread) == state));
        }
        assert!(listed[ready..].iter().all(|&thread| scheduler.state(thread) == State::Blocked));
        for kind in 0..EVENT_KINDS {
            let bit = 1 << kind;
            let mut actual = Vec::new();
            let (mut previous, mut place) = (0, scheduler.event_lists[kind].first);
            while place != 0 {
                let thread = place as usize - 1;
                assert_eq!(scheduler.threads[thread].event_previous[kind], previous);
                assert_ne!(scheduler.threads[thread].event_listed & bit, 0);
                actual.push(thread);
                previous = place;
                place = scheduler.threads[thread].event_next[kind];
            }
            assert_eq!(scheduler.event_lists[kind].last, previous);
            let mut expected: Vec<usize> = model
                .waiting
                .iter()
                .filter(|wait| wait.2 & bit != 0)
                .map(|wait| wait.1)
                .collect();
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn many_random_steps_match_a_simple_model() {
        let mut random = 0x1234_5678_9abc_def1u64;
        let mut choose = |limit: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random >> 20) as usize % limit
        };
        for threads in [3, 20, CHUNK - 1] {
            let mut scheduler = running(&[]);
            let mut model = Model { current: Some(0), ..Model::default() };
            for _ in 0..30_000 {
                let thread = Some(choose(threads)).filter(|&thread| thread != IDLE_THREAD);
                match choose(10) {
                    0 | 1 => {
                        scheduler.tick();
                        model.ticks += 1;
                        model.wake_all(model.ticks);
                    }
                    2 => {
                        let kind = 1 << choose(EVENT_KINDS);
                        scheduler.notify(kind);
                        model.notify(kind);
                    }
                    3 => {
                        if let Some(thread) = thread.filter(|thread| !model.threads().contains(thread)) {
                            scheduler.make_ready(thread, 1);
                            model.seen[thread] = model.events;
                            model.ready.push(thread);
                        }
                    }
                    4 => {
                        if let Some(thread) = thread.filter(|thread| model.threads().contains(thread)) {
                            scheduler.end(thread);
                            model.forget(thread);
                            model.notify(EVENT_PROCESS);
                            if model.current == Some(thread) {
                                model.current = None;
                                scheduler.switch();
                                model.switch();
                            }
                            assert!(scheduler.release(thread, ()));
                        }
                    }
                    5 => {
                        if let Some(thread) = thread {
                            scheduler.wake(thread);
                            let waits = model.blocked.contains(&thread)
                                || model.waiting.iter().any(|wait| wait.1 == thread);
                            if waits {
                                model.forget(thread);
                                model.ready.push(thread);
                            }
                        }
                    }
                    6 => {
                        scheduler.switch();
                        model.switch();
                    }
                    7 => {
                        let Some(current) = model.current else { continue };
                        scheduler.block_current();
                        model.blocked.push(current);
                        model.current = None;
                        scheduler.switch();
                        model.switch();
                    }
                    choice => {
                        let Some(current) = model.current else { continue };
                        let ticks = 1 + choose(30) as u32;
                        let mask = if choice == 8 {
                            EVENT_ALL
                        } else {
                            choose(EVENT_ALL as usize + 1) as u32
                        };
                        let pending = model.pending(current, mask);
                        let expected = if pending != 0 { Wait::Continue } else { Wait::Reschedule };
                        let result = if choice == 8 {
                            scheduler.wait_event(ticks)
                        } else {
                            scheduler.wait_event_kind(ticks, mask)
                        };
                        assert_eq!(result, expected);
                        if pending != 0 {
                            let happened = if choice == 8 {
                                scheduler.take_event(EVENT_ALL)
                            } else {
                                scheduler.take_event(mask)
                            };
                            assert_eq!(happened, pending);
                            assert_eq!(model.take(current, mask), pending);
                            continue;
                        }
                        model.waiting.push((model.ticks + u64::from(ticks), current, mask));
                        model.current = None;
                        scheduler.switch();
                        model.switch();
                    }
                }
                compare(&mut scheduler, &mut model);
            }
        }
    }
}
