use super::allocator::{MemoryRegion, PAGE_SIZE};

pub const LOW_IDENTITY_END: u64 = 0x400_0000;
pub const TEMP_PAGE_TABLE: u64 = 0x348000;
pub const TEMP_VIRTUAL: u64 = 0x3800_0000;
pub const TEMP_ALIAS: u64 = 0x3fe0_1000;
pub const TEMP_PD_INDEX: usize = 448;
pub const ALIAS_PD_INDEX: usize = 511;
const TEMP_PT_INDEX: usize = 0;
const ALIAS_PT_INDEX: usize = 1;
const PAGE_TABLE_ENTRIES: usize = 512;
const PRESENT_WRITE: u64 = 0x03;
// The legacy eight-process slot pool still uses the low identity-mapped range.
const RESERVED_RANGES: &[(u64, u64)] = &[(0, LOW_IDENTITY_END)];

static mut FREE_LIST: u64 = 0;
static mut NEXT_PAGES: [u64; super::allocator::MAX_MEMORY_MAP_ENTRIES] =
    [0; super::allocator::MAX_MEMORY_MAP_ENTRIES];
static mut NEXT_REGION: usize = 0;
static mut INITIALIZED: bool = false;

fn align_up(address: u64) -> Option<u64> {
    address
        .checked_add(PAGE_SIZE - 1)
        .map(|value| value & !(PAGE_SIZE - 1))
}

fn ranges_overlap(left_start: u64, left_end: u64, right_start: u64, right_end: u64) -> bool {
    left_start < right_end && right_start < left_end
}

fn find_free_page_impl(
    entries: &[MemoryRegion],
    cursor: u64,
    region_index: Option<usize>,
) -> Option<u64> {
    for (index, entry) in entries.iter().enumerate() {
        if entry.kind != 1 || region_index.is_some_and(|wanted| wanted != index) {
            continue;
        }
        let entry_end = entry.base.checked_add(entry.length)?;
        let start = entry.base.max(cursor);
        let mut candidate = align_up(start)?;
        while candidate < entry_end {
            let page_end = candidate.checked_add(PAGE_SIZE)?;
            if page_end > entry_end {
                break;
            }
            let mut skip_to = None;
            for (reserved_start, reserved_end_address) in RESERVED_RANGES {
                if ranges_overlap(candidate, page_end, *reserved_start, *reserved_end_address) {
                    skip_to = Some(align_up(*reserved_end_address)?);
                    break;
                }
            }
            for other in entries {
                if other.kind == 1 {
                    continue;
                }
                let other_end = other.base.checked_add(other.length)?;
                if ranges_overlap(candidate, page_end, other.base, other_end) {
                    skip_to = Some(align_up(other_end)?);
                    break;
                }
            }
            if let Some(skip_to) = skip_to {
                if skip_to <= candidate {
                    return None;
                }
                candidate = skip_to;
            } else {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn find_free_page(entries: &[MemoryRegion], cursor: u64) -> Option<u64> {
    find_free_page_impl(entries, cursor, None)
}

fn find_free_page_in_region(
    entries: &[MemoryRegion],
    region_index: usize,
    cursor: u64,
) -> Option<u64> {
    find_free_page_impl(entries, cursor, Some(region_index))
}

pub fn total_usable_bytes(entries: &[MemoryRegion]) -> u64 {
    entries.iter().fold(0u64, |total, entry| {
        if entry.kind == 1 && entry.base.checked_add(entry.length).is_some() {
            total.saturating_add(entry.length)
        } else {
            total
        }
    })
}

pub fn init() {
    let flags = crate::sched::interrupt_save();
    unsafe {
        FREE_LIST = 0;
        NEXT_PAGES = [0; super::allocator::MAX_MEMORY_MAP_ENTRIES];
        NEXT_REGION = 0;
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

fn allocate_page_inner() -> Option<u64> {
    if !unsafe { INITIALIZED } {
        return None;
    }
    let free = unsafe { FREE_LIST };
    if free != 0 {
        let next = read_entry_checked(free, 0)?;
        unsafe { FREE_LIST = next };
        return Some(free);
    }
    let entries = super::allocator::memory_map()?;
    let count = entries.len();
    if count == 0 {
        return None;
    }
    for offset in 0..count {
        let index = (unsafe { NEXT_REGION } + offset) % count;
        let entry = &entries[index];
        if entry.kind != 1 {
            continue;
        }
        let cursor = unsafe { NEXT_PAGES[index] };
        if let Some(page) = find_free_page_in_region(entries, index, cursor) {
            unsafe {
                NEXT_PAGES[index] = page.checked_add(PAGE_SIZE).unwrap_or(u64::MAX);
                NEXT_REGION = (index + 1) % count;
            }
            return Some(page);
        }
    }
    None
}

pub fn free_page(page: u64) {
    if page == 0 || page & (PAGE_SIZE - 1) != 0 {
        return;
    }
    let flags = crate::sched::interrupt_save();
    let mapped = map_page(page);
    if mapped != 0 {
        unsafe {
            (mapped as *mut u64).write(FREE_LIST);
            FREE_LIST = page;
        }
    }
    crate::sched::interrupt_restore(flags);
}

pub fn usable_memory_bytes() -> u64 {
    super::allocator::memory_map()
        .map(total_usable_bytes)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usable(base: u64, length: u64) -> MemoryRegion {
        MemoryRegion::new(base, length, 1)
    }

    #[test]
    fn finds_pages_above_existing_low_memory_reservations() {
        let entries = [usable(0, 0x1000_0000)];
        assert_eq!(find_free_page(&entries, 0), Some(LOW_IDENTITY_END));
        assert_eq!(
            find_free_page(&entries, LOW_IDENTITY_END + PAGE_SIZE),
            Some(LOW_IDENTITY_END + PAGE_SIZE)
        );
    }

    #[test]
    fn skips_unusable_and_partial_pages() {
        let base = LOW_IDENTITY_END + 0x2000;
        let entries = [
            usable(base, 0x1800),
            MemoryRegion::new(base + 0x8000, 0x2000, 2),
        ];
        assert_eq!(find_free_page(&entries, 0), Some(base));
        assert_eq!(find_free_page(&entries, base + 0x1000), None);

        let reserved = [
            usable(base, 0x3000),
            MemoryRegion::new(base + 0x1000, 0x1000, 2),
        ];
        assert_eq!(find_free_page(&reserved, 0), Some(base));
        assert_eq!(
            find_free_page(&reserved, base + PAGE_SIZE),
            Some(base + 0x2000)
        );
    }

    #[test]
    fn region_allocation_checks_reservations_in_other_regions() {
        let base = LOW_IDENTITY_END + 0x2000;
        let entries = [
            usable(base, 0x3000),
            MemoryRegion::new(base + 0x1000, 0x1000, 2),
            usable(base + 0x10000, 0x3000),
        ];
        assert_eq!(find_free_page_in_region(&entries, 0, 0), Some(base));
        assert_eq!(
            find_free_page_in_region(&entries, 0, base + PAGE_SIZE),
            Some(base + 0x2000)
        );
        assert_eq!(find_free_page_in_region(&entries, 2, 0), Some(base + 0x10000));
    }

    #[test]
    fn handles_overflow_and_totals_usable_memory() {
        let entries = [
            usable(0, 100),
            MemoryRegion::new(200, 50, 2),
            usable(u64::MAX - 10, 20),
        ];
        assert_eq!(total_usable_bytes(&entries), 100);
        assert_eq!(find_free_page(&entries, u64::MAX), None);
    }
}
