//! The process table: starting, waiting for, ending and stopping processes.
//!
//! The table only keeps records. The target loads programs, frees their memory
//! and blocks threads. It calls every method with interrupts disabled.
//!
//! A process that ends is recorded here a moment before its thread stops. Its
//! memory may be freed only after that, so methods that lead to freeing ask the
//! target with `stopped` whether the thread of a process has ended.

use crate::sched::{State, FIRST_PROCESS_THREAD, MAX_PROCESSES};

pub const MAX_ARGUMENTS: usize = 4;
/// Longest argument, including one spare byte.
pub const ARGUMENT_CAPACITY: usize = 512;

/// Longest name of a process. Longer ones are cut off.
pub const NAME_CAPACITY: usize = 16;

/// Exit status of a process stopped by a CPU fault, on every architecture.
pub const EXIT_FAULT: i32 = 139;
/// Exit status of a process stopped with Ctrl+C.
pub const EXIT_INTERRUPT: i32 = 130;
/// The terminal of a process that outlived it by closing it itself.
pub const TERMINAL_CLOSED: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    NotFound,
    /// The caller itself, or a process that another thread already waits for.
    Busy,
}

#[derive(Clone, Copy)]
pub struct Process {
    pub id: u32,
    pub state: State,
    /// Zero for a process started by the kernel.
    pub parent_id: u32,
    pub exit_status: i32,
    pub cpu_ticks: u64,
    /// The terminal used as console, or 0 for the text console.
    pub terminal: u64,
    /// Memory that belongs to the process, as the target describes it.
    pub slot: usize,
    pub page_directory: u64,
    pub image_pages: u32,
    pub stack_pages: u32,
    pub page_table_pages: u32,
    /// See [`Process::name`]. Unused bytes at the end are zero.
    pub name: [u8; NAME_CAPACITY],
}

impl Process {
    pub const EMPTY: Self = Self {
        id: 0,
        state: State::Empty,
        parent_id: 0,
        exit_status: 0,
        cpu_ticks: 0,
        terminal: 0,
        slot: 0,
        page_directory: 0,
        image_pages: 0,
        stack_pages: 0,
        page_table_pages: 0,
        name: [0; NAME_CAPACITY],
    };

    /// The file name of the program in small letters.
    pub fn name(&self) -> &[u8] {
        let length = self.name.iter().position(|byte| *byte == 0);
        &self.name[..length.unwrap_or(NAME_CAPACITY)]
    }

    /// Pages of the program, its stack and its page tables.
    pub fn pages(&self) -> u64 {
        u64::from(self.image_pages) + u64::from(self.stack_pages) + u64::from(self.page_table_pages)
    }
}

fn name_of(path: &str) -> [u8; NAME_CAPACITY] {
    let file = path.rsplit('/').next().unwrap_or(path);
    let mut name = [0; NAME_CAPACITY];
    for (target, byte) in name.iter_mut().zip(file.bytes()) {
        *target = byte.to_ascii_lowercase();
    }
    name
}

#[derive(Clone, Copy)]
pub struct Arguments {
    bytes: [[u8; ARGUMENT_CAPACITY]; MAX_ARGUMENTS],
    lengths: [usize; MAX_ARGUMENTS],
    count: usize,
}

impl Arguments {
    pub const EMPTY: Self = Self {
        bytes: [[0; ARGUMENT_CAPACITY]; MAX_ARGUMENTS],
        lengths: [0; MAX_ARGUMENTS],
        count: 0,
    };

    /// Whether there are not too many and none is too long.
    pub fn fit(arguments: &[&str]) -> bool {
        arguments.len() <= MAX_ARGUMENTS
            && arguments
                .iter()
                .all(|argument| argument.len() < ARGUMENT_CAPACITY)
    }

