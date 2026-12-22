//! Starting, waiting for, ending and stopping processes on any target.
//!
//! A [`Target`] switches threads and manages memory. The functions here combine
//! that with the rules of the [`ProcessTable`], in the order in which it is safe.

use crate::net::stack::Stack;
use crate::process::{Arguments, Error, Process, ProcessTable, Wait, EXIT_INTERRUPT};
use crate::sched::{State, MAX_PROCESSES};

// Results of the system calls that start, wait for and stop processes.
pub const ERROR_INVALID: i32 = -1;
pub const ERROR_FULL: i32 = -2;
pub const ERROR_NO_MEMORY: i32 = -3;
pub const ERROR_NOT_FOUND: i32 = -4;
pub const ERROR_BUSY: i32 = -5;

/// What processes need from the processor and the drivers of a target.
pub trait Target: Sized {
    /// Disables interrupts and returns the previous state.
    fn interrupt_save() -> usize;
    fn interrupt_restore(saved: usize);

    fn current_thread() -> usize;
    /// The number of the running process, or `None` in a kernel thread.
    fn current_process() -> Option<usize>;
    fn current_id() -> u32;
    fn process_state(process: usize) -> State;
    fn yield_now();
    fn block_current();
    fn wake(thread: usize);
    fn wait_event(ticks: u32) -> bool;
    /// Makes the thread of a loaded process ready to run.
    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool;
    /// Stops the thread of another process.
    fn stop_thread(process: usize);
    /// Makes the thread of an ended process available again.
    fn release_thread(process: usize);
    fn exit_thread() -> !;

    /// Used with interrupts disabled, and not kept across a switch.
    fn table() -> *mut ProcessTable;
    /// Loads a program. Returns the record of its memory and its first address,
    /// or one of the error codes above.
    fn load(path: &str, process: usize) -> Result<(Process, u64), i32>;
    fn free_memory(process: &Process);
    /// Releases everything a process holds except its memory.
    fn release_resources(id: u32);

    /// All memory that a process uses, and all that processes can share.
    fn memory_bytes(process: &Process) -> u64;
    fn total_memory() -> u64;
    /// All timer ticks and those spent idle.
    fn cpu_stats() -> (u64, u64);

    /// Lets an operation use the network, with interrupts disabled. Afterwards the
    /// target sends the queued frames and passes on events.
    fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R;

    /// Whether the running process may write all of this memory.
    fn writable(address: u64, length: usize) -> bool;
    /// Copies from the running process, or returns `false` if it may not read it.
    fn copy_from_user(address: u64, output: &mut [u8]) -> bool;
    /// Copies to the running process, or returns `false` if it may not write it.
    fn copy_to_user(address: u64, input: &[u8]) -> bool;
}

/// Runs one operation on the table with interrupts disabled.
pub fn locked<T: Target, R>(operation: impl FnOnce(&mut ProcessTable) -> R) -> R {
    let saved = T::interrupt_save();
    let result = operation(unsafe { &mut *T::table() });
    T::interrupt_restore(saved);
    result
}

fn code(error: Error) -> i32 {
    match error {
        Error::NotFound => ERROR_NOT_FOUND,
        Error::Busy => ERROR_BUSY,
    }
}

/// Whether the thread of a process has ended, so that its stack is unused.
fn stopped<T: Target>(process: usize) -> bool {
    T::process_state(process) == State::Exited
}

/// Frees an ended process and returns its exit status.
fn reap<T: Target>(index: usize) -> i32 {
    let saved = T::interrupt_save();
    let process = locked::<T, _>(|table| table.remove(index));
    T::release_thread(index);
    T::free_memory(&process);
    T::interrupt_restore(saved);
    process.exit_status
}

