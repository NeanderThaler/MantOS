//! Hands out pages of physical memory. Free pages hold the list of free pages.

pub const PAGE_SIZE: u64 = 4096;

#[derive(Clone, Copy)]
pub struct MemoryRegion {
    pub base: u64,
    pub length: u64,
    pub kind: u32,
}

impl MemoryRegion {
    pub const EMPTY: Self = Self {
        base: 0,
        length: 0,
        kind: 0,
    };

    pub const fn new(base: u64, length: u64, kind: u32) -> Self {
        Self { base, length, kind }
    }

    pub fn end(&self) -> Option<u64> {
        self.base.checked_add(self.length)
    }
}

/// Access to the first word of a free page.
pub trait PageAccess {
    fn read_link(&mut self, page: u64) -> Option<u64>;
    fn write_link(&mut self, page: u64, next: u64) -> bool;
}

pub struct PageAllocator<const REGIONS: usize> {
    free_list: u64,
    next_pages: [u64; REGIONS],
    next_region: usize,
    free_count: u64,
}

impl<const REGIONS: usize> PageAllocator<REGIONS> {
    pub const fn new() -> Self {
        Self {
            free_list: 0,
            next_pages: [0; REGIONS],
            next_region: 0,
            free_count: 0,
        }
    }

    pub fn reset(&mut self) {
        self.free_list = 0;
        for page in &mut self.next_pages {
            *page = 0;
        }
        self.next_region = 0;
        self.free_count = 0;
    }

    pub fn allocate(
        &mut self,
        regions: &[MemoryRegion],
        reserved: &[(u64, u64)],
        access: &mut impl PageAccess,
    ) -> Option<u64> {
        if self.free_list != 0 {
            let page = self.free_list;
            let next = access.read_link(page)?;
            self.free_list = next;
            self.free_count -= 1;
            return Some(page);
        }

        let count = regions.len();
        if count == 0 || count > REGIONS {
            return None;
        }
        let start = self.next_region % count;
        for offset in 0..count {
            let index = (start + offset) % count;
            if regions[index].kind != 1 {
                continue;
            }
            let cursor = self.next_pages[index];
            if let Some(page) = find_free_page_in_region(regions, index, cursor, reserved) {
                self.next_pages[index] = page.checked_add(PAGE_SIZE).unwrap_or(u64::MAX);
                self.next_region = (index + 1) % count;
                return Some(page);
            }
        }
        None
    }

    pub fn free(&mut self, page: u64, access: &mut impl PageAccess) -> bool {
        if page == 0 || page & (PAGE_SIZE - 1) != 0 {
            return false;
        }
        if !access.write_link(page, self.free_list) {
            return false;
        }
        self.free_list = page;
        self.free_count += 1;
        true
    }

    pub fn free_list_length(&self) -> u64 {
        self.free_count
    }
}

pub fn align_up(address: u64) -> Option<u64> {
    address
        .checked_add(PAGE_SIZE - 1)
        .map(|value| value & !(PAGE_SIZE - 1))
}

pub fn ranges_overlap(left_start: u64, left_end: u64, right_start: u64, right_end: u64) -> bool {
    left_start < right_end && right_start < left_end
}

