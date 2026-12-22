use super::allocator;
use super::page_table::PRESENT_USER;
use super::{page_table, range};

pub use allocator::{MAX_SLOTS, PAGE_SIZE, SLOT_STRIDE};
use crate::drivers::block::BlockDevice;
use crate::fs::Fat32;

pub use range::{IMAGE_END as USER_END, IMAGE_START as USER_START, STACK_END as USER_STACK_TOP};

pub const PROCESS_POOL_SIZE: u64 = MAX_SLOTS as u64 * SLOT_STRIDE;
const IMAGE_SIZE: u64 = 0x100000;
const STACK_SIZE: u64 = 0x100000;
const PAGE_TABLE_PAGES: usize = 37;
const KERNEL_PD: *const u64 = 0x72000 as *const u64;
const KERNEL_PAGE_TABLES: *const u64 = 0x73000 as *const u64;
const KERNEL_PAGE_TABLE_COUNT: usize = 32;
const PROGRAM_BUFFER_SIZE: usize = 262144;

static mut PROGRAM_BUFFER: [u8; PROGRAM_BUFFER_SIZE] = [0; PROGRAM_BUFFER_SIZE];
static mut SLOT_BASES: [u64; MAX_SLOTS] = [0; MAX_SLOTS];
static mut SLOT_USED: [bool; MAX_SLOTS] = [false; MAX_SLOTS];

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

fn image_physical(slot: usize) -> u64 {
    unsafe { SLOT_BASES[slot] }
}

fn stack_physical(slot: usize) -> u64 {
    image_physical(slot) + IMAGE_SIZE
}

fn page_tables_physical(slot: usize) -> u64 {
    image_physical(slot) + IMAGE_SIZE + STACK_SIZE
}

pub fn kernel_stack_top(slot: usize) -> u64 {
    crate::sched::kernel_stack_top(crate::sched::USER_SLOT_BASE + slot)
}

unsafe fn zero_page(address: u64) {
    core::ptr::write_bytes(address as *mut u8, 0, PAGE_SIZE as usize);
}

unsafe fn copy_page(source: *const u64, destination: *mut u64) {
    core::ptr::copy_nonoverlapping(source, destination, 512);
}

unsafe fn build_page_tables(slot: usize) -> u64 {
    let tables = page_tables_physical(slot) as *mut u64;
    let pml4 = tables;
    let pdpt = tables.add(512);
    let pd = pdpt.add(512);
    let image_pt = tables.add((3 + KERNEL_PAGE_TABLE_COUNT) * 512);
    let stack_pt = image_pt.add(512);

    for page in 0..PAGE_TABLE_PAGES {
        zero_page((tables as u64) + page as u64 * PAGE_SIZE);
    }

    pml4.write((pdpt as u64) | PRESENT_USER);
    pdpt.write((pd as u64) | PRESENT_USER);
    for index in 0..512 {
        pd.add(index).write(core::ptr::read(KERNEL_PD.add(index)));
    }
    for table in 0..KERNEL_PAGE_TABLE_COUNT {
        copy_page(
            KERNEL_PAGE_TABLES.add(table * 512),
            tables.add((table + 3) * 512),
        );
    }

    pd.add(2).write((image_pt as u64) | PRESENT_USER);
    pd.add(3).write((stack_pt as u64) | PRESENT_USER);

    // Keep supervisor mappings outside the image/stack ranges, including module slots.
    copy_page(KERNEL_PAGE_TABLES.add(2 * 512), image_pt);
    copy_page(KERNEL_PAGE_TABLES.add(3 * 512), stack_pt);
    for index in 256..512 {
        image_pt.add(index).write(core::ptr::read(image_pt.add(index)) & !0x04);
    }
    for index in 0..256 {
        stack_pt.add(index).write(core::ptr::read(stack_pt.add(index)) & !0x04);
    }

    let image = image_physical(slot);
    let stack = stack_physical(slot);
    for index in 0..256 {
        image_pt
            .add(index)
            .write((image + index as u64 * PAGE_SIZE) | PRESENT_USER);
        stack_pt
            .add(256 + index)
            .write((stack + index as u64 * PAGE_SIZE) | PRESENT_USER);
    }

    pml4 as u64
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

    let image_physical = image_physical(slot);
    let stack_physical = stack_physical(slot);
    let kernel_stack_base = kernel_stack_top(slot) - crate::sched::STACK_SIZE;
    unsafe {
        core::ptr::write_bytes(image_physical as *mut u8, 0, IMAGE_SIZE as usize);
        core::ptr::write_bytes(stack_physical as *mut u8, 0, STACK_SIZE as usize);
        core::ptr::write_bytes(kernel_stack_base as *mut u8, 0, crate::sched::STACK_SIZE as usize);
    }

    let page_directory = unsafe { build_page_tables(slot) };
    for index in 0..image.segment_count {
        let segment = image.segments[index];
        if segment.mem_size == 0 {
            continue;
        }
        let destination = image_physical + (segment.vaddr - USER_START);
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(segment.file_offset as usize),
                destination as *mut u8,
                segment.file_size as usize,
            );
        }
    }

    Ok(LoadedImage {
        slot,
        entry: image.entry,
        page_directory,
        image_pages: (IMAGE_SIZE / PAGE_SIZE) as u32,
        stack_pages: (STACK_SIZE / PAGE_SIZE) as u32,
        page_table_pages: PAGE_TABLE_PAGES as u32,
    })
}