/// Loads a program and starts it. Returns its process ID.
pub fn start<T: Target>(path: &str, arguments: &[&str]) -> Result<u32, i32> {
    if !Arguments::fit(arguments) {
        return Err(ERROR_INVALID);
    }
    // No other start may choose the same place before this one has filled it.
    let saved = T::interrupt_save();
    let result = start_with_interrupts_disabled::<T>(path, arguments);
    T::interrupt_restore(saved);
    result
}

fn start_with_interrupts_disabled<T: Target>(
    path: &str,
    arguments: &[&str],
) -> Result<u32, i32> {
    while let Some(orphan) = locked::<T, _>(|table| table.orphan()) {
        reap::<T>(orphan);
    }
    let index = locked::<T, _>(|table| table.free_index()).ok_or(ERROR_FULL)?;
    let (memory, entry) = T::load(path, index)?;
    // Kernel thread IDs are numbered separately and must not be mistaken for PIDs.
    let parent = T::current_process();
    let id = locked::<T, _>(|table| table.add(index, memory, path, arguments, parent));
    if !T::start_thread(index, id, &memory, entry) {
        locked::<T, _>(|table| table.remove(index));
        T::free_memory(&memory);
        return Err(ERROR_FULL);
    }
    Ok(id)
}

/// Ends the running process, or the running kernel thread.
pub fn exit<T: Target>(status: i32) -> ! {
    if let Some(index) = T::current_process() {
        T::release_resources(T::current_id());
        // No other thread may run until this one has stopped.
        let _ = T::interrupt_save();
        if let Some(waiter) = locked::<T, _>(|table| table.end(index, status)) {
            T::wake(waiter);
        }
    }
    T::exit_thread()
}

/// Repeats one step of a wait until it needs no more blocking. Returns the
/// status of the ended process, or `None` if there was none to wait for.
fn wait_until_done<T: Target>(
    step: impl Fn(&mut ProcessTable, usize) -> Result<Wait, Error>,
) -> Result<Option<i32>, i32> {
    loop {
        let saved = T::interrupt_save();
        let thread = T::current_thread();
        let result = match locked::<T, _>(|table| step(table, thread)) {
            Ok(Wait::Block) => {
                T::block_current();
                None
            }
            Ok(Wait::Ended(index)) => Some(Ok(Some(reap::<T>(index)))),
            Ok(Wait::Nothing) => Some(Ok(None)),
            Err(error) => Some(Err(code(error))),
        };
        T::interrupt_restore(saved);
        if let Some(result) = result {
            return result;
        }
    }
}

pub fn wait<T: Target>(id: u32) -> Result<i32, i32> {
    let status = wait_until_done::<T>(|table, thread| {
        table.wait(id, thread, T::current_process(), stopped::<T>)
    })?;
    status.ok_or(ERROR_NOT_FOUND)
}

pub fn wait_all<T: Target>() -> Result<(), i32> {
    while wait_until_done::<T>(|table, thread| table.wait_all(thread, stopped::<T>))?.is_some() {}
    Ok(())
}

pub fn kill<T: Target>(id: u32) -> Result<(), i32> {
    kill_with_status::<T>(id, -1)
}

fn kill_with_status<T: Target>(id: u32, status: i32) -> Result<(), i32> {
    let saved = T::interrupt_save();
    let result =
        locked::<T, _>(|table| table.prepare_kill(id, T::current_process(), stopped::<T>));
    if let Ok(index) = result {
        T::release_resources(id);
        T::stop_thread(index);
        match locked::<T, _>(|table| table.end(index, status)) {
            Some(waiter) => T::wake(waiter),
            None => {
                reap::<T>(index);
            }
        }
    }
    T::interrupt_restore(saved);
    result.map(|_| ()).map_err(code)
}

/// Returns the terminal of the running process, or 0 if it uses the text console.
pub fn current_terminal<T: Target>() -> u64 {
    locked::<T, _>(|table| T::current_process().map_or(0, |index| table.get(index).terminal))
}

