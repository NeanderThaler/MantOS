pub use super::allocator::PAGE_SIZE;
use super::page_table::ADDRESS_MASK;
use super::{page_table, physical, range};
use mantos_core::files::FileSystem;
use mantos_core::process::Process;

pub use range::STACK_END as USER_STACK_TOP;

const KERNEL_PAGE_DIRECTORY: u64 = 0x70000;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

#[derive(Clone, Copy)]
pub enum LoadError {
    NotFound,
    NoMemory,
    Invalid,
}

pub fn stack_page_allowed(address: u64) -> bool {
    (address >= range::STACK_START + PAGE_SIZE && address < range::STACK_END)
        || (address >= range::LARGE_STACK_START + PAGE_SIZE
            && address < range::LARGE_STACK_END)
}

fn image_page_flags(flags: u32) -> u64 {
    page_table::user_page(flags & PF_W != 0, flags & PF_X != 0)
}

/// Loads a program. Returns the record of its memory and its first address.
/// Loads a program piece by piece. Other threads may run in between.
#[inline(never)]
pub fn load_reader(
    mut read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
    file_length: u64,
) -> Result<(Process, u64), LoadError> {
    let mut process = Process {
        extra_next: range::ANON_START,
        stack_top: 0,
        context_address: range::CONTEXT_START,
        ..Process::EMPTY
    };
    let directory = super::anonymous::new_page_directory(&mut process)
        .ok_or(LoadError::NoMemory)?;
    process.page_directory = directory;
    let scratch_page = match physical::allocate_page() {
        Some(page) => page,
        None => {
            super::anonymous::release(directory);
            physical::free_page(directory);
            return Err(LoadError::NoMemory);
        }
    };
    if !physical::zero_page(scratch_page) {
        physical::free_page(scratch_page);
        super::anonymous::release(directory);
        physical::free_page(directory);
        return Err(LoadError::NoMemory);
    }
    let scratch = unsafe {
        &mut *(physical::kernel_pointer(scratch_page).unwrap() as *mut crate::program::elf::StreamBuffers)
    };
    let mut entry = 0;
    let result = (|| {
        let image = crate::program::elf::load_stream_with_length_scratch(
            |offset, output| read(offset, output),
            file_length,
            range::IMAGE_START,
            range::IMAGE_END,
            range::LARGE_IMAGE_START,
            range::IMAGE_LIMIT,
            |address, flags| {
                if super::anonymous::loaded_physical(directory, address).is_some() {
                    return true;
                }
                crate::sched::handle_pending();
                let page = physical::allocate_page();
                let Some(page) = page else { return false };
                if !physical::zero_page(page)
                    || !super::anonymous::map_loaded(
                        directory,
                        address,
                        page,
                        image_page_flags(flags),
                        &mut process,
                    )
                {
                    physical::free_page(page);
                    return false;
                }
                process.image_pages += 1;
                true
            },
            |address, load| {
                super::anonymous::loaded_physical(directory, address)
                    .and_then(physical::kernel_pointer)
                    .is_some_and(|page| {
                        load(unsafe { core::slice::from_raw_parts_mut(page, PAGE_SIZE as usize) })
                    })
            },
            scratch,
        )
        .ok_or(LoadError::Invalid)?;
        entry = image.entry;
        let large = !image.lies_within(range::IMAGE_START, range::IMAGE_END);
        process.stack_top = if large { range::LARGE_STACK_END } else { range::STACK_END };
        for index in 0..4u32 {
            let address = process.stack_top - (index + 1) as u64 * PAGE_SIZE;
            let page = physical::allocate_page().ok_or(LoadError::NoMemory)?;
            if !physical::zero_page(page)
                || !super::anonymous::map_loaded(
                    directory,
                    address,
                    page,
                    super::page_table::user_page(true, false),
                    &mut process,
                )
            {
                physical::free_page(page);
                return Err(LoadError::NoMemory);
            }
            process.stack_pages += 1;
        }
        Ok((process, entry))
    })();
    physical::free_page(scratch_page);
    if result.is_err() {
        super::anonymous::release(directory);
        physical::free_page(directory);
    }
    result
}

/// Empty pages for what a program gets from its parent. See `Target::map_context`.
pub fn map_context(process: &mut Process, pages: u32) -> bool {
    for index in 0..pages {
        let address = process.context_address + u64::from(index) * PAGE_SIZE;
        let Some(page) = physical::allocate_page() else { return false };
        let directory = process.page_directory;
        let flags = super::page_table::user_page(true, false);
        if !physical::zero_page(page)
            || !super::anonymous::map_loaded(directory, address, page, flags, process)
        {
            physical::free_page(page);
            return false;
        }
        process.context_pages += 1;
    }
    true
}

/// The size of a program file, if it is not too large.
pub fn program_length<F: FileSystem>(fs: &mut F, path: &str) -> Result<u64, LoadError> {
    if !fs.is_file(path) {
        return Err(LoadError::NotFound);
    }
    fs.file_size(path).filter(|&length| length <= range::IMAGE_LIMIT).ok_or(LoadError::Invalid)
}

