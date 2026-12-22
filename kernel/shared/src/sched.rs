//! Which thread runs next, and how threads wait, wake up and end.
//!
//! [`Scheduler`] only decides. It never touches a register, a page table or an
//! interrupt flag. Each target keeps its saved registers in a context `C`,
//! performs the switches this returns, and must call every method with
//! interrupts disabled, because a timer interrupt also changes the table.

/// Kernel threads come first, then one thread for each process, then idle.
pub const KERNEL_THREADS: usize = 2;
pub const MAX_PROCESSES: usize = 16;
pub const FIRST_PROCESS_THREAD: usize = KERNEL_THREADS;
pub const IDLE_THREAD: usize = KERNEL_THREADS + MAX_PROCESSES;
pub const MAX_THREADS: usize = IDLE_THREAD + 1;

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

#[derive(Clone, Copy)]
struct Thread<C> {
    context: C,
    state: State,
    id: u32,
    /// Something happened since the thread last waited for an event.
    event: bool,
    /// The tick at which a thread waiting for an event continues without one.
    deadline: Option<u64>,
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

pub struct Scheduler<C> {
    threads: [Thread<C>; MAX_THREADS],
    current: usize,
    started: bool,
    next_id: u32,
    ticks: u64,
    idle_ticks: u64,
}

impl<C: Copy> Scheduler<C> {
    pub const fn new(context: C) -> Self {
        Self {
            threads: [Thread {
                context,
                state: State::Empty,
                id: 0,
                event: false,
                deadline: None,
            }; MAX_THREADS],
            current: 0,
            started: false,
            next_id: 1,
            ticks: 0,
            idle_ticks: 0,
        }
    }

    pub fn context(&mut self, thread: usize) -> &mut C {
        &mut self.threads[thread].context
    }

    pub fn state(&self, thread: usize) -> State {
        self.threads[thread].state
    }

    pub fn current(&self) -> usize {
        self.current
    }

    /// The number of the running process, or `None` in a kernel thread.
    pub fn current_process(&self) -> Option<usize> {
        process_of(self.current).filter(|_| self.state(self.current) != State::Empty)
    }

    pub fn current_id(&self) -> u32 {
        self.threads[self.current].id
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
        let id = self.next_id;
        self.next_id = id.checked_add(1).unwrap_or(1);
        id
    }

    /// Makes a thread ready to run for the first time. Set its context first.
    pub fn make_ready(&mut self, thread: usize, id: u32) {
        let thread = &mut self.threads[thread];
        thread.id = id;
        thread.event = false;
        thread.deadline = None;
        thread.state = State::Ready;
    }

    /// Makes an ended thread available again. Returns `false` if it has not ended.
    pub fn release(&mut self, thread: usize, context: C) -> bool {
        let thread = &mut self.threads[thread];
        if thread.state != State::Exited {
            return false;
        }
        thread.state = State::Empty;
        thread.id = 0;
        thread.context = context;
        true
    }

    /// Selects the first thread and starts the clock.
    pub fn start(&mut self) -> usize {
        let first = (0..IDLE_THREAD)
            .find(|&thread| self.state(thread) == State::Ready)
            .unwrap_or(IDLE_THREAD);
        self.current = first;
        self.ticks = 0;
        self.idle_ticks = 0;
        self.started = true;
        self.threads[first].state = State::Running;
        first
    }

    /// Chooses the next thread in turn and marks it as running. The idle thread
    /// runs only if no other can, because it sleeps until the next interrupt.
    /// Returns `None` if the current one goes on.
    pub fn switch(&mut self) -> Option<Switch> {
        if !self.started {
            return None;
        }
        let from = self.current;
        let can_go_on = from == IDLE_THREAD || self.state(from) == State::Running;
        let to = (1..=IDLE_THREAD)
            .map(|offset| (from + offset) % IDLE_THREAD)
            .find(|&thread| thread != from && self.state(thread) == State::Ready)
            .or((!can_go_on).then_some(IDLE_THREAD))?;
        if self.state(from) == State::Running {
            self.threads[from].state = State::Ready;
        }
        self.threads[to].state = State::Running;
        self.current = to;
        Some(Switch { from, to })
    }

