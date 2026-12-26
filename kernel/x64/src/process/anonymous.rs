use super::address_space::{self, AddressSpace, Pages};
use super::page_table::ADDRESS_MASK;
use super::{memory, physical, range, Pc};
use mantos_core::loader::{Layout, ProgramLoader};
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

    fn loaded_page(process: &Process, address: u64) -> Option<*mut u8> {
        address_space::loaded_physical(&Ram, process.page_directory, address)
            .and_then(physical::kernel_pointer)
    }

    fn free_memory(process: &Process) {
        let directory = process.page_directory;
        if directory == 0 {
            return;
        }
        let flags = crate::sched::interrupt_save();
        if memory::current_cr3() & ADDRESS_MASK == directory & ADDRESS_MASK {
            unsafe {
                core::arch::asm!("mov cr3, rax", in("rax") KERNEL_PML4, options(nostack));
            }
        }
        address_space::release(&mut Ram, directory);
        physical::free_page(directory);
        crate::sched::interrupt_restore(flags);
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

impl ProgramLoader for Pc {
    const LAYOUT: Layout = Layout {
        image_start: range::IMAGE_START,
        image_end: range::IMAGE_END,
        large_image_start: range::LARGE_IMAGE_START,
        image_limit: range::IMAGE_LIMIT,
        stack_end: range::STACK_END,
        large_stack_end: range::LARGE_STACK_END,
        context_start: range::CONTEXT_START,
        extra_start: range::ANON_START,
    };

    fn new_space(process: *mut Process) -> bool {
        let root = address_space::new_directory(&mut Ram, KERNEL_PML4, KERNEL_PD, process);
        // Safety: the loader's record.
        root.map(|root| unsafe { (*process).page_directory = root }).is_some()
    }
}

pub fn physical_address(page_directory: u64, address: u64, write: bool) -> Option<u64> {
    address_space::physical_address(&Ram, page_directory, address, write)
}