pub fn load_process_image<B: BlockDevice>(
    fs: &mut Fat32<B>,
    path: &str,
    slot: usize,
) -> Result<LoadedImage, LoadError> {
    if slot >= MAX_SLOTS {
        return Err(LoadError::Invalid);
    }

    let flags = crate::sched::interrupt_save();
    let bases = unsafe { &*core::ptr::addr_of!(SLOT_BASES) };
    let used = unsafe { &*core::ptr::addr_of!(SLOT_USED) };
    if used[slot] {
        crate::sched::interrupt_restore(flags);
        return Err(LoadError::Invalid);
    }
    let Some(base) = allocator::allocate_slot(slot, bases, used) else {
        let was_used = used[slot];
        crate::sched::interrupt_restore(flags);
        return if was_used {
            Err(LoadError::Invalid)
        } else {
            Err(LoadError::NoMemory)
        };
    };
    unsafe {
        SLOT_BASES[slot] = base;
        SLOT_USED[slot] = true;
    }
    crate::sched::interrupt_restore(flags);

    let loaded = load_with_kernel_address_space(|| load_into_slot(fs, path, slot));
    if loaded.is_err() {
        let flags = crate::sched::interrupt_save();
        unsafe {
            SLOT_USED[slot] = false;
            SLOT_BASES[slot] = 0;
        }
        crate::sched::interrupt_restore(flags);
    }
    loaded
}

pub fn release_process(slot: usize, page_directory: u64) {
    if slot >= MAX_SLOTS {
        return;
    }
    super::anonymous::release(page_directory, slot);
    let flags = crate::sched::interrupt_save();
    unsafe {
        SLOT_USED[slot] = false;
        SLOT_BASES[slot] = 0;
    }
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

    #[test]
    fn slots_have_disjoint_layouts() {
        for slot in 0..MAX_SLOTS {
            let image = 0x800000 + slot as u64 * SLOT_STRIDE;
            let stack = image + IMAGE_SIZE;
            let tables = stack + STACK_SIZE;
            let kernel_stack_limit = kernel_stack_top(slot);
            let kernel_stack_base = kernel_stack_limit - crate::sched::STACK_SIZE;
            assert_eq!(stack - image, IMAGE_SIZE);
            assert_eq!(tables - stack, STACK_SIZE);
            assert_eq!(
                kernel_stack_base,
                crate::sched::KERNEL_STACK_BASE
                    + (crate::sched::USER_SLOT_BASE + slot) as u64 * crate::sched::STACK_SIZE
            );
            assert!(kernel_stack_limit
                <= crate::sched::KERNEL_STACK_BASE
                    + crate::sched::MAX_THREADS as u64 * crate::sched::STACK_SIZE);
            if slot + 1 < MAX_SLOTS {
                let next_kernel_stack_base = kernel_stack_top(slot + 1) - crate::sched::STACK_SIZE;
                assert!(kernel_stack_limit <= next_kernel_stack_base);
                assert!(tables + PAGE_TABLE_PAGES as u64 * PAGE_SIZE <= image + SLOT_STRIDE);
            }
        }
    }

    #[test]
    fn user_ranges_match_page_table_indices() {
        assert_eq!((USER_START >> 21) & 0x1ff, 2);
        assert_eq!(((USER_STACK_TOP - PAGE_SIZE) >> 21) & 0x1ff, 3);
        assert_eq!(((USER_STACK_TOP - PAGE_SIZE) >> 12) & 0x1ff, 511);
    }
}
