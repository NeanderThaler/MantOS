use super::address_space::{self, AddressSpace, Pages};
use super::{physical, Pc};
use mantos_core::process::Process;
use mantos_core::program_memory::ProgramMemory;

/// The tables of the kernel that all programs see too.
const KERNEL_PML4: u64 = 0x70000;
const KERNEL_PD: u64 = 0x72000;

/// The physical memory of the PC.
pub struct Ram;

impl Pages for Ram {
    fn allocate(&mut self) -> Option<u64> {
        let page = physical::allocate_page()?;
        if !physical::zero_page(page) {
            physical::free_page(page);
            return None;
        }
        Some(page)
    }

    fn free(&mut self, page: u64) {
        physical::free_page(page);
    }

    fn read(&self, table: u64, index: usize) -> Option<u64> {
        physical::read_entry_checked(table, index)
    }

    fn write(&mut self, table: u64, index: usize, entry: u64) -> bool {
        physical::write_entry_checked(table, index, entry)
    }

    fn forget(&mut self, address: u64) {
        unsafe {
            core::arch::asm!(
                "invlpg [{}]",
                in(reg) address,
                options(nostack, preserves_flags)
            );
        }
    }

    fn pause(&mut self) {
        crate::sched::handle_pending();
    }

    fn memory(&self) -> u64 {
        physical::usable_memory_bytes()
    }
}

fn space(page_directory: u64, process: *mut Process) -> AddressSpace<Ram> {
    AddressSpace { pages: Ram, root: page_directory, process }
}

impl ProgramMemory for Pc {
    type Tables = AddressSpace<Ram>;

    fn with_tables<R>(process: *mut Process, operation: impl FnOnce(&mut Self::Tables) -> R) -> R {
        operation(&mut space(unsafe { (*process).page_directory }, process))
    }
}

pub fn loaded_physical(page_directory: u64, address: u64) -> Option<u64> {
    address_space::loaded_physical(&Ram, page_directory, address)
}

/// See [`AddressSpace::map_new`].
pub fn map_new(page_directory: u64, address: u64, flags: u64, process: *mut Process) -> bool {
    space(page_directory, process).map_new(address, flags)
}

pub fn new_page_directory(process: *mut Process) -> Option<u64> {
    address_space::new_directory(&mut Ram, KERNEL_PML4, KERNEL_PD, process)
}

pub fn physical_address(page_directory: u64, address: u64, write: bool) -> Option<u64> {
    address_space::physical_address(&Ram, page_directory, address, write)
}

pub fn release(page_directory: u64) {
    let flags = crate::sched::interrupt_save();
    address_space::release(&mut Ram, page_directory);
    crate::sched::interrupt_restore(flags);
}