    /// Copies arguments that fit. This changes the record in place, because it is
    /// too large to pass around on a kernel stack.
    fn set(&mut self, arguments: &[&str]) {
        for (index, argument) in arguments.iter().enumerate() {
            self.bytes[index][..argument.len()].copy_from_slice(argument.as_bytes());
            self.lengths[index] = argument.len();
        }
        self.count = arguments.len();
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn get(&self, index: usize) -> Option<&[u8]> {
        (index < self.count).then(|| &self.bytes[index][..self.lengths[index]])
    }
}

/// How a wait goes on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wait {
    /// This process has ended. Free it.
    Ended(usize),
    /// Block the calling thread, then ask again.
    Block,
    /// There is no process to wait for.
    Nothing,
}

/// All zero at the start, so that the table needs no space in the kernel image.
pub struct ProcessTable {
    processes: [Process; MAX_PROCESSES],
    arguments: [Arguments; MAX_PROCESSES],
    /// The thread that waits for the end of each process.
    waiters: [Option<usize>; MAX_PROCESSES],
    last_id: u32,
}

impl ProcessTable {
    pub const fn new() -> Self {
        Self {
            processes: [Process::EMPTY; MAX_PROCESSES],
            arguments: [Arguments::EMPTY; MAX_PROCESSES],
            waiters: [None; MAX_PROCESSES],
            last_id: 0,
        }
    }

    pub fn get(&self, index: usize) -> &Process {
        &self.processes[index]
    }

    pub fn arguments(&self, index: usize) -> &Arguments {
        &self.arguments[index]
    }

    pub fn count(&self) -> usize {
        self.used().count()
    }

