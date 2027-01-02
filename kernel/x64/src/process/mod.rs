//! Processes on the PC. [`mantos_core::process`] keeps the table and its rules;
//! this loads programs, frees their memory and blocks threads.

use core::fmt::Write;

pub mod address_space;
pub mod allocator;
pub mod anonymous;
pub mod memory;
pub mod page_table;
pub mod physical;
pub mod range;

use mantos_core::loader;
use mantos_core::net::stack::Stack;
use mantos_core::process::ProcessTable;
use mantos_core::runtime::{self, Target};
use mantos_core::switching::Threads;
use mantos_core::terminal::Terminals;
use mantos_core::terminal_calls;

pub use mantos_core::process::{EndReason, Process, EXIT_FAULT};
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
    fn log(text: &str) {
        let _ = crate::net::Serial.write_str(text);
    }

    fn table() -> *mut ProcessTable {
        core::ptr::addr_of_mut!(TABLE)
    }

    fn load(path: &str) -> Result<(Process, u64), i32> {
        loader::load_path::<Self>(path)
    }

    fn load_memory(_path: &str, first: u64, length: usize) -> Result<(Process, u64), i32> {
        loader::load_chain::<Self>(first, length)
    }

    fn release_resources(id: u32) {
        crate::drivers::framebuffer::release_graphics(id);
        crate::net::with_stack(|stack| stack.release_process(id));
        terminal_calls::release_process::<Self>(id);
        crate::drivers::xhci::process_ended(id);
        crate::wifi::process_ended(id);
        mantos_core::net_adapter::process_ended::<Self>(id);
    }

    fn total_memory() -> u64 {
        physical::usable_memory_bytes()
    }

    fn used_memory() -> u64 {
        physical::used_memory_bytes()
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

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        crate::fs::file_system().map(|mut files| operation(&mut files))
    }

}

fn locked<T>(operation: impl FnOnce(&mut ProcessTable) -> T) -> T {
    runtime::locked::<Pc, _>(operation)
}

pub fn current_id() -> u32 {
    <Pc as Threads>::current_id()
}

pub fn start(path: &str) -> Result<u32, i32> {
    runtime::start::<Pc>(path, &[])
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
        Some((table.get(index).id, Pc::process_state(index)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mantos_core::runtime::ERROR_NOT_FOUND;

    #[test]
    fn unknown_processes_are_reported() {
        assert!(!is_running(1));
        assert_eq!(wait(0xffffffff), Err(ERROR_NOT_FOUND));
    }
}