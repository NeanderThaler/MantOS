//! Processes on the PC. [`mantos_core::process`] keeps the table and its rules;
//! this loads programs, frees their memory and blocks threads.

pub mod allocator;
pub mod anonymous;
pub mod memory;
pub mod page_table;
pub mod physical;
pub mod range;

use mantos_core::process::{Arguments, Error, ProcessTable, Wait};

use crate::drivers::block::BlockDevice;
use crate::fs::Fat32;

pub use mantos_core::process::{
    Process, EXIT_FAULT, EXIT_INTERRUPT, MAX_ARGUMENTS as MAX_PROCESS_ARGS, TERMINAL_CLOSED,
};
pub use mantos_core::sched::{State as ProcessState, MAX_PROCESSES};

pub const ERROR_INVALID: i32 = -1;
pub const ERROR_FULL: i32 = -2;
pub const ERROR_NO_MEMORY: i32 = -3;
pub const ERROR_NOT_FOUND: i32 = -4;
pub const ERROR_BUSY: i32 = -5;

static mut TABLE: ProcessTable = ProcessTable::new();

/// Runs one operation on the table with interrupts disabled.
fn locked<T>(operation: impl FnOnce(&mut ProcessTable) -> T) -> T {
    let flags = crate::sched::interrupt_save();
    let result = operation(unsafe { &mut *core::ptr::addr_of_mut!(TABLE) });
    crate::sched::interrupt_restore(flags);
    result
}

fn code(error: Error) -> i32 {
    match error {
        Error::NotFound => ERROR_NOT_FOUND,
        Error::Busy => ERROR_BUSY,
    }
}

/// Whether the thread of a process has ended, so that its stack is unused.
fn stopped(index: usize) -> bool {
    crate::sched::process_state(index) == ProcessState::Exited
}

/// Releases everything except memory, which `reap` frees once the process has
/// stopped running. Every way of ending a process must call this.
fn release_resources(pid: u32) {
    crate::drivers::framebuffer::release_graphics(pid);
    crate::net::release_process(pid);
    crate::terminal::release_process(pid);
}

/// Frees an ended process and returns its exit status.
fn reap(index: usize) -> i32 {
    let flags = crate::sched::interrupt_save();
    let process = locked(|table| table.remove(index));
    crate::sched::reap_user(index);
    memory::release_process(process.slot, process.page_directory);
    crate::sched::interrupt_restore(flags);
    process.exit_status
}

pub fn current_address_space() -> Option<(u64, usize)> {
    locked(|table| {
        let index = crate::sched::current_process()?;
        let page_directory = table.get(index).page_directory;
        (page_directory != 0).then_some((page_directory, index))
    })
}

pub fn create_from_elf<B: BlockDevice>(fs: &mut Fat32<B>, path: &str) -> Result<u32, i32> {
    create_from_elf_with_args(fs, path, &[])
}

pub fn create_from_elf_with_args<B: BlockDevice>(
    fs: &mut Fat32<B>,
    path: &str,
    args: &[&str],
) -> Result<u32, i32> {
    let arguments = Arguments::new(args).ok_or(ERROR_INVALID)?;
    while let Some(orphan) = locked(|table| table.orphan()) {
        reap(orphan);
    }
    let index = locked(|table| table.free_index()).ok_or(ERROR_FULL)?;
    let loaded = memory::load_process_image(fs, path, index).map_err(|error| match error {
        memory::LoadError::NotFound => ERROR_NOT_FOUND,
        memory::LoadError::NoMemory => ERROR_NO_MEMORY,
        memory::LoadError::Invalid => ERROR_INVALID,
    })?;
    let process = Process {
        slot: loaded.slot,
        page_directory: loaded.page_directory,
        image_pages: loaded.image_pages,
        stack_pages: loaded.stack_pages,
        page_table_pages: loaded.page_table_pages,
        ..Process::EMPTY
    };
    // Kernel thread IDs are numbered separately and must not be mistaken for PIDs.
    let parent = crate::sched::current_process();
    let id = locked(|table| table.add(index, process, arguments, parent));
    if crate::sched::spawn_user(
        index,
        id,
        loaded.entry,
        memory::USER_STACK_TOP,
        loaded.page_directory,
        memory::kernel_stack_top(loaded.slot),
    )
    .is_err()
    {
        locked(|table| table.remove(index));
        memory::release_process(loaded.slot, loaded.page_directory);
        return Err(ERROR_FULL);
    }
    Ok(id)
}

pub fn exit_active(status: i32) -> ! {
    if let Some(index) = crate::sched::current_process() {
        release_resources(crate::sched::current_id());
        // No other thread may run until this one has stopped.
        let _ = crate::sched::interrupt_save();
        if let Some(waiter) = locked(|table| table.end(index, status)) {
            crate::sched::wake(waiter);
        }
    }
    crate::sched::exit_current()
}