    fn used(&self) -> impl Iterator<Item = usize> + '_ {
        (0..MAX_PROCESSES).filter(|&index| self.processes[index].state != State::Empty)
    }

    pub fn find(&self, id: u32) -> Option<usize> {
        self.used().find(|&index| self.processes[index].id == id)
    }

    /// The table place of the next process ID after `after`.
    pub fn next_after(&self, after: u32) -> Option<usize> {
        self.used()
            .filter(|&index| self.processes[index].id > after)
            .min_by_key(|&index| self.processes[index].id)
    }

    pub fn free_index(&self) -> Option<usize> {
        self.processes
            .iter()
            .position(|process| process.state == State::Empty)
    }

    /// Records a loaded program and returns its new ID. It uses the terminal of
    /// the process that started it. The arguments must [fit](Arguments::fit).
    pub fn add(
        &mut self,
        index: usize,
        memory: Process,
        path: &str,
        arguments: &[&str],
        parent: Option<usize>,
    ) -> u32 {
        let id = self.last_id.checked_add(1).unwrap_or(1);
        self.last_id = id;
        let parent = parent.map_or(Process::EMPTY, |parent| self.processes[parent]);
        self.processes[index] = Process {
            id,
            state: State::Ready,
            parent_id: parent.id,
            terminal: parent.terminal,
            exit_status: 0,
            cpu_ticks: 0,
            name: name_of(path),
            ..memory
        };
        self.arguments[index].set(arguments);
        self.waiters[index] = None;
        id
    }

    /// Forgets a process and returns its record, so that its memory can be freed.
    pub fn remove(&mut self, index: usize) -> Process {
        self.arguments[index].count = 0;
        self.waiters[index] = None;
        core::mem::replace(&mut self.processes[index], Process::EMPTY)
    }

    /// A process that has ended and that nothing will wait for, because its
    /// parent is gone. A process cannot free its own stack while it ends, so the
    /// target frees orphans when it starts the next one. Processes started by
    /// the kernel shell are kept for it.
    pub fn orphan(&self) -> Option<usize> {
        self.used().find(|&index| {
            let process = &self.processes[index];
            process.state == State::Exited
                && process.parent_id != 0
                && self.waiters[index].is_none()
                && !self.used().any(|parent| {
                    self.processes[parent].id == process.parent_id
                        && self.processes[parent].state != State::Exited
                })
        })
    }

    /// Records the end of a process. Returns the thread to wake up, if one waits.
    /// Stop the thread of the process before any other can run: a waiter that
    /// finds it still running blocks again, and nothing would wake it.
    pub fn end(&mut self, index: usize, status: i32) -> Option<usize> {
        self.processes[index].state = State::Exited;
        self.processes[index].exit_status = status;
        self.waiters[index].take()
    }

    fn block_on(&mut self, index: usize, thread: usize) -> Result<Wait, Error> {
        if self.waiters[index].is_some() {
            return Err(Error::Busy);
        }
        self.waiters[index] = Some(thread);
        Ok(Wait::Block)
    }

    /// Lets a thread wait for one process. `current` is the process it runs.
    pub fn wait(
        &mut self,
        id: u32,
        thread: usize,
        current: Option<usize>,
        stopped: impl Fn(usize) -> bool,
    ) -> Result<Wait, Error> {
        let index = self.find(id).ok_or(Error::NotFound)?;
        if current == Some(index) {
            return Err(Error::Busy);
        }
        if stopped(index) {
            return Ok(Wait::Ended(index));
        }
        self.block_on(index, thread)
    }

    /// Lets a thread wait until every process has ended.
    pub fn wait_all(
        &mut self,
        thread: usize,
        stopped: impl Fn(usize) -> bool,
    ) -> Result<Wait, Error> {
        let running = self.used().find(|&index| !stopped(index));
        if let Some(index) = running {
            return self.block_on(index, thread);
        }
        let ended = self.used().next();
        Ok(ended.map_or(Wait::Nothing, Wait::Ended))
    }

    /// Finds a process that can be stopped from outside. A process that waits
    /// for another no longer does so afterwards.
    pub fn prepare_kill(
        &mut self,
        id: u32,
        current: Option<usize>,
        stopped: impl Fn(usize) -> bool,
    ) -> Result<usize, Error> {
        let index = self.find(id).ok_or(Error::NotFound)?;
        if current == Some(index) {
            return Err(Error::Busy);
        }
        if stopped(index) {
            return Err(Error::NotFound);
        }
        for waiter in &mut self.waiters {
            if *waiter == Some(FIRST_PROCESS_THREAD + index) {
                *waiter = None;
            }
        }
        Ok(index)
    }

    /// The programs in the foreground of a shell: the one it waits for, the one
    /// that this waits for, and so on. Returns their IDs, the innermost first.
    pub fn foreground(&self, shell: u32) -> ([u32; MAX_PROCESSES], usize) {
        let mut ids = [0; MAX_PROCESSES];
        let mut count = 0;
        if let Some(shell) = self.find(shell) {
            let mut waiter = shell;
            while let Some(next) = self
                .waiters
                .iter()
                .position(|thread| *thread == Some(FIRST_PROCESS_THREAD + waiter))
            {
                // Processes may wait for each other.
                if count == MAX_PROCESSES || next == shell {
                    break;
                }
                ids[count] = self.processes[next].id;
                count += 1;
                waiter = next;
            }
        }
        ids[..count].reverse();
        (ids, count)
    }

    pub fn attach(&mut self, index: usize, terminal: u64) {
        self.processes[index].terminal = terminal;
    }

    /// Detaches a process from a closed terminal. Returns its ID if it must end
    /// now. The running process cannot be ended here; it is marked instead.
    pub fn detach(&mut self, index: usize, terminal: u64, current: Option<usize>) -> Option<u32> {
        let process = &mut self.processes[index];
        if process.state == State::Empty || process.terminal != terminal {
            return None;
        }
        if current == Some(index) {
            process.terminal = TERMINAL_CLOSED;
            return None;
        }
        process.terminal = 0;
        Some(process.id)
    }

    pub fn account_tick(&mut self, index: usize) {
        let ticks = &mut self.processes[index].cpu_ticks;
        *ticks = ticks.saturating_add(1);
    }

    /// All records, with the current state of each thread.
    pub fn snapshot(&self, state: impl Fn(usize) -> State) -> [Process; MAX_PROCESSES] {
        let mut processes = self.processes;
        for (index, process) in processes.iter_mut().enumerate() {
            if process.state != State::Empty {
                process.state = state(index);
            }
        }
        processes
    }

    /// The first records, with the current state of each thread.
    pub fn snapshot_first<const N: usize>(&self, state: impl Fn(usize) -> State) -> [Process; N] {
        core::array::from_fn(|index| {
            let mut process = self.processes[index];
            if process.state != State::Empty {
                process.state = state(index);
            }
            process
        })
    }
}

