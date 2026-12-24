//! Which thread runs next, and how threads wait, wake up and end.
//!
//! [`Scheduler`] only decides. It never touches a register, a page table or an
//! interrupt flag. Each target keeps its saved registers in a context `C`,
//! performs the switches this returns, and must call every method with
//! interrupts disabled, because a timer interrupt also changes the table.
//!
//! The work for a decision does not depend on the number of threads.

use core::mem::MaybeUninit;

use crate::table::Table;

/// Kernel threads come first, then idle, then one thread for each process.
pub const KERNEL_THREADS: usize = 4;
pub const IDLE_THREAD: usize = KERNEL_THREADS;
pub const FIRST_PROCESS_THREAD: usize = IDLE_THREAD + 1;
/// Memory usually ends before this.
pub const MAX_PROCESSES: usize = 1 << 16;

const CHUNK: usize = 128;
const CHUNKS: usize = (FIRST_PROCESS_THREAD + MAX_PROCESSES).div_ceil(CHUNK);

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
    /// The number of events when the thread last looked for them, and when it
    /// began to wait.
    seen: u64,
    waits_since: u64,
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

/// All zero at the start.
///
/// One list holds first the threads that can run, in turn, and then those that
/// wait for an event or a time, the earliest first. An event reaches all of them
/// by moving the border between both parts. The running thread is not in it, and
/// neither is idle.
pub struct Scheduler<C: 'static> {
    threads: Table<Thread<C>, CHUNK, CHUNKS>,
    first: Link,
    last_ready: Link,
    last: Link,
    current: usize,
    started: bool,
    last_id: u32,
    ticks: u64,
    idle_ticks: u64,
    events: u64,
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
            current: 0,
            started: false,
            last_id: 0,
            ticks: 0,
            idle_ticks: 0,
            events: 0,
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
                next: 0,
                previous: 0,
                seen: 0,
                waits_since: 0,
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
            // An event has reached it, but it has not run since.
            Some(thread)
                if thread.state == State::Blocked
                    && thread.listed
                    && thread.waits_since != self.events =>
            {
                State::Ready
            }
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

    // --------------------------------------------------------------------

    /// Makes a thread ready to run for the first time. Set its context first.
    pub fn make_ready(&mut self, thread: usize, id: u32) {
        let seen = self.events;
        let entry = &mut self.threads[thread];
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
        (entry.state, entry.id, entry.context) = (State::Empty, 0, context);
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
            self.threads[thread].state = State::Exited;
        }
        self.notify();
    }

    /// Tells every thread that something may have changed: input, output,
    /// network traffic, or the start or end of a process. Threads look for
    /// themselves.
    pub fn notify(&mut self) {
        self.events += 1;
        self.last_ready = self.last;
    }

    /// Lets the current thread sleep until an event or for a number of ticks,
    /// unless there was an event since it last waited. That way none is missed
    /// between looking for work and waiting.
    pub fn wait_event(&mut self, ticks: u32) -> Wait {
        let (current, events) = (self.current, self.events);
        let deadline = self.ticks + u64::from(ticks);
        let sleeping = ticks != 0
            && self.threads[current].state == State::Running
            && self.threads[current].seen == events;
        if sleeping {
            self.check_not_held("sleep the current thread");
        }
        let thread = &mut self.threads[current];
        if thread.seen != events {
            return Wait::Continue;
        }
        if ticks != 0 && thread.state == State::Running {
            thread.state = State::Blocked;
            (thread.waits_since, thread.deadline) = (events, deadline);
            // Most waits are equally long, so the place is near the end.
            let mut place = self.last;
            while place != self.last_ready && self.thread(place).deadline > deadline {
                place = self.thread(place).previous;
            }
            self.insert_behind(place, current);
        }
        Wait::Reschedule
    }

    /// Reports and clears the event of the current thread.
    pub fn take_event(&mut self) -> bool {
        let events = self.events;
        core::mem::replace(&mut self.threads[self.current].seen, events) != events
    }

    /// Hands an event back that a kernel function used up while waiting for
    /// something else on behalf of the current process.
    pub fn return_event(&mut self) {
        self.threads[self.current].seen = self.events.wrapping_sub(1);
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
        scheduler.take_event();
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
        scheduler.notify();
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
        assert!(!scheduler.take_event(), "its time was up");
        scheduler.notify();
        // The third thread waits for the end of a process, not for events.
        assert_eq!([0, two].map(|thread| scheduler.state(thread)), [State::Ready, State::Blocked]);
        scheduler.wake(two);
        let order: [usize; 3] = core::array::from_fn(|_| scheduler.switch().unwrap().to);
        assert_eq!(order, [three, 0, two]);
        assert!(scheduler.take_event());
    }

    #[test]
    fn an_event_before_the_wait_is_not_missed() {
        let mut scheduler = running(&[]);
        scheduler.notify();
        assert_eq!(scheduler.wait_event(100), Wait::Continue);
        assert!(scheduler.take_event());
        // Without a time it only lets others run.
        assert_eq!(scheduler.wait_event(0), Wait::Reschedule);
        assert_eq!(scheduler.state(0), State::Running);
        scheduler.return_event();
        assert_eq!(scheduler.wait_event(2), Wait::Continue);
        assert_eq!(wait(&mut scheduler, 2), IDLE_THREAD);
        scheduler.tick();
        assert_eq!(scheduler.state(0), State::Blocked);
        scheduler.tick();
        assert_eq!(scheduler.switch().unwrap().to, 0);
        assert!(!scheduler.take_event());
    }

    #[test]
    fn a_thread_that_is_woken_before_it_stops_goes_on() {
        let mut scheduler = running(&[]);
        assert_eq!(scheduler.wait_event(5), Wait::Reschedule);
        scheduler.notify();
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
    #[derive(Default)]
    struct Model {
        ready: Vec<usize>,
        /// Threads with the end of their wait, in the order in which they began.
        waiting: Vec<(u64, usize)>,
        blocked: Vec<usize>,
        unseen: Vec<usize>,
        current: Option<usize>,
        ticks: u64,
    }

    impl Model {
        fn wake_all(&mut self, until: u64) {
            self.waiting.sort_by_key(|wait| wait.0);
            while self.waiting.first().is_some_and(|wait| wait.0 <= until) {
                self.ready.push(self.waiting.remove(0).1);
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

        fn notify(&mut self) {
            self.wake_all(u64::MAX);
            self.unseen = (0..CHUNK).collect();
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
        model.waiting.sort_by_key(|wait| wait.0);
        assert_eq!(listed[..ready], model.ready);
        assert!(listed[ready..].iter().eq(model.waiting.iter().map(|wait| &wait.1)));
        assert_eq!(scheduler.current(), model.current.unwrap_or(IDLE_THREAD));
        for (threads, state) in [(&model.ready, State::Ready), (&model.blocked, State::Blocked)] {
            assert!(threads.iter().all(|&thread| scheduler.state(thread) == state));
        }
        assert!(listed[ready..].iter().all(|&thread| scheduler.state(thread) == State::Blocked));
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
                match choose(9) {
                    0 | 1 => {
                        scheduler.tick();
                        model.ticks += 1;
                        model.wake_all(model.ticks);
                    }
                    2 => {
                        scheduler.notify();
                        model.notify();
                    }
                    3 => {
                        if let Some(thread) = thread.filter(|thread| !model.threads().contains(thread)) {
                            scheduler.make_ready(thread, 1);
                            model.unseen.retain(|&other| other != thread);
                            model.ready.push(thread);
                        }
                    }
                    4 => {
                        if let Some(thread) = thread.filter(|thread| model.threads().contains(thread)) {
                            scheduler.end(thread);
                            model.forget(thread);
                            if model.current == Some(thread) {
                                model.current = None;
                                model.notify();
                                scheduler.switch();
                                model.switch();
                            } else {
                                model.notify();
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
                    choice => {
                        let Some(current) = model.current else { continue };
                        if choice == 7 {
                            scheduler.block_current();
                            model.blocked.push(current);
                        } else {
                            let ticks = 1 + choose(30) as u32;
                            let unseen = model.unseen.contains(&current);
                            let expected = if unseen { Wait::Continue } else { Wait::Reschedule };
                            assert_eq!(scheduler.wait_event(ticks), expected);
                            if unseen {
                                assert!(scheduler.take_event());
                                model.unseen.retain(|&other| other != current);
                                continue;
                            }
                            model.waiting.push((model.ticks + u64::from(ticks), current));
                        }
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