/// Ends the processes that use a closed terminal. They could no longer be seen
/// or reached. The caller cannot end itself here; it is marked instead, and
/// the kill syscall ends it.
pub fn end_terminal<T: Target>(terminal: u64) {
    let saved = T::interrupt_save();
    let current = T::current_process();
    for index in 0..MAX_PROCESSES {
        if let Some(id) = locked::<T, _>(|table| table.detach(index, terminal, current)) {
            let _ = kill::<T>(id);
        }
    }
    T::interrupt_restore(saved);
}

/// Ends the program in the foreground of a shell: the one it waits for, and
/// any that this one waits for in turn. Returns `false` if there is none.
pub fn interrupt_foreground<T: Target>(shell: u32) -> bool {
    let saved = T::interrupt_save();
    let (programs, count) = locked::<T, _>(|table| table.foreground(shell));
    let mut interrupted = false;
    for &id in &programs[..count] {
        interrupted |= kill_with_status::<T>(id, EXIT_INTERRUPT).is_ok();
    }
    T::interrupt_restore(saved);
    interrupted
}

pub fn is_running<T: Target>(id: u32) -> bool {
    locked::<T, _>(|table| table.find(id).is_some_and(|index| !stopped::<T>(index)))
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    use super::*;
    use std::cell::RefCell;
    use std::vec::Vec;

    /// A target without real threads: each test plays them itself.
    pub(crate) struct Machine {
        table: ProcessTable,
        states: [State; MAX_PROCESSES],
        current: Option<usize>,
        startable: bool,
        freed: Vec<usize>,
        woken: Vec<usize>,
        /// Memory of the running process, from address zero.
        memory: Vec<u8>,
    }

    std::thread_local! {
        static MACHINE: RefCell<Machine> = const { RefCell::new(Machine {
            table: ProcessTable::new(),
            states: [State::Empty; MAX_PROCESSES],
            current: None,
            startable: true,
            freed: Vec::new(),
            woken: Vec::new(),
            memory: Vec::new(),
        }) };
    }

    fn machine<R>(operation: impl FnOnce(&mut Machine) -> R) -> R {
        MACHINE.with(|machine| operation(&mut machine.borrow_mut()))
    }

    pub(crate) fn set_running(process: Option<usize>, memory: &[u8]) {
        machine(|machine| {
            machine.current = process;
            machine.memory = memory.to_vec();
        });
    }

    pub(crate) fn user_memory() -> Vec<u8> {
        machine(|machine| machine.memory.clone())
    }

    impl Target for Machine {
        fn interrupt_save() -> usize {
            0
        }
        fn interrupt_restore(_: usize) {}
        fn current_thread() -> usize {
            0
        }
        fn current_process() -> Option<usize> {
            machine(|machine| machine.current)
        }
        fn current_id() -> u32 {
            7
        }
        fn process_state(process: usize) -> State {
            machine(|machine| machine.states[process])
        }
        fn yield_now() {}
        /// The other threads run, and process 0 ends meanwhile.
        fn block_current() {
            let waiter = locked::<Self, _>(|table| table.end(0, 42));
            machine(|machine| {
                machine.states[0] = State::Exited;
                machine.woken.extend(waiter);
            });
        }
        fn wake(thread: usize) {
            machine(|machine| machine.woken.push(thread));
        }
        fn wait_event(ticks: u32) -> bool {
            ticks == 1
        }
        fn start_thread(process: usize, _: u32, _: &Process, _: u64) -> bool {
            machine(|machine| {
                if machine.startable {
                    machine.states[process] = State::Ready;
                }
                machine.startable
            })
        }
        fn stop_thread(process: usize) {
            machine(|machine| machine.states[process] = State::Exited);
        }
        fn release_thread(process: usize) {
            machine(|machine| {
                assert_eq!(machine.states[process], State::Exited, "still uses its stack");
                machine.states[process] = State::Empty;
            });
        }
        fn exit_thread() -> ! {
            panic!("thread ended")
        }
        fn table() -> *mut ProcessTable {
            machine(|machine| &mut machine.table as *mut ProcessTable)
        }
        fn load(path: &str, process: usize) -> Result<(Process, u64), i32> {
            if path != "/bin/good" {
                return Err(ERROR_NOT_FOUND);
            }
            let pages = Process { image_pages: 3, stack_pages: 2, ..Process::EMPTY };
            Ok((Process { slot: process, ..pages }, 0x400000))
        }
        fn free_memory(process: &Process) {
            machine(|machine| machine.freed.push(process.slot));
        }
        fn release_resources(_: u32) {}
        fn memory_bytes(process: &Process) -> u64 {
            process.pages() * 4096
        }
        fn total_memory() -> u64 {
            1 << 24
        }
        fn cpu_stats() -> (u64, u64) {
            (100, 25)
        }
        /// The only machine on its network: it receives what it sends.
        fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
            std::thread_local! {
                static STACK: RefCell<std::boxed::Box<Stack>> =
                    RefCell::new(std::boxed::Box::new(Stack::new()));
            }
            STACK.with(|stack| {
                let stack = &mut *stack.borrow_mut();
                let result = operation(stack);
                while let Some(frame) = stack.frame_to_send().map(<[u8]>::to_vec) {
                    stack.frame_sent();
                    stack.receive_frame(&frame);
                }
                result
            })
        }
        fn writable(address: u64, length: usize) -> bool {
            machine(|machine| address as usize + length <= machine.memory.len())
        }
        fn copy_from_user(address: u64, output: &mut [u8]) -> bool {
            machine(|machine| {
                let start = address as usize;
                let bytes = machine.memory.get(start..start.saturating_add(output.len()));
                bytes.map(|bytes| output.copy_from_slice(bytes)).is_some()
            })
        }
        fn copy_to_user(address: u64, input: &[u8]) -> bool {
            machine(|machine| {
                let start = address as usize;
                let bytes = machine.memory.get_mut(start..start.saturating_add(input.len()));
                bytes.map(|bytes| bytes.copy_from_slice(input)).is_some()
            })
        }
    }

    #[test]
    fn a_failed_start_leaves_nothing_behind() {
        assert_eq!(start::<Machine>("/bin/bad", &[]), Err(ERROR_NOT_FOUND));
        assert_eq!(start::<Machine>("/bin/good", &["a"; 5]), Err(ERROR_INVALID));
        machine(|machine| machine.startable = false);
        assert_eq!(start::<Machine>("/bin/good", &[]), Err(ERROR_FULL));
        machine(|machine| {
            assert_eq!(machine.freed, [0]);
            assert_eq!(machine.table.count(), 0);
        });
    }

    #[test]
    fn waiting_blocks_until_the_end_and_frees_the_process() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert!(is_running::<Machine>(id));
        assert_eq!(wait::<Machine>(id), Ok(42));
        assert_eq!(wait::<Machine>(id), Err(ERROR_NOT_FOUND));
        machine(|machine| {
            assert_eq!((&machine.woken[..], &machine.freed[..]), (&[0][..], &[0][..]));
        });
    }

    #[test]
    fn a_killed_process_is_freed_at_once_unless_something_waits_for_it() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert_eq!(kill::<Machine>(id), Ok(()));
        assert_eq!(kill::<Machine>(id), Err(ERROR_NOT_FOUND));
        machine(|machine| assert_eq!(machine.freed, [0]));

        let id = start::<Machine>("/bin/good", &[]).unwrap();
        locked::<Machine, _>(|table| table.wait(id, 1, None, |_| false)).unwrap();
        assert_eq!(kill::<Machine>(id), Ok(()));
        machine(|machine| {
            assert_eq!(machine.freed, [0], "the waiter frees it");
            assert_eq!(machine.woken, [1]);
        });
    }
}