    /// Stops the current thread until [`wake`](Self::wake). Reschedule next.
    pub fn block_current(&mut self) {
        let thread = &mut self.threads[self.current];
        if thread.state == State::Running {
            thread.state = State::Blocked;
        }
    }

    pub fn wake(&mut self, thread: usize) {
        if thread < IDLE_THREAD && self.state(thread) == State::Blocked {
            self.threads[thread].state = State::Ready;
        }
    }

    /// Ends a thread. Tells the others, which may wait for it.
    pub fn end(&mut self, thread: usize) {
        if self.state(thread) != State::Empty {
            self.threads[thread].state = State::Exited;
        }
        self.notify();
    }

    /// Tells every thread that something may have changed: input, output,
    /// network traffic, or the start or end of a process. Threads look for
    /// themselves.
    pub fn notify(&mut self) {
        for thread in &mut self.threads[..IDLE_THREAD] {
            thread.event = true;
            thread.end_wait();
        }
    }

    /// Lets the current thread sleep until an event or for a number of ticks,
    /// unless there was an event since it last waited. That way none is missed
    /// between looking for work and waiting.
    pub fn wait_event(&mut self, ticks: u32) -> Wait {
        if self.threads[self.current].event {
            return Wait::Continue;
        }
        if ticks != 0 {
            self.threads[self.current].deadline = Some(self.ticks + u64::from(ticks));
            self.block_current();
        }
        Wait::Reschedule
    }

    /// Reports and clears the event of the current thread.
    pub fn take_event(&mut self) -> bool {
        core::mem::take(&mut self.threads[self.current].event)
    }

    /// Hands an event back that a kernel function used up while waiting for
    /// something else on behalf of the current process.
    pub fn return_event(&mut self) {
        self.threads[self.current].event = true;
    }