impl Default for ProcessTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KERNEL_THREAD: usize = 0;

    fn thread(index: usize) -> usize {
        FIRST_PROCESS_THREAD + index
    }

    /// Adds a process and returns its index and ID.
    fn add(table: &mut ProcessTable, parent: Option<usize>) -> (usize, u32) {
        let index = table.free_index().unwrap();
        (index, table.add(index, Process::EMPTY, "/bin/Test", &[], parent))
    }

    #[test]
    fn processes_get_new_ids_and_inherit_the_terminal() {
        let mut table = ProcessTable::new();
        assert_eq!(table.count(), 0);
        let (shell, shell_id) = add(&mut table, None);
        table.attach(shell, 3);
        let (child, child_id) = add(&mut table, Some(shell));
        assert_eq!((shell_id, child_id), (1, 2));
        assert_eq!(table.get(child).parent_id, shell_id);
        assert_eq!(table.get(child).terminal, 3);
        assert_eq!(table.get(child).name(), b"test");
        assert_eq!(table.find(child_id), Some(child));

        table.remove(shell);
        assert_eq!(table.find(shell_id), None);
        assert_eq!(table.free_index(), Some(shell));
        table.last_id = u32::MAX;
        assert_eq!(add(&mut table, None).1, 1);
    }

    #[test]
    fn a_wait_ends_only_after_the_thread_has_stopped() {
        let mut table = ProcessTable::new();
        let (index, id) = add(&mut table, None);
        let running = |_| false;
        assert_eq!(table.wait(id, KERNEL_THREAD, None, running), Ok(Wait::Block));
        // Only one thread can wait, and no process can wait for itself.
        assert_eq!(table.wait(id, 1, None, running), Err(Error::Busy));
        assert_eq!(table.wait(id, thread(index), Some(index), running), Err(Error::Busy));

        assert_eq!(table.end(index, 7), Some(KERNEL_THREAD));
        // Its thread still runs on the stack that would be freed.
        assert_eq!(table.wait(id, KERNEL_THREAD, None, running), Ok(Wait::Block));
        assert_eq!(table.wait(id, KERNEL_THREAD, None, |_| true), Ok(Wait::Ended(index)));
        assert_eq!(table.remove(index).exit_status, 7);
        assert_eq!(table.wait(id, KERNEL_THREAD, None, |_| true), Err(Error::NotFound));
    }

    #[test]
    fn waiting_for_all_visits_every_process() {
        let mut table = ProcessTable::new();
        let (first, _) = add(&mut table, None);
        let (second, _) = add(&mut table, None);
        let first_stopped = |index| index == first;
        assert_eq!(table.wait_all(KERNEL_THREAD, first_stopped), Ok(Wait::Block));
        assert_eq!(table.wait_all(1, first_stopped), Err(Error::Busy));
        assert_eq!(table.end(second, 0), Some(KERNEL_THREAD));
        for index in [first, second] {
            assert_eq!(table.wait_all(KERNEL_THREAD, |_| true), Ok(Wait::Ended(index)));
            table.remove(index);
        }
        assert_eq!(table.wait_all(KERNEL_THREAD, |_| true), Ok(Wait::Nothing));
    }

    #[test]
    fn a_stopped_waiter_does_not_block_others() {
        let mut table = ProcessTable::new();
        let (parent, parent_id) = add(&mut table, None);
        let (child, child_id) = add(&mut table, Some(parent));
        let running = |_| false;
        table.wait(child_id, thread(parent), Some(parent), running).unwrap();
        assert_eq!(table.prepare_kill(parent_id, Some(parent), running), Err(Error::Busy));
        assert_eq!(table.prepare_kill(parent_id, None, |_| true), Err(Error::NotFound));
        assert_eq!(table.prepare_kill(parent_id, None, running), Ok(parent));
        assert_eq!(table.wait(child_id, KERNEL_THREAD, None, running), Ok(Wait::Block));
        assert_eq!(table.end(child, 0), Some(KERNEL_THREAD));
    }

    #[test]
    fn follows_the_foreground_from_a_shell() {
        let mut table = ProcessTable::new();
        let ids: [u32; 4] = core::array::from_fn(|_| add(&mut table, None).1);
        assert_eq!(table.foreground(ids[2]).1, 0);
        // The shell in 2 waits for 3, which waits for 0. A kernel thread waits for 1.
        table.waiters[3] = Some(thread(2));
        table.waiters[0] = Some(thread(3));
        table.waiters[1] = Some(KERNEL_THREAD);
        let (foreground, count) = table.foreground(ids[2]);
        assert_eq!(&foreground[..count], &[ids[0], ids[3]]);
        // Processes that wait for each other must not cause an endless loop.
        table.waiters[2] = Some(thread(0));
        assert_eq!(table.foreground(ids[2]).1, 2);
    }

    #[test]
    fn exited_processes_are_orphans_only_without_a_running_parent() {
        let mut table = ProcessTable::new();
        let (parent, _) = add(&mut table, None);
        let (child, child_id) = add(&mut table, Some(parent));
        let (other, _) = add(&mut table, None);
        table.end(child, 0);
        table.end(other, 0);
        assert_eq!(table.orphan(), None);
        table.end(parent, 0);
        assert_eq!(table.orphan(), Some(child));
        table.remove(parent);
        assert_eq!(table.orphan(), Some(child));
        table.wait(child_id, KERNEL_THREAD, None, |_| false).unwrap();
        assert_eq!(table.orphan(), None);
    }

    #[test]
    fn closing_a_terminal_ends_its_programs_but_marks_the_caller() {
        let mut table = ProcessTable::new();
        let (caller, _) = add(&mut table, None);
        let (program, program_id) = add(&mut table, None);
        let (other, _) = add(&mut table, None);
        for (index, terminal) in [(caller, 1), (program, 1), (other, 2)] {
            table.attach(index, terminal);
        }
        assert_eq!(table.detach(caller, 1, Some(caller)), None);
        assert_eq!(table.detach(program, 1, Some(caller)), Some(program_id));
        assert_eq!(table.detach(other, 1, Some(caller)), None);
        let terminals = [caller, program, other].map(|index| table.get(index).terminal);
        assert_eq!(terminals, [TERMINAL_CLOSED, 0, 2]);
    }

    #[test]
    fn names_come_from_the_path_and_are_cut_off() {
        let name = |path| Process { name: name_of(path), ..Process::EMPTY };
        assert_eq!(name("/bin/DESKTOP").name(), b"desktop");
        assert_eq!(name("a-very-long-program-name").name(), b"a-very-long-prog");
        assert_eq!(name("/").name(), b"");
    }

    #[test]
    fn arguments_have_limits() {
        let longest = [b'a'; ARGUMENT_CAPACITY - 1];
        let longest = core::str::from_utf8(&longest).unwrap();
        let texts = ["one", "", longest];
        assert!(Arguments::fit(&texts));
        let mut arguments = Arguments::EMPTY;
        arguments.set(&texts);
        assert_eq!(arguments.count(), 3);
        assert_eq!(arguments.get(0), Some(&b"one"[..]));
        assert_eq!(arguments.get(1), Some(&b""[..]));
        assert_eq!(arguments.get(2), Some(longest.as_bytes()));
        assert_eq!(arguments.get(3), None);
        assert!(!Arguments::fit(&["a"; MAX_ARGUMENTS + 1]));
        let too_long = [b'a'; ARGUMENT_CAPACITY];
        assert!(!Arguments::fit(&[core::str::from_utf8(&too_long).unwrap()]));
    }
}