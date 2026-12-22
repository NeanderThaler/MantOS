use mantos_core::pages::{MemoryRegion, PageAccess, PageAllocator, PAGE_SIZE};

pub const DIRECT_MAP: u64 = 0xffff_8000_0000_0000;
const DIRECT_MAP_LIMIT: u64 = 64 * 1024 * 1024 * 1024;
const DIRECT_MAP_BLOCK_SIZE: u64 = 2 * 1024 * 1024;
const DIRECT_MAP_GIB: u64 = 1024 * 1024 * 1024;
const DIRECT_MAP_PML4_INDEX: usize = 256;
const KERNEL_PML4: u64 = 0x70000;
const DIRECT_PDPT: u64 = 0x80_0000;
const DIRECT_PD_BASE: u64 = DIRECT_PDPT + PAGE_SIZE;
const DIRECT_TABLES_END: u64 = 0x84_1000;
const DIRECT_TABLE_PAGES: usize = 65;
const PAGE_TABLE_ENTRIES: usize = 512;
const PRESENT_WRITE: u64 = 0x03;
const DIRECT_PAGE_FLAGS: u64 = 0x83;
const RESERVED_RANGES: &[(u64, u64)] = &[
    // Boot data, the kernel with its page tables and stacks, and module slots.
    (0, 0x80_0000),
    // The permanent direct-map page tables.
    (DIRECT_PDPT, DIRECT_TABLES_END),
    // The graphics back buffer.
    (0x100_0000, 0x200_0000),
    // Memory which has no direct-map entries.
    (DIRECT_MAP_LIMIT, u64::MAX),
];

static mut PAGE_ALLOCATOR: PageAllocator<{ super::allocator::MAX_MEMORY_MAP_ENTRIES }> =
    PageAllocator::new();
static mut INITIALIZED: bool = false;

fn block_is_mapped(entries: &[MemoryRegion], block: u64, limit: u64) -> bool {
    if block & (DIRECT_MAP_BLOCK_SIZE - 1) != 0 || block >= limit {
        return false;
    }
    let block_end = block
        .checked_add(DIRECT_MAP_BLOCK_SIZE)
        .unwrap_or(u64::MAX)
        .min(limit);
    entries.iter().any(|entry| {
        if entry.kind != 1 {
            return false;
        }
        let Some(end) = entry.end() else {
            return false;
        };
        entry.base < block_end && block < end
    })
}

fn usable_bytes_below_limit(entries: &[MemoryRegion], limit: u64) -> u64 {
    entries.iter().fold(0u64, |total, entry| {
        if entry.kind != 1 || entry.base >= limit {
            return total;
        }
        let Some(end) = entry.end() else {
            return total;
        };
        let end = end.min(limit);
        if end > entry.base {
            total.saturating_add(end - entry.base)
        } else {
            total
        }
    })
}

fn build_direct_map(entries: &[MemoryRegion]) -> bool {
    if !super::allocator::range_is_usable(entries, DIRECT_PDPT, DIRECT_TABLES_END) {
        return false;
    }
    unsafe {
        core::ptr::write_bytes(
            DIRECT_PDPT as *mut u8,
            0,
            DIRECT_TABLE_PAGES * PAGE_SIZE as usize,
        );
        (KERNEL_PML4 as *mut u64)
            .add(DIRECT_MAP_PML4_INDEX)
            .write(DIRECT_PDPT | PRESENT_WRITE);
        let pdpt = DIRECT_PDPT as *mut u64;
        for gib in 0..(DIRECT_MAP_LIMIT / DIRECT_MAP_GIB) as usize {
            let pd = DIRECT_PD_BASE + gib as u64 * PAGE_SIZE;
            pdpt.add(gib).write(pd | PRESENT_WRITE);
            let pd_entries = pd as *mut u64;
            for index in 0..PAGE_TABLE_ENTRIES {
                let block = gib as u64 * DIRECT_MAP_GIB
                    + index as u64 * DIRECT_MAP_BLOCK_SIZE;
                if block_is_mapped(entries, block, DIRECT_MAP_LIMIT) {
                    pd_entries.add(index).write(block | DIRECT_PAGE_FLAGS);
                }
            }
        }
    }
    true
}

pub fn init() {
    let flags = crate::sched::interrupt_save();
    unsafe {
        PAGE_ALLOCATOR.reset();
        INITIALIZED = false;
    }
    if let Some(entries) = super::allocator::memory_map() {
        if build_direct_map(entries) {
            unsafe { INITIALIZED = true };
        }
    }
    crate::sched::interrupt_restore(flags);
}

pub fn map_page(page: u64) -> u64 {
    if !unsafe { INITIALIZED } || page & (PAGE_SIZE - 1) != 0 || page >= DIRECT_MAP_LIMIT {
        return 0;
    }
    DIRECT_MAP + page
}

/// Returns a permanent kernel pointer to an allocated, directly mapped page.
pub fn kernel_pointer(page: u64) -> Option<*mut u8> {
    let mapped = map_page(page);
    (mapped != 0).then_some(mapped as *mut u8)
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
        .map(|entries| usable_bytes_below_limit(entries, DIRECT_MAP_LIMIT))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(base: u64, length: u64, kind: u32) -> MemoryRegion {
        MemoryRegion::new(base, length, kind)
    }

    #[test]
    fn maps_only_blocks_overlapping_usable_regions() {
        let entries = [region(0x1000, 0x1000, 1), region(0x400000, 0x1000, 2)];
        assert!(block_is_mapped(&entries, 0, DIRECT_MAP_LIMIT));
        assert!(!block_is_mapped(&entries, DIRECT_MAP_BLOCK_SIZE, DIRECT_MAP_LIMIT));
        assert!(!block_is_mapped(&entries, 0x400000, DIRECT_MAP_LIMIT));
    }

    #[test]
    fn block_overlap_includes_partial_regions() {
        let entries = [region(DIRECT_MAP_BLOCK_SIZE - 0x1000, 0x2000, 1)];
        assert!(block_is_mapped(&entries, 0, DIRECT_MAP_LIMIT));
        assert!(block_is_mapped(&entries, DIRECT_MAP_BLOCK_SIZE, DIRECT_MAP_LIMIT));
        assert!(!block_is_mapped(&entries, 2 * DIRECT_MAP_BLOCK_SIZE, DIRECT_MAP_LIMIT));
    }

    #[test]
    fn limit_excludes_blocks_and_memory_at_or_above_it() {
        let entries = [region(DIRECT_MAP_LIMIT - 0x1000, 0x3000, 1)];
        assert!(block_is_mapped(&entries, DIRECT_MAP_LIMIT - DIRECT_MAP_BLOCK_SIZE, DIRECT_MAP_LIMIT));
        assert!(!block_is_mapped(&entries, DIRECT_MAP_LIMIT, DIRECT_MAP_LIMIT));
        assert_eq!(usable_bytes_below_limit(&entries, DIRECT_MAP_LIMIT), 0x1000);
    }

    #[test]
    fn direct_map_uses_supervisor_large_pages() {
        assert_eq!((DIRECT_MAP >> 39) & 0x1ff, DIRECT_MAP_PML4_INDEX as u64);
        assert_eq!(DIRECT_PAGE_FLAGS, 0x83);
        assert_eq!(DIRECT_PAGE_FLAGS & 0x04, 0);
        assert_eq!(DIRECT_TABLE_PAGES, 65);
        assert_eq!(DIRECT_TABLES_END - DIRECT_PDPT, 65 * PAGE_SIZE);
    }
}
