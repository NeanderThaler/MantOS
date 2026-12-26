use super::address_space::{self, AddressSpace, Pages};
use super::{page_table, physical, range};
use mantos_core::extra_memory::{self, Area, INVALID, NOT_MAPPED, NOT_USER};
use mantos_core::process::Process;
use mantos_core::pages::PAGE_SIZE;
use mantos_core::runtime::{self, ERROR_BUSY};

/// The tables of the kernel that all programs see too.
const KERNEL_PML4: u64 = 0x70000;
const KERNEL_PD: u64 = 0x72000;

/// The physical memory of the PC.
struct Ram;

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
}

fn space(page_directory: u64, process: *mut Process) -> AddressSpace<Ram> {
    AddressSpace { pages: Ram, root: page_directory, process }
}

fn space_of(process: *mut Process) -> AddressSpace<Ram> {
    space(unsafe { (*process).page_directory }, process)
}

pub fn loaded_physical(page_directory: u64, address: u64) -> Option<u64> {
    address_space::loaded_physical(&Ram, page_directory, address)
}

/// See [`AddressSpace::map_new`].
pub fn map_new(page_directory: u64, address: u64, flags: u64, process: *mut Process) -> bool {
    space(page_directory, process).map_new(address, flags)
}

/// See [`AddressSpace::grow_stack`].
pub fn grow_stack(process: *mut Process, address: u64) -> bool {
    space_of(process).grow_stack(address)
}

pub fn new_page_directory(process: *mut Process) -> Option<u64> {
    address_space::new_directory(&mut Ram, KERNEL_PML4, KERNEL_PD, process)
}

pub fn physical_address(page_directory: u64, address: u64, write: bool) -> Option<u64> {
    address_space::physical_address(&Ram, page_directory, address, write)
}

pub fn shared_range(process: *mut Process, pages: usize) -> Option<u64> {
    let size = (pages as u64).checked_mul(PAGE_SIZE as u64)?;
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let range = extra_memory::find_range(&mut space_of(process), &area(process), size);
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    range
}

pub fn map_shared(process: *mut Process, address: u64, page: u64, writable: bool) -> bool {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let page_flags = page_table::user_page(writable, false) | page_table::SHARED_PAGE;
    let mapped = space_of(process).map_page(address, page, page_flags);
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    mapped
}

pub fn unmap_shared(process: *mut Process, owner: u32, address: u64) -> bool {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let unmapped = !runtime::user_range_busy::<super::Pc>(owner, address, PAGE_SIZE)
        && space_of(process).unmap_shared(address);
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    unmapped
}

fn area(process: *mut Process) -> Area {
    Area {
        start: range::ANON_START,
        end: range::USER_CANONICAL_END,
        next: unsafe { (*process).extra_next },
        memory: physical::usable_memory_bytes(),
    }
}

pub fn map(length: u64) -> i64 {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let result = crate::process::current_record().map_or(NOT_USER, |process| {
        let mut area = area(process);
        let address = extra_memory::map(&mut space_of(process), &mut area, length);
        unsafe { (*process).extra_next = area.next };
        address
    });
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

pub fn unmap(address: u64, length: u64) -> i64 {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let result = if runtime::user_range_busy::<super::Pc>(crate::process::current_id(), address, length) {
        i64::from(ERROR_BUSY)
    } else {
        crate::process::current_record().map_or(NOT_USER, |process| {
            extra_memory::unmap(&mut space_of(process), &area(process), address, length)
        })
    };
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

pub fn guard(address: u64) -> i64 {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let result = if runtime::user_range_busy::<super::Pc>(crate::process::current_id(), address, PAGE_SIZE) {
        i64::from(ERROR_BUSY)
    } else {
        crate::process::current_record().map_or(NOT_USER, |process| {
            let area = area(process);
            if address < area.start || address >= area.end || address & (PAGE_SIZE - 1) != 0 {
                return INVALID;
            }
            if space_of(process).guard_page(address) { 0 } else { NOT_MAPPED }
        })
    };
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

pub fn is_guard(address: u64) -> bool {
    crate::process::current_record()
        .is_some_and(|process| space_of(process).is_guard(address))
}

pub fn release(page_directory: u64) {
    let flags = crate::sched::interrupt_save();
    address_space::release(&mut Ram, page_directory);
    crate::sched::interrupt_restore(flags);
}
