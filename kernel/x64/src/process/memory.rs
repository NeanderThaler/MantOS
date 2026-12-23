pub use super::allocator::PAGE_SIZE;
use super::page_table::{ADDRESS_MASK, PRESENT_USER};
use super::{page_table, physical, range};
use mantos_core::files::FileSystem;
use mantos_core::process::Process;

pub use range::{IMAGE_END as USER_END, IMAGE_START as USER_START, STACK_END as USER_STACK_TOP};

const IMAGE_PAGES: usize = 256;
const STACK_PAGES: usize = 256;
const INITIAL_STACK_PAGES: usize = 4;
const PAGE_TABLE_PAGES: u32 = 5;
const KERNEL_PAGE_DIRECTORY: u64 = 0x70000;
const KERNEL_PD: *const u64 = 0x72000 as *const u64;
const KERNEL_PAGE_TABLES: *const u64 = 0x73000 as *const u64;
const PROGRAM_BUFFER_SIZE: usize = 262144;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

static mut PROGRAM_BUFFER: [u8; PROGRAM_BUFFER_SIZE] = [0; PROGRAM_BUFFER_SIZE];

#[derive(Clone, Copy)]
pub enum LoadError {
    NotFound,
    NoMemory,
    Invalid,
}

struct Tables {
    pml4: u64,
    pdpt: u64,
    pd: u64,
    image: u64,
    stack: u64,
}

impl Tables {
    fn all(&self) -> [u64; PAGE_TABLE_PAGES as usize] {
        [self.pml4, self.pdpt, self.pd, self.image, self.stack]
    }
}

fn allocate_zeroed_page() -> Option<u64> {
    let page = physical::allocate_page()?;
    if physical::zero_page(page) {
        Some(page)
    } else {
        physical::free_page(page);
        None
    }
}

pub fn stack_page_allowed(address: u64) -> bool {
    address >= range::STACK_START + PAGE_SIZE && address < range::STACK_END
}

fn image_page_flags(flags: u32) -> u64 {
    page_table::user_page(flags & PF_W != 0, flags & PF_X != 0)
}

fn allocate_tables() -> Option<Tables> {
    let mut tables = [0; PAGE_TABLE_PAGES as usize];
    for index in 0..PAGE_TABLE_PAGES as usize {
        let Some(page) = allocate_zeroed_page() else {
            for allocated in tables.iter().take(index) {
                physical::free_page(*allocated);
            }
            return None;
        };
        tables[index] = page;
    }
    Some(Tables {
        pml4: tables[0],
        pdpt: tables[1],
        pd: tables[2],
        image: tables[3],
        stack: tables[4],
    })
}

fn free_image_table(table: u64, first: usize, end: usize) {
    for index in first..end {
        if let Some(entry) = physical::read_entry_checked(table, index) {
            if entry & page_table::PRESENT != 0 {
                physical::free_page(entry & ADDRESS_MASK);
            }
        }
    }
}

fn build_page_tables(tables: &Tables) -> bool {
    if !physical::write_entry_checked(tables.pml4, 0, tables.pdpt | PRESENT_USER)
        || !physical::write_entry_checked(tables.pdpt, 0, tables.pd | PRESENT_USER)
    {
        return false;
    }
    let direct_map = unsafe {
        core::ptr::read((KERNEL_PAGE_DIRECTORY as *const u64).add(256))
    };
    if !physical::write_entry_checked(tables.pml4, 256, direct_map) {
        return false;
    }
    for index in 0..512 {
        if !physical::write_entry_checked(
            tables.pd,
            index,
            unsafe { core::ptr::read(KERNEL_PD.add(index)) },
        ) {
            return false;
        }
    }
    if !physical::write_entry_checked(tables.pd, 2, tables.image | PRESENT_USER)
        || !physical::write_entry_checked(tables.pd, 3, tables.stack | PRESENT_USER)
    {
        return false;
    }

    for index in IMAGE_PAGES..512 {
        let entry = unsafe { core::ptr::read(KERNEL_PAGE_TABLES.add(2 * 512 + index)) };
        if !physical::write_entry_checked(tables.image, index, entry & !0x04) {
            return false;
        }
    }
    for index in 0..IMAGE_PAGES {
        let entry = unsafe { core::ptr::read(KERNEL_PAGE_TABLES.add(3 * 512 + index)) };
        if !physical::write_entry_checked(tables.stack, index, entry & !0x04) {
            return false;
        }
    }
    true
}