    /// Counts one tick and ends waits whose time is up. Returns the process that
    /// used the tick. Reschedule next.
    pub fn tick(&mut self) -> Option<usize> {
        if !self.started {
            return None;
        }
        self.ticks += 1;
        let now = self.ticks;
        for thread in &mut self.threads[..IDLE_THREAD] {
            if thread.deadline.is_some_and(|deadline| deadline <= now) {
                thread.end_wait();
            }
        }
        if self.current == IDLE_THREAD {
            self.idle_ticks += 1;
            return None;
        }
        process_of(self.current).filter(|_| self.state(self.current) == State::Running)
    }
}

impl<C> Thread<C> {
    /// Continues a thread that waits for an event, but not one that waits for
    /// the end of a process.
    fn end_wait(&mut self) {
        if self.deadline.take().is_some() && self.state == State::Blocked {
            self.state = State::Ready;
        }
    }
}

fn process_of(thread: usize) -> Option<usize> {
    (FIRST_PROCESS_THREAD..IDLE_THREAD)
        .contains(&thread)
        .then(|| thread - FIRST_PROCESS_THREAD)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Threads with the given states; the first one is running.
    fn running(states: &[(usize, State)]) -> Scheduler<()> {
        let mut scheduler = Scheduler::new(());
        scheduler.make_ready(0, 1);
        scheduler.make_ready(IDLE_THREAD, 0);
        assert_eq!(scheduler.start(), 0);
        for &(thread, state) in states {
            scheduler.threads[thread].state = state;
        }
        scheduler
    }

    #[test]
    fn ready_threads_take_turns_before_idle() {
        let mut scheduler = running(&[(1, State::Ready), (5, State::Ready)]);
        let order: [usize; 4] = core::array::from_fn(|_| scheduler.switch().unwrap().to);
        assert_eq!(order, [1, 5, 0, 1]);
    }

    #[test]
    fn idle_runs_only_when_nothing_else_can() {
        let mut scheduler = running(&[(1, State::Blocked), (2, State::Exited)]);
        // Idle would sleep until the next tick although this thread has work.
        assert_eq!(scheduler.switch(), None);
        assert_eq!(scheduler.state(0), State::Running);
        scheduler.block_current();
        assert_eq!(scheduler.switch().unwrap().to, IDLE_THREAD);
        assert_eq!(scheduler.state(0), State::Blocked);
        assert_eq!(scheduler.switch(), None);
        scheduler.wake(0);
        assert_eq!(scheduler.switch().unwrap().to, 0);
    }

    #[test]
    fn nothing_is_switched_or_counted_before_the_start() {
        let mut scheduler = Scheduler::new(());
        scheduler.make_ready(1, 1);
        assert_eq!(scheduler.switch(), None);
        assert_eq!(scheduler.tick(), None);
        assert_eq!(scheduler.ticks(), (0, 0));
        assert_eq!(scheduler.start(), 1);
    }

    #[test]
    fn events_and_deadlines_wake_only_threads_that_wait_for_them() {
        let mut scheduler = running(&[]);
        for (thread, deadline) in [(1, Some(1)), (2, Some(9)), (3, None), (4, Some(1))] {
            scheduler.threads[thread].state = State::Blocked;
            scheduler.threads[thread].deadline = deadline;
        }
        scheduler.threads[4].state = State::Exited;

        scheduler.tick();
        assert_eq!(scheduler.state(1), State::Ready);
        assert_eq!(scheduler.state(2), State::Blocked);
        assert_eq!(scheduler.state(4), State::Exited);
        assert!(!scheduler.threads[1].event);

        scheduler.notify();
        assert_eq!(scheduler.state(2), State::Ready);
        // This one waits for a process, but still learns about the event later.
        assert_eq!(scheduler.state(3), State::Blocked);
        assert!(scheduler.threads[3].event);
        assert_eq!(scheduler.state(4), State::Exited);
    }

    #[test]
    fn an_event_before_the_wait_is_not_missed() {
        let mut scheduler = running(&[]);
        scheduler.notify();
        assert_eq!(scheduler.wait_event(100), Wait::Continue);
        assert!(scheduler.take_event());

        // Zero ticks only offers the processor to others.
        assert_eq!(scheduler.wait_event(0), Wait::Reschedule);
        assert_eq!(scheduler.state(0), State::Running);
        assert!(!scheduler.take_event());

        assert_eq!(scheduler.wait_event(2), Wait::Reschedule);
        assert_eq!(scheduler.state(0), State::Blocked);
        scheduler.switch();
        scheduler.tick();
        assert_eq!(scheduler.state(0), State::Blocked);
        scheduler.tick();
        assert_eq!(scheduler.state(0), State::Ready);
        scheduler.switch();
        assert!(!scheduler.take_event());
    }

    #[test]
    fn ticks_are_charged_to_the_running_process() {
        let mut scheduler = running(&[(FIRST_PROCESS_THREAD + 3, State::Ready)]);
        assert_eq!(scheduler.tick(), None);
        scheduler.switch();
        assert_eq!(scheduler.current_process(), Some(3));
        assert_eq!(scheduler.tick(), Some(3));
        // A process that was ended while it ran is no longer charged.
        scheduler.end(FIRST_PROCESS_THREAD + 3);
        assert_eq!(scheduler.tick(), None);
        scheduler.block_current();
        scheduler.threads[0].state = State::Blocked;
        scheduler.switch();
        scheduler.tick();
        assert_eq!(scheduler.ticks(), (4, 1));
    }

    #[test]
    fn threads_are_reused_only_after_they_ended() {
        let mut scheduler = running(&[(1, State::Blocked)]);
        assert_eq!(scheduler.free_kernel_thread(), None);
        assert!(!scheduler.release(1, ()));
        scheduler.end(1);
        assert_eq!(scheduler.free_kernel_thread(), Some(1));
        // The running thread still uses its stack while it ends.
        scheduler.end(0);
        scheduler.make_ready(1, 2);
        assert_eq!(scheduler.free_kernel_thread(), None);
        scheduler.switch();
        assert_eq!(scheduler.free_kernel_thread(), Some(0));
        assert!(scheduler.release(0, ()));
        assert_eq!(scheduler.state(0), State::Empty);
    }

    #[test]
    fn ids_are_never_zero() {
        let mut scheduler = Scheduler::new(());
        assert_eq!(scheduler.allocate_id(), 1);
        scheduler.next_id = u32::MAX;
        assert_eq!(scheduler.allocate_id(), u32::MAX);
        assert_eq!(scheduler.allocate_id(), 1);
    }
}