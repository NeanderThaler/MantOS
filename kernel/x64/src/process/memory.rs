pub use super::allocator::PAGE_SIZE;
use super::page_table::{ADDRESS_MASK, PRESENT_USER};
use super::{page_table, physical, range};
use crate::drivers::block::BlockDevice;
use crate::fs::Fat32;

pub use range::{IMAGE_END as USER_END, IMAGE_START as USER_START, STACK_END as USER_STACK_TOP};

const IMAGE_PAGES: usize = 256;
const STACK_PAGES: usize = 256;
const PAGE_TABLE_PAGES: u32 = 5;
const KERNEL_PAGE_DIRECTORY: u64 = 0x70000;
const KERNEL_PD: *const u64 = 0x72000 as *const u64;
const KERNEL_PAGE_TABLES: *const u64 = 0x73000 as *const u64;
const PROGRAM_BUFFER_SIZE: usize = 262144;

static mut PROGRAM_BUFFER: [u8; PROGRAM_BUFFER_SIZE] = [0; PROGRAM_BUFFER_SIZE];

pub struct LoadedImage {
    pub slot: usize,
    pub entry: u64,
    pub page_directory: u64,
    pub image_pages: u32,
    pub stack_pages: u32,
    pub page_table_pages: u32,
}

#[derive(Clone, Copy)]
pub enum LoadError {
    NotFound,
    NoMemory,
    Invalid,
}