/// Repeats one step of a wait until it needs no more blocking. Returns the
/// status of the ended process, or `None` if there was none to wait for.
fn wait_until_done(
    step: impl Fn(&mut ProcessTable, usize) -> Result<Wait, Error>,
) -> Result<Option<i32>, i32> {
    loop {
        let flags = crate::sched::interrupt_save();
        let thread = crate::sched::current_slot();
        let result = match locked(|table| step(table, thread)) {
            Ok(Wait::Block) => {
                crate::sched::block_current();
                None
            }
            Ok(Wait::Ended(index)) => Some(Ok(Some(reap(index)))),
            Ok(Wait::Nothing) => Some(Ok(None)),
            Err(error) => Some(Err(code(error))),
        };
        crate::sched::interrupt_restore(flags);
        if let Some(result) = result {
            return result;
        }
    }
}

pub fn wait(pid: u32) -> Result<i32, i32> {
    let status = wait_until_done(|table, thread| {
        table.wait(pid, thread, crate::sched::current_process(), stopped)
    })?;
    status.ok_or(ERROR_NOT_FOUND)
}

pub fn waitall() -> Result<(), i32> {
    while wait_until_done(|table, thread| table.wait_all(thread, stopped))?.is_some() {}
    Ok(())
}

pub fn kill(pid: u32) -> Result<(), i32> {
    kill_with_status(pid, -1)
}

fn kill_with_status(pid: u32, status: i32) -> Result<(), i32> {
    let flags = crate::sched::interrupt_save();
    let result = locked(|table| table.prepare_kill(pid, crate::sched::current_process(), stopped));
    if let Ok(index) = result {
        release_resources(pid);
        crate::sched::kill_user(index);
        match locked(|table| table.end(index, status)) {
            Some(waiter) => crate::sched::wake(waiter),
            None => {
                reap(index);
            }
        }
    }
    crate::sched::interrupt_restore(flags);
    result.map(|_| ()).map_err(code)
}

/// Returns the terminal of the running process, or 0 if it uses the text console.
pub fn current_terminal() -> u64 {
    locked(|table| crate::sched::current_process().map_or(0, |index| table.get(index).terminal))
}

pub fn attach_current(terminal: u64) {
    if let Some(index) = crate::sched::current_process() {
        locked(|table| table.attach(index, terminal));
    }
}

/// Ends the processes that use a closed terminal. They could no longer be seen
/// or reached. The caller cannot end itself here; it is marked instead, and
/// the kill syscall ends it.
pub fn end_terminal(terminal: u64) {
    let flags = crate::sched::interrupt_save();
    let current = crate::sched::current_process();
    for index in 0..MAX_PROCESSES {
        if let Some(pid) = locked(|table| table.detach(index, terminal, current)) {
            let _ = kill(pid);
        }
    }
    crate::sched::interrupt_restore(flags);
}

/// Ends the program in the foreground of a shell: the one it waits for, and
/// any that this one waits for in turn. Returns `false` if there is none.
pub fn interrupt_foreground(shell: u32) -> bool {
    let flags = crate::sched::interrupt_save();
    let (programs, count) = locked(|table| table.foreground(shell));
    let mut interrupted = false;
    for &pid in &programs[..count] {
        interrupted |= kill_with_status(pid, EXIT_INTERRUPT).is_ok();
    }
    crate::sched::interrupt_restore(flags);
    interrupted
}

pub fn account_tick(index: usize) {
    locked(|table| table.account_tick(index));
}

pub fn is_running(pid: u32) -> bool {
    locked(|table| table.find(pid).is_some_and(|index| !stopped(index)))
}

pub fn list() -> usize {
    locked(|table| table.count())
}

pub fn current_argument_count() -> usize {
    locked(|table| {
        crate::sched::current_process().map_or(0, |index| table.arguments(index).count())
    })
}

pub fn copy_current_argument(argument: usize, output: &mut [u8]) -> Option<usize> {
    locked(|table| {
        let argument = table
            .arguments(crate::sched::current_process()?)
            .get(argument)?;
        output.get_mut(..argument.len())?.copy_from_slice(argument);
        Some(argument.len())
    })
}

pub fn snapshot() -> [Process; MAX_PROCESSES] {
    locked(|table| table.snapshot(crate::sched::process_state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_processes_are_reported() {
        assert_eq!(list(), 0);
        assert!(!is_running(1));
        assert_eq!(wait(0xffffffff), Err(ERROR_NOT_FOUND));
        assert_eq!(kill(0xffffffff), Err(ERROR_NOT_FOUND));
        assert_eq!(waitall(), Ok(()));
    }
}