/// Fills the image table and the stack table. Returns the pages of each.
fn allocate_user_pages(
    tables: &Tables,
    image: &crate::program::elf::ElfImage,
    file: &[u8],
) -> Result<(u32, u32), LoadError> {
    let mut image_pages = 0;
    for index in 0..IMAGE_PAGES {
        let address = USER_START + index as u64 * PAGE_SIZE;
        let Some(flags) = image.page_flags(address) else {
            continue;
        };
        let page = allocate_zeroed_page().ok_or(LoadError::NoMemory)?;
        if !physical::write_entry_checked(tables.image, index, page | image_page_flags(flags)) {
            physical::free_page(page);
            return Err(LoadError::NoMemory);
        }
        let mapped = physical::map_page(page);
        if mapped == 0 {
            return Err(LoadError::NoMemory);
        }
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(mapped as *mut u8, PAGE_SIZE as usize) };
        image.fill_page(file, address, bytes);
        image_pages += 1;
    }

    let stack_pages = INITIAL_STACK_PAGES as u32;
    for index in IMAGE_PAGES + STACK_PAGES - INITIAL_STACK_PAGES
        ..IMAGE_PAGES + STACK_PAGES
    {
        let page = allocate_zeroed_page().ok_or(LoadError::NoMemory)?;
        if !physical::write_entry_checked(
            tables.stack,
            index,
            page | page_table::user_page(true, false),
        ) {
            physical::free_page(page);
            return Err(LoadError::NoMemory);
        }
    }

    Ok((image_pages, stack_pages))
}

fn fail_load(tables: &Tables) -> LoadError {
    release_allocated(tables);
    LoadError::NoMemory
}

fn release_allocated(tables: &Tables) {
    free_image_table(tables.image, 0, IMAGE_PAGES);
    free_image_table(tables.stack, IMAGE_PAGES, IMAGE_PAGES + STACK_PAGES);
    for table in tables.all() {
        physical::free_page(table);
    }
}

fn load_bytes(bytes: &[u8]) -> Result<(Process, u64), LoadError> {
    let image = crate::program::elf::parse_elf64(bytes).ok_or(LoadError::Invalid)?;
    if image.entry < USER_START || image.entry >= USER_END {
        return Err(LoadError::Invalid);
    }

    if !image.lies_within(USER_START, USER_END) {
        return Err(LoadError::Invalid);
    }

    let Some(tables) = allocate_tables() else {
        return Err(LoadError::NoMemory);
    };
    if !build_page_tables(&tables) {
        return Err(fail_load(&tables));
    }
    let (image_pages, stack_pages) = match allocate_user_pages(&tables, &image, bytes) {
        Ok(pages) => pages,
        Err(_) => return Err(fail_load(&tables)),
    };

    let process = Process {
        page_directory: tables.pml4,
        image_pages,
        stack_pages,
        page_table_pages: PAGE_TABLE_PAGES,
        extra_next: range::ANON_START,
        ..Process::EMPTY
    };
    Ok((process, image.entry))
}

fn load_file<F: FileSystem>(fs: &mut F, path: &str) -> Result<(Process, u64), LoadError> {
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(PROGRAM_BUFFER) as *mut u8,
            PROGRAM_BUFFER_SIZE,
        )
    };
    let size = fs.read(path, bytes).ok_or(LoadError::NotFound)?;
    load_bytes(&bytes[..size])
}

/// Loads a program. Returns the record of its memory and its first address.
pub fn load_process_image<F: FileSystem>(
    fs: &mut F,
    path: &str,
) -> Result<(Process, u64), LoadError> {
    load_with_kernel_address_space(|| load_file(fs, path))
}

pub fn load_process_memory(
    first: u64,
    length: usize,
) -> Result<(Process, u64), LoadError> {
    if length == 0 || length > PROGRAM_BUFFER_SIZE { return Err(LoadError::Invalid); }
    load_with_kernel_address_space(|| {
        let mut page = first;
        let mut copied = 0;
        while copied < length {
            let count = (length - copied).min(4080);
            let output = unsafe {
                core::slice::from_raw_parts_mut(
                    core::ptr::addr_of_mut!(PROGRAM_BUFFER).cast::<u8>().add(copied),
                    count,
                )
            };
            let mapped = physical::kernel_pointer(page).ok_or(LoadError::NotFound)?;
            let next = unsafe { *(mapped as *const u64) };
            unsafe { core::ptr::copy_nonoverlapping(mapped.add(16), output.as_mut_ptr(), count) };
            copied += count;
            page = next;
        }
        load_bytes(unsafe {
            core::slice::from_raw_parts(
                core::ptr::addr_of_mut!(PROGRAM_BUFFER).cast::<u8>(),
                length,
            )
        })
    })
}

fn release_user_tables(page_directory: u64) {
    let Some(pml4_entry) = physical::read_entry_checked(page_directory, 0) else { return };
    if pml4_entry & page_table::PRESENT == 0 {
        return;
    }
    let pdpt = pml4_entry & ADDRESS_MASK;
    let Some(pdpt_entry) = physical::read_entry_checked(pdpt, 0) else { return };
    if pdpt_entry & page_table::PRESENT == 0 {
        return;
    }
    let pd = pdpt_entry & ADDRESS_MASK;
    let mut image = 0;
    let mut stack = 0;
    for (index, table) in [(2, &mut image), (3, &mut stack)] {
        if let Some(entry) = physical::read_entry_checked(pd, index) {
            if entry & page_table::PRESENT != 0 {
                *table = entry & ADDRESS_MASK;
            }
        }
    }
    if image != 0 {
        free_image_table(image, 0, IMAGE_PAGES);
    }
    if stack != 0 {
        free_image_table(stack, IMAGE_PAGES, IMAGE_PAGES + STACK_PAGES);
    }
    for table in [image, stack, pd, pdpt, page_directory] {
        physical::free_page(table);
    }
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
    release_user_tables(page_directory);
    crate::sched::interrupt_restore(flags);
}

