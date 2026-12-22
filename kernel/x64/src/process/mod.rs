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
use mantos_core::terminal::Terminals;
use mantos_core::terminal_calls;

use crate::drivers::ata::AtaDrive;
use crate::fs::Fat32;

pub use mantos_core::process::{Process, EXIT_FAULT};
pub use mantos_core::runtime::{ERROR_INVALID, ERROR_NOT_FOUND, ERROR_NO_MEMORY};
pub use mantos_core::sched::{State as ProcessState, MAX_PROCESSES};

static mut TABLE: ProcessTable = ProcessTable::new();
static mut TERMINALS: Terminals = Terminals::new();

/// The PC, as the shared process rules see it.
pub enum Pc {}

impl Target for Pc {
    type Files = Fat32<AtaDrive>;
    type Console = crate::console::Console;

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

    fn notify() {
        crate::sched::notify();
    }

    fn return_event() {
        crate::sched::return_event();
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
        terminal_calls::release_process::<Self>(id);
    }

    fn memory_bytes(process: &Process) -> u64 {
        let (pages, tables) = anonymous::memory_usage(process.slot);
        let grown_stack = u64::from(memory::grown_stack_pages(process.slot));
        (process.pages() + pages + tables + grown_stack) * memory::PAGE_SIZE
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

    fn terminals() -> *mut Terminals {
        core::ptr::addr_of_mut!(TERMINALS)
    }

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        crate::fs::file_system().map(|mut files| operation(&mut files))
    }

    /// Programs can write everything that they can read.
    fn user_memory(address: u64, length: usize, _: bool) -> Option<*mut [u8]> {
        if length == 0 {
            return Some(&mut []);
        }
        memory::valid_user_range(address, length)
            .then(|| core::ptr::slice_from_raw_parts_mut(address as *mut u8, length))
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