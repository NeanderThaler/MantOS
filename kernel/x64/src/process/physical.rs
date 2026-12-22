use mantos_core::pages::{total_usable_bytes, PageAccess, PageAllocator, PAGE_SIZE};

pub const TEMP_PAGE_TABLE: u64 = 0x348000;
pub const TEMP_VIRTUAL: u64 = 0x3800_0000;
pub const TEMP_ALIAS: u64 = 0x3fe0_1000;
pub const TEMP_PD_INDEX: usize = 448;
pub const ALIAS_PD_INDEX: usize = 511;
const TEMP_PT_INDEX: usize = 0;
const ALIAS_PT_INDEX: usize = 1;
const PAGE_TABLE_ENTRIES: usize = 512;
const PRESENT_WRITE: u64 = 0x03;
const RESERVED_RANGES: &[(u64, u64)] = &[
    // Boot data, the kernel with its page tables and stacks, and module slots.
    (0, 0x80_0000),
    // The graphics back buffer.
    (0x100_0000, 0x200_0000),
];

static mut PAGE_ALLOCATOR: PageAllocator<{ super::allocator::MAX_MEMORY_MAP_ENTRIES }> =
    PageAllocator::new();
static mut INITIALIZED: bool = false;

pub fn init() {
    let flags = crate::sched::interrupt_save();
    unsafe {
        PAGE_ALLOCATOR.reset();
        INITIALIZED = false;
    }
    if super::allocator::memory_map().is_some() {
        let pd = 0x72000 as *mut u64;
        unsafe {
            if pd.add(TEMP_PD_INDEX).read() == 0 && pd.add(ALIAS_PD_INDEX).read() == 0 {
                core::ptr::write_bytes(TEMP_PAGE_TABLE as *mut u8, 0, PAGE_SIZE as usize);
                pd.add(TEMP_PD_INDEX)
                    .write(TEMP_PAGE_TABLE | PRESENT_WRITE);
                pd.add(ALIAS_PD_INDEX)
                    .write(TEMP_PAGE_TABLE | PRESENT_WRITE);
                INITIALIZED = true;
            }
        }
    }
    crate::sched::interrupt_restore(flags);
}

pub fn map_page(page: u64) -> u64 {
    if !unsafe { INITIALIZED } || page & (PAGE_SIZE - 1) != 0 {
        return 0;
    }
    let table = TEMP_PAGE_TABLE as *mut u64;
    unsafe {
        table.add(TEMP_PT_INDEX).write(page | PRESENT_WRITE);
        table.add(ALIAS_PT_INDEX).write(page | PRESENT_WRITE);
        core::arch::asm!(
            "invlpg [{}]",
            in(reg) TEMP_VIRTUAL,
            options(nostack, preserves_flags)
        );
        core::arch::asm!(
            "invlpg [{}]",
            in(reg) TEMP_ALIAS,
            options(nostack, preserves_flags)
        );
    }
    TEMP_ALIAS
}

pub fn read_entry_checked(table: u64, index: usize) -> Option<u64> {
    if table == 0 || index >= PAGE_TABLE_ENTRIES {
        return None;
    }
    let flags = crate::sched::interrupt_save();
    let mapped = map_page(table);
    let result = if mapped == 0 {
        None
    } else {
        Some(unsafe { core::ptr::read_volatile((mapped as *const u64).add(index)) })
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn write_entry_checked(table: u64, index: usize, value: u64) -> bool {
    if table == 0 || index >= PAGE_TABLE_ENTRIES {
        return false;
    }
    let flags = crate::sched::interrupt_save();
    let mapped = map_page(table);
    let result = if mapped == 0 {
        false
    } else {
        unsafe { core::ptr::write_volatile((mapped as *mut u64).add(index), value) };
        true
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn zero_page(page: u64) -> bool {
    let flags = crate::sched::interrupt_save();
    let mapped = map_page(page);
    let result = if mapped == 0 {
        false
    } else {
        unsafe { core::ptr::write_bytes(mapped as *mut u8, 0, PAGE_SIZE as usize) };
        true
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn allocate_page() -> Option<u64> {
    let flags = crate::sched::interrupt_save();
    let result = allocate_page_inner();
    crate::sched::interrupt_restore(flags);
    result
}

struct PhysicalPageAccess;

impl PageAccess for PhysicalPageAccess {
    fn read_link(&mut self, page: u64) -> Option<u64> {
        read_entry_checked(page, 0)
    }

    fn write_link(&mut self, page: u64, next: u64) -> bool {
        write_entry_checked(page, 0, next)
    }
}

fn allocate_page_inner() -> Option<u64> {
    if !unsafe { INITIALIZED } {
        return None;
    }
    let entries = super::allocator::memory_map().unwrap_or(&[]);
    let mut access = PhysicalPageAccess;
    let allocator = unsafe { &mut *core::ptr::addr_of_mut!(PAGE_ALLOCATOR) };
    allocator.allocate(entries, RESERVED_RANGES, &mut access)
}

pub fn free_page(page: u64) {
    if page == 0 || page & (PAGE_SIZE - 1) != 0 {
        return;
    }
    let flags = crate::sched::interrupt_save();
    let mut access = PhysicalPageAccess;
    let allocator = unsafe { &mut *core::ptr::addr_of_mut!(PAGE_ALLOCATOR) };
    let _ = allocator.free(page, &mut access);
    crate::sched::interrupt_restore(flags);
}

pub fn usable_memory_bytes() -> u64 {
    super::allocator::memory_map()
        .map(total_usable_bytes)
        .unwrap_or(0)
}