fn current_cr3() -> u64 {
    let value: u64;
    unsafe {
        core::arch::asm!("mov rax, cr3", out("rax") value, options(nomem, nostack));
    }
    value
}

fn load_with_kernel_address_space<T>(load: impl FnOnce() -> T) -> T {
    let flags = crate::sched::interrupt_save();
    let user_active = crate::arch::x86_64::user::is_active();
    let previous = current_cr3();
    if user_active {
        unsafe {
            core::arch::asm!("mov cr3, rax", in("rax") 0x70000u64, options(nostack));
        }
    }
    let result = load();
    if user_active {
        unsafe {
            core::arch::asm!("mov cr3, rax", in("rax") previous, options(nostack));
        }
    }
    crate::sched::interrupt_restore(flags);
    result
}

pub fn grow_stack(address: u64) -> bool {
    if !stack_page_allowed(address) {
        return false;
    }
    let flags = crate::sched::interrupt_save();
    let result = (|| {
        let Some(process) = crate::process::current_record() else {
            return false;
        };
        let page_directory = unsafe { (*process).page_directory };
        let Some(pml4_entry) = physical::read_entry_checked(page_directory, 0) else {
            return false;
        };
        if pml4_entry & page_table::PRESENT == 0 {
            return false;
        }
        let pdpt = pml4_entry & ADDRESS_MASK;
        let Some(pdpt_entry) = physical::read_entry_checked(pdpt, 0) else {
            return false;
        };
        if pdpt_entry & page_table::PRESENT == 0 {
            return false;
        }
        let pd = pdpt_entry & ADDRESS_MASK;
        let Some(pd_entry) = physical::read_entry_checked(pd, 3) else {
            return false;
        };
        if pd_entry & page_table::PRESENT == 0 {
            return false;
        }
        let stack = pd_entry & ADDRESS_MASK;
        let index = IMAGE_PAGES + ((address - range::STACK_START) / PAGE_SIZE) as usize;
        let Some(entry) = physical::read_entry_checked(stack, index) else {
            return false;
        };
        if entry & page_table::PRESENT_USER == PRESENT_USER {
            return true;
        }
        if entry & page_table::PRESENT != 0 {
            return false;
        }
        let Some(page) = allocate_zeroed_page() else {
            return false;
        };
        if !physical::write_entry_checked(
            stack,
            index,
            page | page_table::user_page(true, false),
        ) {
            physical::free_page(page);
            return false;
        }
        unsafe {
            core::arch::asm!(
                "invlpg [{}]",
                in(reg) address,
                options(nostack, preserves_flags)
            );
            (*process).extra_pages += 1;
        }
        true
    })();
    crate::sched::interrupt_restore(flags);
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

pub fn copy_from_user(address: u64, output: &mut [u8]) -> bool {
    if output.is_empty() {
        return true;
    }
    if !valid_user_range(address, output.len()) {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(address as *const u8, output.as_mut_ptr(), output.len());
    }
    true
}

pub fn copy_to_user(address: u64, input: &[u8]) -> bool {
    if input.is_empty() {
        return true;
    }
    if !valid_user_range_write(address, input.len(), true) {
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(input.as_ptr(), address as *mut u8, input.len());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elf_flags_control_user_page_permissions() {
        assert_eq!(image_page_flags(5), page_table::user_page(false, true));
        assert_eq!(image_page_flags(4), page_table::user_page(false, false));
        assert_eq!(image_page_flags(6), page_table::user_page(true, false));
        assert_eq!(image_page_flags(7), page_table::user_page(true, true));
        assert_eq!(image_page_flags(5) & page_table::WRITE, 0);
        assert_eq!(image_page_flags(4) & page_table::NOT_EXECUTE, page_table::NOT_EXECUTE);
        assert_eq!(image_page_flags(6) & page_table::NOT_EXECUTE, page_table::NOT_EXECUTE);
    }

    #[test]
    fn user_ranges_match_page_table_indices() {
        assert_eq!((USER_START >> 21) & 0x1ff, 2);
        assert_eq!(((USER_STACK_TOP - PAGE_SIZE) >> 21) & 0x1ff, 3);
        assert_eq!(((USER_STACK_TOP - PAGE_SIZE) >> 12) & 0x1ff, 511);
        assert_eq!((USER_END - USER_START) / PAGE_SIZE, IMAGE_PAGES as u64);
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