#[inline(never)]
pub fn load_process_memory(
    first: u64,
    length: usize,
) -> Result<(Process, u64), LoadError> {
    if length == 0 || length as u64 > range::IMAGE_LIMIT { return Err(LoadError::Invalid); }
    load_reader(|offset, output| {
        let mut page = first;
            for _ in 0..offset / 4080 {
                let mapped = physical::kernel_pointer(page)?;
                page = unsafe { *(mapped as *const u64) };
                if page == 0 { return None; }
            }
            let mut within = (offset % 4080) as usize;
            let count = output.len().min(length.saturating_sub(offset as usize));
            let mut copied = 0;
            while copied < count {
                if within == 4080 {
                    let mapped = physical::kernel_pointer(page)?;
                    page = unsafe { *(mapped as *const u64) };
                    within = 0;
                    if page == 0 { return None; }
                }
                let mapped = physical::kernel_pointer(page)?;
                let amount = (count - copied).min(4080 - within);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        mapped.add(16 + within),
                        output.as_mut_ptr().add(copied),
                        amount,
                    );
                }
                copied += amount;
                within += amount;
            }
        Some(copied)
    }, length as u64)
}

pub fn release_process(page_directory: u64) {
    if page_directory == 0 {
        return;
    }
    let flags = crate::sched::interrupt_save();
    if current_cr3() & ADDRESS_MASK == page_directory & ADDRESS_MASK {
        unsafe {
            core::arch::asm!("mov cr3, rax", in("rax") KERNEL_PAGE_DIRECTORY, options(nostack));
        }
    }
    super::anonymous::release(page_directory);
    physical::free_page(page_directory);
    crate::sched::interrupt_restore(flags);
}

fn current_cr3() -> u64 {
    let value: u64;
    unsafe {
        core::arch::asm!("mov rax, cr3", out("rax") value, options(nomem, nostack));
    }
    value
}

pub fn grow_stack(address: u64) -> bool {
    crate::sched::hold();
    if !stack_page_allowed(address) {
        crate::sched::release();
        return false;
    }
    let flags = crate::sched::interrupt_save();
    let result = crate::process::current_record().is_some_and(|process| {
        let process = unsafe { &mut *process };
        if super::anonymous::loaded_physical(process.page_directory, address).is_some() {
            return true;
        }
        let page = physical::allocate_page();
        let Some(page) = page else { return false };
        if !physical::zero_page(page)
            || !super::anonymous::map_loaded(
                process.page_directory,
                address,
                page,
                page_table::user_page(true, false),
                process,
            )
        {
            physical::free_page(page);
            return false;
        }
        process.extra_pages += 1;
        true
    });
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

fn table_entry(table: u64, index: usize) -> Option<u64> {
    super::physical::read_entry_checked(table, index)
}

fn user_page_mapped(address: u64) -> bool {
    page_table::user_page_mapped(current_cr3(), address, table_entry)
}

pub fn valid_user_range(address: u64, length: usize) -> bool {
    crate::arch::x86_64::user::is_active()
        && range::mapped_range(address, length, |page| {
            user_page_mapped(page) || grow_stack(page)
        })
}

pub fn valid_user_range_write(address: u64, length: usize, write: bool) -> bool {
    crate::arch::x86_64::user::is_active()
        && range::mapped_range(address, length, |page| {
            if stack_page_allowed(page) {
                grow_stack(page);
            }
            super::anonymous::physical_address(current_cr3(), page, write).is_some()
        })
}

pub fn copy_to_user(address: u64, input: &[u8]) -> bool {
    if input.is_empty() {
        return true;
    }
    crate::sched::hold();
    let result = (|| {
        if !valid_user_range_write(address, input.len(), true) {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(input.as_ptr(), address as *mut u8, input.len());
        }
        true
    })();
    crate::sched::release();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elf_flags_control_user_page_permissions() {
        assert_eq!(image_page_flags(4), page_table::user_page(false, false));
        assert_eq!(image_page_flags(5), page_table::user_page(false, true));
        assert_eq!(image_page_flags(6), page_table::user_page(true, false));
        assert_eq!(image_page_flags(7), page_table::user_page(true, true));
    }

    #[test]
    fn only_stack_addresses_above_the_guard_page_can_grow() {
        assert!(!stack_page_allowed(0));
        assert!(!stack_page_allowed(range::STACK_START));
        assert!(!stack_page_allowed(range::STACK_START + PAGE_SIZE - 1));
        assert!(stack_page_allowed(range::STACK_START + PAGE_SIZE));
        assert!(stack_page_allowed(range::STACK_START + PAGE_SIZE + 1));
        assert!(stack_page_allowed(range::STACK_END - 1));
        assert!(!stack_page_allowed(range::STACK_END));
        assert!(!stack_page_allowed(u64::MAX));
    }
}
