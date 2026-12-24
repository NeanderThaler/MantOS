//! Processes on the PC. [`mantos_core::process`] keeps the table and its rules;
//! this loads programs, frees their memory and blocks threads.

use core::fmt::Write;

pub mod allocator;
pub mod anonymous;
pub mod memory;
pub mod page_table;
pub mod physical;
pub mod range;

use mantos_core::files::FileSystem;
use mantos_core::net::stack::Stack;
use mantos_core::process::ProcessTable;
use mantos_core::runtime::{self, Target};
use mantos_core::terminal::Terminals;
use mantos_core::terminal_calls;

use crate::arch::x86_64::user::UserStart;

pub use mantos_core::process::{EndReason, Process, EXIT_FAULT};
pub use mantos_core::runtime::{ERROR_INVALID, ERROR_NOT_FOUND, ERROR_NO_MEMORY};
pub use mantos_core::sched::State as ProcessState;

static mut TABLE: ProcessTable = ProcessTable::new();
static mut TERMINALS: Terminals = Terminals::new();
static mut MESSAGES: mantos_core::messages::Messages = mantos_core::messages::Messages::new();
/// The PC, as the shared process rules see it.
pub enum Pc {}

#[cfg(all(not(test), target_os = "none"))]
fn reset(flush: bool) -> ! {
    if flush {
        crate::sched::hold();
        crate::fs::flush_disk();
    }
    let _flags = crate::sched::interrupt_save();
    for _ in 0..100_000 {
        if crate::drivers::port::inb(0x64) & 2 == 0 {
            crate::drivers::port::outb(0x64, 0xfe);
            // Give the keyboard controller time to reset before the fallback.
            for _ in 0..1_000_000 {
                core::hint::spin_loop();
            }
            break;
        }
    }
    #[repr(C, packed)]
    struct IdtPointer {
        limit: u16,
        base: u64,
    }
    let idt = IdtPointer { limit: 0, base: 0 };
    unsafe {
        core::arch::asm!("cli");
        core::arch::asm!("lidt [{}]", in(reg) core::ptr::addr_of!(idt), options(nostack));
        core::arch::asm!("int3");
    }
    loop {}
}

#[cfg(all(not(test), target_os = "none"))]
pub fn restart() -> ! {
    reset(true)
}

#[cfg(all(not(test), target_os = "none"))]
pub fn restart_without_flush() -> ! {
    reset(false)
}

#[cfg(any(test, not(target_os = "none")))]
pub fn restart() -> ! {
    panic!("restart is unavailable in host tests")
}

#[cfg(any(test, not(target_os = "none")))]
pub fn restart_without_flush() -> ! {
    panic!("restart is unavailable in host tests")
}

impl Target for Pc {
    type Files = crate::fs::PcFiles;
    type Console = crate::console::Console;
    const STACK_SIZE: usize = crate::sched::STACK_SIZE as usize;

    fn interrupt_save() -> usize {
        crate::sched::interrupt_save() as usize
    }

    fn interrupt_restore(saved: usize) {
        crate::sched::interrupt_restore(saved as u64);
    }

    fn log(text: &str) {
        let _ = crate::net::Serial.write_str(text);
    }

    fn enable_interrupts() {
        crate::arch::x86_64::idt::enable_interrupts();
    }

    fn current_thread() -> usize {
        crate::sched::current_slot()
    }

    fn current_process() -> Option<usize> {
        crate::sched::current_program()
    }

    fn current_thread_process() -> usize {
        crate::sched::current_process().unwrap_or(0)
    }

    fn current_thread_number() -> u32 {
        crate::sched::current_id()
    }

    fn current_id() -> u32 {
        crate::sched::current_program_id().unwrap_or_else(crate::sched::current_id)
    }

    fn process_state(process: usize) -> ProcessState {
        crate::sched::process_state(process)
    }

    fn yield_now() {
        crate::sched::yield_now();
    }

    fn hold() {
        crate::sched::hold();
    }

    fn release() {
        crate::sched::release();
    }

