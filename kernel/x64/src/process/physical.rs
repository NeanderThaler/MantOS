use crate::arch::x86_64::page_tables::KERNEL_PML4;
use mantos_core::blocks::{BlockAccess, BlockAllocator};
use mantos_core::pages::{MemoryRegion, PAGE_SIZE};

pub const DIRECT_MAP: u64 = 0xffff_8000_0000_0000;
pub(crate) const DIRECT_MAP_LIMIT: u64 = 64 * 1024 * 1024 * 1024;
const DIRECT_MAP_BLOCK_SIZE: u64 = 2 * 1024 * 1024;
const DIRECT_MAP_GIB: u64 = 1024 * 1024 * 1024;
const DIRECT_MAP_PML4_INDEX: usize = 256;
const DIRECT_PDPT: u64 = 0x80_0000;
const DIRECT_PD_BASE: u64 = DIRECT_PDPT + PAGE_SIZE;
const DIRECT_TABLES_END: u64 = 0x84_1000;
const DIRECT_TABLE_PAGES: usize = 65;
const PAGE_TABLE_ENTRIES: usize = 512;
const PRESENT_WRITE: u64 = 0x03;
const DIRECT_PAGE_FLAGS: u64 = 0x83;
const RESERVED_RANGES: &[(u64, u64)] = &[
    // Boot data, the kernel with its page tables and stacks.
    (0, 0x60_0000),
    (0x64_0000, 0x80_0000),
    // The permanent direct-map page tables.
    (DIRECT_PDPT, DIRECT_TABLES_END),
    // The 64-bit kernel boot stack.
    (0x2E_0000, 0x30_0000),
    // The graphics back buffer.
    (0x100_0000, 0x200_0000),
    // Memory which has no direct-map entries.
    (DIRECT_MAP_LIMIT, u64::MAX),
];

pub(crate) fn range_overlaps_reserved(start: u64, end: u64) -> bool {
    RESERVED_RANGES
        .iter()
        .any(|(base, limit)| start < *limit && *base < end)
}

static mut ALLOCATOR: BlockAllocator = BlockAllocator::new();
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

fn direct_map_range_is_usable(entries: &[MemoryRegion]) -> bool {
    super::allocator::range_is_usable(entries, DIRECT_PDPT, DIRECT_TABLES_END)
}

