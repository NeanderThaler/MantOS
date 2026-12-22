//! Processes on the PC. [`mantos_core::process`] keeps the table and its rules;
//! this loads programs, frees their memory and blocks threads.

pub mod allocator;
pub mod anonymous;
pub mod memory;
pub mod page_table;
pub mod physical;
pub mod range;

use mantos_core::net::stack::Stack;
use mantos_core::process::ProcessTable;
use mantos_core::runtime::{self, Target};

pub use mantos_core::process::{Process, EXIT_FAULT};
pub use mantos_core::runtime::{ERROR_INVALID, ERROR_NOT_FOUND, ERROR_NO_MEMORY};
pub use mantos_core::sched::{State as ProcessState, MAX_PROCESSES};

static mut TABLE: ProcessTable = ProcessTable::new();

/// The PC, as the shared process rules see it.
pub enum Pc {}

impl Target for Pc {
    fn interrupt_save() -> usize {
        crate::sched::interrupt_save() as usize
    }

    fn interrupt_restore(saved: usize) {
        crate::sched::interrupt_restore(saved as u64);
    }

    fn current_thread() -> usize {
        crate::sched::current_slot()
    }

    fn current_process() -> Option<usize> {
        crate::sched::current_process()
    }

    fn current_id() -> u32 {
        crate::sched::current_id()
    }

    fn process_state(process: usize) -> ProcessState {
        crate::sched::process_state(process)
    }

    fn yield_now() {
        crate::sched::yield_now();
    }

    fn block_current() {
        crate::sched::block_current();
    }

    fn wake(thread: usize) {
        crate::sched::wake(thread);
    }

    fn wait_event(ticks: u32) -> bool {
        crate::sched::wait_event(ticks)
    }

    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool {
        crate::sched::spawn_user(
            process,
            id,
            entry,
            memory::USER_STACK_TOP,
            memory.page_directory,
            memory::kernel_stack_top(memory.slot),
        )
        .is_ok()
    }

    fn stop_thread(process: usize) {
        crate::sched::kill_user(process);
    }

    fn release_thread(process: usize) {
        crate::sched::reap_user(process);
    }

    fn exit_thread() -> ! {
        crate::sched::exit_current()
    }

    fn table() -> *mut ProcessTable {
        core::ptr::addr_of_mut!(TABLE)
    }

    fn load(path: &str, process: usize) -> Result<(Process, u64), i32> {
        let mut file_system = crate::fs::file_system().ok_or(ERROR_NOT_FOUND)?;
        let loaded = memory::load_process_image(&mut file_system, path, process).map_err(
            |error| match error {
                memory::LoadError::NotFound => ERROR_NOT_FOUND,
                memory::LoadError::NoMemory => ERROR_NO_MEMORY,
                memory::LoadError::Invalid => ERROR_INVALID,
            },
        )?;
        let process = Process {
            slot: loaded.slot,
            page_directory: loaded.page_directory,
            image_pages: loaded.image_pages,
            stack_pages: loaded.stack_pages,
            page_table_pages: loaded.page_table_pages,
            ..Process::EMPTY
        };
        Ok((process, loaded.entry))
    }

    fn free_memory(process: &Process) {
        memory::release_process(process.slot, process.page_directory);
    }

    fn release_resources(id: u32) {
        crate::drivers::framebuffer::release_graphics(id);
        crate::net::with_stack(|stack| stack.release_process(id));
        crate::terminal::release_process(id);
    }

    fn memory_bytes(process: &Process) -> u64 {
        let (pages, tables) = anonymous::memory_usage(process.slot);
        (process.pages() + pages + tables) * memory::PAGE_SIZE
    }

    fn total_memory() -> u64 {
        physical::usable_memory_bytes()
    }

    fn cpu_stats() -> (u64, u64) {
        crate::sched::cpu_stats()
    }

    fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
        crate::net::with_stack(operation)
    }

    fn writable(address: u64, length: usize) -> bool {
        memory::valid_user_range(address, length)
    }

    fn copy_from_user(address: u64, output: &mut [u8]) -> bool {
        memory::copy_from_user(address, output)
    }

    fn copy_to_user(address: u64, input: &[u8]) -> bool {
        memory::copy_to_user(address, input)
    }
}

fn locked<T>(operation: impl FnOnce(&mut ProcessTable) -> T) -> T {
    runtime::locked::<Pc, _>(operation)
}

pub fn current_address_space() -> Option<(u64, usize)> {
    locked(|table| {
        let index = crate::sched::current_process()?;
        let page_directory = table.get(index).page_directory;
        (page_directory != 0).then_some((page_directory, index))
    })
}

pub fn start(path: &str) -> Result<u32, i32> {
    runtime::start::<Pc>(path, &[])
}

pub fn exit_active(status: i32) -> ! {
    runtime::exit::<Pc>(status)
}

pub fn wait(pid: u32) -> Result<i32, i32> {
    runtime::wait::<Pc>(pid)
}

pub fn waitall() -> Result<(), i32> {
    runtime::wait_all::<Pc>()
}

pub fn current_terminal() -> u64 {
    runtime::current_terminal::<Pc>()
}

pub fn attach_current(terminal: u64) {
    if let Some(index) = crate::sched::current_process() {
        locked(|table| table.attach(index, terminal));
    }
}

pub fn end_terminal(terminal: u64) {
    runtime::end_terminal::<Pc>(terminal);
}

pub fn interrupt_foreground(shell: u32) -> bool {
    runtime::interrupt_foreground::<Pc>(shell)
}

pub fn account_tick(index: usize) {
    locked(|table| table.account_tick(index));
}

pub fn is_running(pid: u32) -> bool {
    runtime::is_running::<Pc>(pid)
}

pub fn snapshot() -> [Process; MAX_PROCESSES] {
    locked(|table| table.snapshot(crate::sched::process_state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_processes_are_reported() {
        assert!(!is_running(1));
        assert_eq!(wait(0xffffffff), Err(ERROR_NOT_FOUND));
        assert_eq!(waitall(), Ok(()));
    }
}