fn find_free_page_impl(
    entries: &[MemoryRegion],
    cursor: u64,
    region_index: Option<usize>,
    reserved: &[(u64, u64)],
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
            for (reserved_start, reserved_end_address) in reserved {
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

pub fn find_free_page(
    entries: &[MemoryRegion],
    cursor: u64,
    reserved: &[(u64, u64)],
) -> Option<u64> {
    find_free_page_impl(entries, cursor, None, reserved)
}

pub fn find_free_page_in_region(
    entries: &[MemoryRegion],
    region_index: usize,
    cursor: u64,
    reserved: &[(u64, u64)],
) -> Option<u64> {
    find_free_page_impl(entries, cursor, Some(region_index), reserved)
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

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::collections::HashMap;
    use std::vec::Vec;

    const LOW_IDENTITY_END: u64 = 0x400_0000;
    const RESERVED: &[(u64, u64)] = &[(0, LOW_IDENTITY_END)];

    fn usable(base: u64, length: u64) -> MemoryRegion {
        MemoryRegion::new(base, length, 1)
    }

    #[test]
    fn finds_pages_above_existing_low_memory_reservations() {
        let entries = [usable(0, 0x1000_0000)];
        assert_eq!(find_free_page(&entries, 0, RESERVED), Some(LOW_IDENTITY_END));
        assert_eq!(
            find_free_page(&entries, LOW_IDENTITY_END + PAGE_SIZE, RESERVED),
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
        assert_eq!(find_free_page(&entries, 0, RESERVED), Some(base));
        assert_eq!(find_free_page(&entries, base + 0x1000, RESERVED), None);

        let reserved = [
            usable(base, 0x3000),
            MemoryRegion::new(base + 0x1000, 0x1000, 2),
        ];
        assert_eq!(find_free_page(&reserved, 0, RESERVED), Some(base));
        assert_eq!(
            find_free_page(&reserved, base + PAGE_SIZE, RESERVED),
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
        assert_eq!(find_free_page_in_region(&entries, 0, 0, RESERVED), Some(base));
        assert_eq!(
            find_free_page_in_region(&entries, 0, base + PAGE_SIZE, RESERVED),
            Some(base + 0x2000)
        );
        assert_eq!(
            find_free_page_in_region(&entries, 2, 0, RESERVED),
            Some(base + 0x10000)
        );
    }

    #[test]
    fn handles_overflow_and_totals_usable_memory() {
        let entries = [
            usable(0, 100),
            MemoryRegion::new(200, 50, 2),
            usable(u64::MAX - 10, 20),
        ];
        assert_eq!(total_usable_bytes(&entries), 100);
        assert_eq!(find_free_page(&entries, u64::MAX, RESERVED), None);
    }

    struct FakeAccess {
        links: HashMap<u64, u64>,
        fail_reads: bool,
        fail_writes: bool,
    }

    impl FakeAccess {
        fn new() -> Self {
            Self {
                links: HashMap::new(),
                fail_reads: false,
                fail_writes: false,
            }
        }
    }

    impl PageAccess for FakeAccess {
        fn read_link(&mut self, page: u64) -> Option<u64> {
            if self.fail_reads {
                None
            } else {
                Some(self.links.get(&page).copied().unwrap_or(0))
            }
        }

        fn write_link(&mut self, page: u64, next: u64) -> bool {
            if self.fail_writes {
                return false;
            }
            self.links.insert(page, next);
            true
        }
    }

    #[test]
    fn freed_pages_are_reused_in_last_in_first_out_order() {
        let mut allocator = PageAllocator::<4>::new();
        let mut access = FakeAccess::new();
        assert!(allocator.free(0x1000, &mut access));
        assert!(allocator.free(0x2000, &mut access));
        assert_eq!(allocator.free_list_length(), 2);
        assert_eq!(allocator.allocate(&[], &[], &mut access), Some(0x2000));
        assert_eq!(allocator.allocate(&[], &[], &mut access), Some(0x1000));
        assert_eq!(allocator.allocate(&[], &[], &mut access), None);
        assert_eq!(allocator.free_list_length(), 0);
    }

    #[test]
    fn two_regions_hand_out_every_page_exactly_once() {
        let regions = [usable(0x1000, 0x2000), usable(0x5000, 0x2000)];
        let mut allocator = PageAllocator::<2>::new();
        let mut access = FakeAccess::new();
        let mut pages = Vec::new();
        for _ in 0..4 {
            pages.push(allocator.allocate(&regions, &[], &mut access).unwrap());
        }
        pages.sort();
        assert_eq!(pages.as_slice(), &[0x1000, 0x2000, 0x5000, 0x6000]);
        assert_eq!(allocator.allocate(&regions, &[], &mut access), None);
    }

    #[test]
    fn failed_page_access_leaves_the_free_list_unchanged() {
        let mut allocator = PageAllocator::<4>::new();
        let mut access = FakeAccess::new();
        assert!(allocator.free(0x1000, &mut access));
        access.fail_reads = true;
        assert_eq!(allocator.allocate(&[], &[], &mut access), None);
        assert_eq!(allocator.free_list_length(), 1);
        access.fail_reads = false;
        assert_eq!(allocator.allocate(&[], &[], &mut access), Some(0x1000));

        access.fail_writes = true;
        assert!(!allocator.free(0x2000, &mut access));
        assert_eq!(allocator.free_list_length(), 0);
        assert_eq!(allocator.allocate(&[], &[], &mut access), None);
    }

    #[test]
    fn too_many_regions_returns_none_without_panicking() {
        let regions = [usable(0x1000, 0x1000), usable(0x2000, 0x1000), usable(0x3000, 0x1000)];
        let mut allocator = PageAllocator::<2>::new();
        let mut access = FakeAccess::new();
        assert_eq!(allocator.allocate(&regions, &[], &mut access), None);
    }

    #[test]
    fn page_zero_and_unaligned_pages_are_rejected() {
        let mut allocator = PageAllocator::<4>::new();
        let mut access = FakeAccess::new();
        assert!(!allocator.free(0, &mut access));
        assert!(!allocator.free(0x1001, &mut access));
        assert_eq!(allocator.free_list_length(), 0);
        assert!(access.links.is_empty());
    }

    #[test]
    fn a_new_allocator_is_all_zero_bytes() {
        let allocator = PageAllocator::<4>::new();
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&allocator as *const PageAllocator<4>).cast::<u8>(),
                core::mem::size_of_val(&allocator),
            )
        };
        assert!(bytes.iter().all(|byte| *byte == 0));
    }
}