fn build_direct_map(entries: &[MemoryRegion]) -> bool {
    if !direct_map_range_is_usable(entries) {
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

fn ram_reservation() -> Option<(u64, u64)> {
    #[cfg(not(test))]
    {
        let handoff = crate::handoff::read().ok().flatten()?;
        let start = handoff.address;
        let end = handoff
            .address
            .checked_add(handoff.bytes)?
            .checked_add(0xfff)?
            & !0xfff;
        (end > start).then_some((start, end))
    }
    #[cfg(test)]
    {
        None
    }
}

pub fn init() -> bool {
    let flags = crate::sched::interrupt_save();
    unsafe { INITIALIZED = false };
    let initialized = if let Some(entries) = super::allocator::memory_map() {
        let mut reserved = [(0u64, 0u64); 16];
        let count = RESERVED_RANGES.len();
        reserved[..count].copy_from_slice(RESERVED_RANGES);
        let count = if let Some(range) = ram_reservation() {
            reserved[count] = range;
            count + 1
        } else {
            count
        };
        let initialized = unsafe {
            build_direct_map(entries)
                && allocator().take_over(entries, &reserved[..count], &mut DirectMap, |place| {
                    (DIRECT_MAP + place) as *mut u64
                })
        };
        unsafe { INITIALIZED = initialized };
        initialized
    } else {
        false
    };
    crate::sched::interrupt_restore(flags);
    initialized
}

/// Maps the registers of a device, uncached, into the direct map, which all address
/// spaces share. The direct map otherwise holds memory only.
fn device_block_is_free(entries: &[MemoryRegion], block: u64) -> bool {
    let block_end = block + DIRECT_MAP_BLOCK_SIZE;
    !range_overlaps_reserved(block, block_end)
        && !block_is_mapped(entries, block, DIRECT_MAP_LIMIT)
}

pub fn map_device(address: u64, length: u64) -> Option<u64> {
    let end = address.checked_add(length)?;
    if address == 0 || end > DIRECT_MAP_LIMIT || !unsafe { INITIALIZED } {
        return None;
    }
    let Some(entries) = super::allocator::memory_map() else {
        return None;
    };
    let first = address & !(DIRECT_MAP_BLOCK_SIZE - 1);
    let mut block = first;
    while block < end {
        if !device_block_is_free(entries, block) {
            return None;
        }
        block += DIRECT_MAP_BLOCK_SIZE;
    }
    block = first;
    while block < end {
        let directory = DIRECT_PD_BASE + block / DIRECT_MAP_GIB * PAGE_SIZE;
        let index = (block % DIRECT_MAP_GIB / DIRECT_MAP_BLOCK_SIZE) as usize;
        // Write-through and cache-disable.
        unsafe { (directory as *mut u64).add(index).write(block | DIRECT_PAGE_FLAGS | 0x18) };
        block += DIRECT_MAP_BLOCK_SIZE;
    }
    #[cfg(all(not(test), target_os = "none"))]
    unsafe {
        core::arch::asm!("mov rax, cr3", "mov cr3, rax", out("rax") _, options(nostack));
    }
    Some(DIRECT_MAP + address)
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

struct DirectMap;

impl BlockAccess for DirectMap {
    fn read(&mut self, page: u64, word: usize) -> u64 {
        unsafe { ((DIRECT_MAP + page) as *const u64).add(word).read() }
    }

    fn write(&mut self, page: u64, word: usize, value: u64) {
        unsafe { ((DIRECT_MAP + page) as *mut u64).add(word).write(value) };
    }
}

/// Used with interrupts disabled.
fn allocator() -> &'static mut BlockAllocator {
    unsafe { &mut *core::ptr::addr_of_mut!(ALLOCATOR) }
}

pub fn allocate_page() -> Option<u64> {
    let flags = crate::sched::interrupt_save();
    let page = allocator().allocate(0, &mut DirectMap);
    crate::sched::interrupt_restore(flags);
    page
}

pub fn free_page(page: u64) {
    let flags = crate::sched::interrupt_save();
    let freed = allocator().free(page, 0, &mut DirectMap);
    crate::sched::interrupt_restore(flags);
    assert!(freed, "page {page:#x} was not in use");
}

/// Memory for the kernel itself, which can access it in every address space.
pub fn allocate_block(order: usize) -> Option<*mut u8> {
    let flags = crate::sched::interrupt_save();
    let block = allocator().allocate(order, &mut DirectMap);
    crate::sched::interrupt_restore(flags);
    block.map(|block| (DIRECT_MAP + block) as *mut u8)
}

pub fn free_block(block: *mut u8, order: usize) {
    let flags = crate::sched::interrupt_save();
    let freed = allocator().free(block as u64 - DIRECT_MAP, order, &mut DirectMap);
    crate::sched::interrupt_restore(flags);
    assert!(freed, "block {block:p} was not in use");
}

/// Bytes that programs can share.
pub fn usable_memory_bytes() -> u64 {
    allocator().total_pages() * PAGE_SIZE
}

pub fn used_memory_bytes() -> u64 {
    (allocator().total_pages() - allocator().free_pages()) * PAGE_SIZE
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
    }

    #[test]
    fn ram_snapshot_cannot_overlap_boot_ranges() {
        assert!(range_overlaps_reserved(0x2e0000, 0x300000));
        assert!(!range_overlaps_reserved(0x600000, 0x601000));
    }

    #[test]
    fn direct_map_page_tables_must_be_usable() {
        let entries = [
            region(0, DIRECT_TABLES_END, 1),
            region(DIRECT_PDPT, PAGE_SIZE, 2),
        ];
        assert!(!direct_map_range_is_usable(&entries));
        assert!(!direct_map_range_is_usable(&[region(0, DIRECT_PDPT, 1)]));
    }

    #[test]
    fn device_mapping_rejects_a_block_containing_ram() {
        let block = 4 * DIRECT_MAP_BLOCK_SIZE;
        let entries = [region(block + 0x1000, 0x1000, 1)];
        assert!(!device_block_is_free(&entries, block));
        assert!(device_block_is_free(&entries, block + DIRECT_MAP_BLOCK_SIZE));
        assert!(!device_block_is_free(&[], DIRECT_PDPT));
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