    fn clear_hold() {
        crate::sched::clear_hold();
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

    fn wait_event_kind(ticks: u32, mask: u32) -> bool {
        crate::sched::wait_event_kind(ticks, mask)
    }

    fn notify(kind: u32) {
        crate::sched::notify(kind);
    }

    fn return_event(mask: u32) {
        crate::sched::return_event(mask);
    }

    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool {
        let start = UserStart {
            entry,
            stack: if memory.stack_top == 0 { memory::USER_STACK_TOP } else { memory.stack_top },
            argument: 0,
            thread_pointer: 0,
        };
        crate::sched::spawn_user(process, id, start, memory.page_directory)
    }

    fn start_additional_thread(
        thread: usize,
        id: u32,
        memory: &Process,
        start: runtime::ThreadStart,
    ) -> bool {
        let start = UserStart {
            entry: start.entry as u64,
            stack: start.stack_top as u64,
            argument: start.argument as u64,
            thread_pointer: start.thread_pointer as u64,
        };
        let (program, program_id) = locked(|table| {
            let program = table.program_index(thread);
            (program, table.get(program).id)
        });
        crate::sched::spawn_user_at(thread, program, program_id, id, start, memory.page_directory)
    }

    fn stop_thread(process: usize) {
        crate::sched::kill_user(process);
    }

    fn release_thread(process: usize) -> usize {
        crate::sched::reap_user(process)
    }

    fn exit_thread() -> ! {
        crate::sched::exit_current()
    }

    fn table() -> *mut ProcessTable {
        core::ptr::addr_of_mut!(TABLE)
    }

    fn load(path: &str) -> Result<(Process, u64), i32> {
        let length = Self::files_with_interrupts(|files| memory::program_length(files, path));
        length
            .unwrap_or(Err(memory::LoadError::NotFound))
            .and_then(|length| {
                memory::load_reader(
                    |offset, output| {
                        let read = |files: &mut Self::Files| {
                            FileSystem::read_range(files, path, offset, output)
                        };
                        Self::files_with_interrupts(read).flatten()
                    },
                    length,
                )
            })
            .map_err(|error| match error {
                memory::LoadError::NotFound => ERROR_NOT_FOUND,
                memory::LoadError::NoMemory => ERROR_NO_MEMORY,
                memory::LoadError::Invalid => ERROR_INVALID,
            })
    }

    fn load_memory(path: &str, first: u64, length: usize) -> Result<(Process, u64), i32> {
        let _ = path;
        memory::load_process_memory(first, length).map_err(|error| match error {
            memory::LoadError::NotFound => ERROR_NOT_FOUND,
            memory::LoadError::NoMemory => ERROR_NO_MEMORY,
            memory::LoadError::Invalid => ERROR_INVALID,
        })
    }

    fn map_context(process: &mut Process, pages: u32) -> bool {
        memory::map_context(process, pages)
    }

    fn context_pointer(process: &Process, address: u64) -> Option<*mut u8> {
        let page = anonymous::loaded_physical(process.page_directory, address)?;
        physical::kernel_pointer(page).map(|pointer| unsafe { pointer.add((address & 0xfff) as usize) })
    }

    fn free_memory(process: &Process) {
        memory::release_process(process.page_directory);
    }

    fn release_resources(id: u32) {
        crate::drivers::framebuffer::release_graphics(id);
        crate::net::with_stack(|stack| stack.release_process(id));
        terminal_calls::release_process::<Self>(id);
    }

    fn allocate_block(order: usize) -> Option<*mut u8> {
        physical::allocate_block(order)
    }

    fn free_block(block: *mut u8, order: usize) {
        physical::free_block(block, order);
    }

    fn total_memory() -> u64 {
        physical::usable_memory_bytes()
    }

    fn used_memory() -> u64 {
        physical::used_memory_bytes()
    }

    fn cpu_stats() -> (u64, u64) {
        crate::sched::cpu_stats()
    }

    fn clock_us() -> u64 {
        crate::drivers::timer::clock_us()
    }

    fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
        crate::net::with_stack(operation)
    }

    fn terminals() -> *mut Terminals {
        core::ptr::addr_of_mut!(TERMINALS)
    }

    fn messages() -> *mut mantos_core::messages::Messages {
        core::ptr::addr_of_mut!(MESSAGES)
    }

    fn allocate_page() -> Option<u64> {
        physical::allocate_page()
    }

    fn page_pointer(page: u64) -> Option<*mut u8> {
        physical::kernel_pointer(page)
    }
    fn free_page(page: u64) {
        physical::free_page(page);
    }

    fn zero_page(page: u64) -> bool {
        physical::zero_page(page)
    }

    fn pause() {
        crate::sched::handle_pending();
    }

    fn shared_range(id: u32, pages: usize) -> Option<u64> {
        record(id).and_then(|process| anonymous::shared_range(process, pages))
    }

    fn map_shared_page(id: u32, address: u64, page: *mut u8, writable: bool) -> bool {
        record(id).is_some_and(|process| anonymous::map_shared(process, address, page as u64, writable))
    }

    fn unmap_shared_page(id: u32, address: u64) -> bool {
        record(id).is_some_and(|process| anonymous::unmap_shared(process, id, address))
    }

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        crate::fs::file_system().map(|mut files| operation(&mut files))
    }

    /// Programs can write everything that they can read.
    fn user_memory(address: u64, length: usize, write: bool) -> Option<*mut [u8]> {
        if length == 0 {
            return Some(&mut []);
        }
        memory::valid_user_range_write(address, length, write)
            .then(|| core::ptr::slice_from_raw_parts_mut(address as *mut u8, length))
    }
}

fn locked<T>(operation: impl FnOnce(&mut ProcessTable) -> T) -> T {
    runtime::locked::<Pc, _>(operation)
}

pub fn current_process() -> Option<usize> {
    <Pc as Target>::current_process()
}

pub fn current_id() -> u32 {
    <Pc as Target>::current_id()
}

/// The record of the running program, which stays at its place.
pub fn current_record() -> Option<*mut Process> {
    let index = current_process()?;
    Some(locked(|table| table.record(index)))
}

pub fn record(id: u32) -> Option<*mut Process> {
    locked(|table| table.find(id).map(|index| table.record(index)))
}

pub fn start(path: &str) -> Result<u32, i32> {
    runtime::start::<Pc>(path, &[])
}

pub fn exit_active(status: i32) -> ! {
    runtime::exit::<Pc>(status)
}

pub fn fault_active() -> ! {
    runtime::exit_with_reason::<Pc>(EXIT_FAULT, EndReason::Fault)
}

pub fn wait(pid: u32) -> Result<i32, i32> {
    runtime::wait::<Pc>(pid)
}

pub fn account_tick(index: usize) {
    locked(|table| table.account_tick(index));
}

pub fn is_running(pid: u32) -> bool {
    runtime::is_running::<Pc>(pid)
}

/// The next process after an ID, and its state.
pub fn next_after(id: u32) -> Option<(u32, ProcessState)> {
    locked(|table| {
        let index = table.next_after(id)?;
        Some((table.get(index).id, crate::sched::process_state(index)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_processes_are_reported() {
        assert!(!is_running(1));
        assert_eq!(wait(0xffffffff), Err(ERROR_NOT_FOUND));
    }
}