pub fn kernel_stack_top(slot: usize) -> u64 {
    crate::sched::kernel_stack_top(crate::sched::USER_SLOT_BASE + slot)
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

fn image_page_indices(image: &crate::program::elf::ElfImage) -> [bool; IMAGE_PAGES] {
    let mut needed = [false; IMAGE_PAGES];
    for index in 0..image.segment_count {
        let segment = image.segments[index];
        if segment.mem_size == 0 {
            continue;
        }
        let first = ((segment.vaddr - USER_START) / PAGE_SIZE) as usize;
        let last = ((segment.vaddr + segment.mem_size - 1 - USER_START) / PAGE_SIZE) as usize;
        for page in needed.iter_mut().take(last + 1).skip(first) {
            *page = true;
        }
    }
    needed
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

fn copy_segment(bytes: &[u8], tables: &Tables, segment: crate::program::elf::ProgramSegment) -> bool {
    let mut source = segment.file_offset as usize;
    let mut remaining = segment.file_size as usize;
    let mut address = segment.vaddr;
    while remaining != 0 {
        let Some(page) = physical::read_entry_checked(tables.image, ((address - USER_START) / PAGE_SIZE) as usize) else {
            return false;
        };
        if page & page_table::PRESENT == 0 {
            return false;
        }
        let offset = (address & (PAGE_SIZE - 1)) as usize;
        let length = remaining.min((PAGE_SIZE as usize) - offset);
        let mapped = physical::map_page(page & ADDRESS_MASK);
        if mapped == 0 {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(source),
                (mapped as *mut u8).add(offset),
                length,
            );
        }
        source += length;
        remaining -= length;
        address += length as u64;
    }
    true
}

fn allocate_user_pages(tables: &Tables, image: &crate::program::elf::ElfImage, bytes: &[u8]) -> Result<(u32, u32), LoadError> {
    let needed = image_page_indices(image);
    let mut image_pages = 0;
    for index in 0..IMAGE_PAGES {
        if !needed[index] {
            continue;
        }
        let page = allocate_zeroed_page().ok_or(LoadError::NoMemory)?;
        if !physical::write_entry_checked(tables.image, index, page | PRESENT_USER) {
            physical::free_page(page);
            return Err(LoadError::NoMemory);
        }
        image_pages += 1;
    }

    let mut stack_pages = 0;
    for index in IMAGE_PAGES..IMAGE_PAGES + STACK_PAGES {
        let page = allocate_zeroed_page().ok_or(LoadError::NoMemory)?;
        if !physical::write_entry_checked(tables.stack, index, page | PRESENT_USER) {
            physical::free_page(page);
            return Err(LoadError::NoMemory);
        }
        stack_pages += 1;
    }

    for index in 0..image.segment_count {
        let segment = image.segments[index];
        if segment.mem_size != 0 && !copy_segment(bytes, tables, segment) {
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

fn load_into_slot<B: BlockDevice>(
    fs: &mut Fat32<B>,
    path: &str,
    slot: usize,
) -> Result<LoadedImage, LoadError> {
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(PROGRAM_BUFFER) as *mut u8,
            PROGRAM_BUFFER_SIZE,
        )
    };
    let size = fs.read_file(path, bytes).ok_or(LoadError::NotFound)?;
    let image = crate::program::elf::parse_elf64(&bytes[..size]).ok_or(LoadError::Invalid)?;
    if image.entry < USER_START || image.entry >= USER_END {
        return Err(LoadError::Invalid);
    }

    for index in 0..image.segment_count {
        let segment = image.segments[index];
        if segment.mem_size == 0 {
            continue;
        }
        let segment_end = segment
            .vaddr
            .checked_add(segment.mem_size)
            .ok_or(LoadError::Invalid)?;
        if segment.vaddr < USER_START || segment_end > USER_END {
            return Err(LoadError::Invalid);
        }
        let file_end = segment
            .file_offset
            .checked_add(segment.file_size)
            .ok_or(LoadError::Invalid)?;
        if file_end > size as u64 || segment.file_size > segment.mem_size {
            return Err(LoadError::Invalid);
        }
    }

    let kernel_stack_base = kernel_stack_top(slot) - crate::sched::STACK_SIZE;
    unsafe {
        core::ptr::write_bytes(kernel_stack_base as *mut u8, 0, crate::sched::STACK_SIZE as usize);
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

    Ok(LoadedImage {
        slot,
        entry: image.entry,
        page_directory: tables.pml4,
        image_pages,
        stack_pages,
        page_table_pages: PAGE_TABLE_PAGES,
    })
}

pub fn load_process_image<B: BlockDevice>(
    fs: &mut Fat32<B>,
    path: &str,
    slot: usize,
) -> Result<LoadedImage, LoadError> {
    if slot >= crate::process::MAX_PROCESSES {
        return Err(LoadError::Invalid);
    }
    load_with_kernel_address_space(|| load_into_slot(fs, path, slot))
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

pub fn release_process(slot: usize, page_directory: u64) {
    if slot >= crate::process::MAX_PROCESSES || page_directory == 0 {
        return;
    }
    let flags = crate::sched::interrupt_save();
    if current_cr3() & ADDRESS_MASK == page_directory & ADDRESS_MASK {
        unsafe {
            core::arch::asm!("mov cr3, rax", in("rax") KERNEL_PAGE_DIRECTORY, options(nomem, nostack));
        }
    }
    super::anonymous::release(page_directory, slot);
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
            core::arch::asm!("mov cr3, rax", in("rax") 0x70000u64, options(nomem, nostack));
        }
    }
    let result = load();
    if user_active {
        unsafe {
            core::arch::asm!("mov cr3, rax", in("rax") previous, options(nomem, nostack));
        }
    }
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
    crate::arch::x86_64::user::is_active() && range::mapped_range(address, length, user_page_mapped)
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
    if !valid_user_range(address, input.len()) {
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

    fn elf_with_segments(segments: &[crate::program::elf::ProgramSegment]) -> crate::program::elf::ElfImage {
        let mut image = crate::program::elf::ElfImage {
            entry: USER_START,
            segments: [crate::program::elf::ProgramSegment::EMPTY; crate::program::elf::MAX_LOAD_SEGMENTS],
            segment_count: segments.len(),
        };
        image.segments[..segments.len()].copy_from_slice(segments);
        image
    }

    fn segment(vaddr: u64, file_size: u64, mem_size: u64) -> crate::program::elf::ProgramSegment {
        crate::program::elf::ProgramSegment {
            vaddr,
            mem_size,
            file_offset: 0,
            file_size,
            flags: 0,
        }
    }

    #[test]
    fn kernel_stacks_have_disjoint_layouts() {
        for slot in 0..crate::process::MAX_PROCESSES {
            let kernel_stack_limit = kernel_stack_top(slot);
            let kernel_stack_base = kernel_stack_limit - crate::sched::STACK_SIZE;
            assert_eq!(
                kernel_stack_base,
                crate::sched::KERNEL_STACK_BASE
                    + (crate::sched::USER_SLOT_BASE + slot) as u64 * crate::sched::STACK_SIZE
            );
            assert!(kernel_stack_limit
                <= crate::sched::KERNEL_STACK_BASE
                    + crate::sched::MAX_THREADS as u64 * crate::sched::STACK_SIZE);
            if slot + 1 < crate::process::MAX_PROCESSES {
                let next_kernel_stack_base = kernel_stack_top(slot + 1) - crate::sched::STACK_SIZE;
                assert!(kernel_stack_limit <= next_kernel_stack_base);
            }
        }
    }

    #[test]
    fn user_ranges_match_page_table_indices() {
        assert_eq!((USER_START >> 21) & 0x1ff, 2);
        assert_eq!(((USER_STACK_TOP - PAGE_SIZE) >> 21) & 0x1ff, 3);
        assert_eq!(((USER_STACK_TOP - PAGE_SIZE) >> 12) & 0x1ff, 511);
        assert_eq!((USER_END - USER_START) / PAGE_SIZE, IMAGE_PAGES as u64);
    }

    #[test]
    fn image_page_selection_handles_shared_pages_and_page_boundaries() {
        let image = elf_with_segments(&[
            segment(USER_START + 0x800, 0x800, 0x1000),
            segment(USER_START + 0x1800, 0x800, 0x800),
            segment(USER_START + 0x3000, 0x1000, 0x1000),
        ]);
        let needed = image_page_indices(&image);
        assert!(needed[0] && needed[1] && !needed[2] && needed[3]);
        assert!(!needed[4]);
    }

    #[test]
    fn image_page_selection_includes_bss_and_skips_empty_segments() {
        let image = elf_with_segments(&[
            segment(USER_START + 0x1800, 0, 0x1800),
            segment(USER_START + 0x8000, 0, 0),
        ]);
        let needed = image_page_indices(&image);
        assert!(!needed[0] && needed[1] && needed[2]);
        assert!((3..IMAGE_PAGES).all(|index| !needed[index]));
    }
}
