//! Hands out blocks of one through eight pages of physical memory, and joins freed neighbors again.

use crate::pages::{MemoryRegion, PAGE_SIZE};

pub const ORDERS: usize = 4;

/// The smallest block that holds this many bytes.
pub const fn order_for(bytes: usize) -> usize {
    let mut order = 0;
    while (PAGE_SIZE as usize) << order < bytes {
        order += 1;
    }
    assert!(order < ORDERS, "no block is that large");
    order
}

const PAGE_MASK: u64 = PAGE_SIZE - 1;
const WORD_BITS: u64 = 64;

/// Access to free memory by physical address. `word` counts u64 values inside a page and is 0 or 1.
pub trait BlockAccess {
    fn read(&mut self, page: u64, word: usize) -> u64;
    fn write(&mut self, page: u64, word: usize, value: u64);
}

#[derive(Clone, Copy)]
struct Layout {
    pages: u64,
    free_base: [u64; ORDERS],
    bits: u64,
}

impl Layout {
    const fn new(end: u64) -> Self {
        let pages = page_count(end);
        let mut free_base = [0; ORDERS];
        let mut bits = pages;
        let mut order = 0;
        while order < ORDERS {
            free_base[order] = bits;
            bits = bits.saturating_add(block_count(pages, order));
            order += 1;
        }
        Self {
            pages,
            free_base,
            bits,
        }
    }

    fn words(&self) -> usize {
        words_for_bits(self.bits)
    }
}

const fn page_count(end: u64) -> u64 {
    if end == 0 {
        0
    } else {
        (end - 1) / PAGE_SIZE + 1
    }
}

const fn block_count(pages: u64, order: usize) -> u64 {
    if pages == 0 {
        0
    } else {
        (pages - 1) / (1u64 << order) + 1
    }
}

const fn words_for_bits(bits: u64) -> usize {
    if bits == 0 {
        return 0;
    }
    let words = (bits - 1) / WORD_BITS + 1;
    if words > usize::MAX as u64 {
        usize::MAX
    } else {
        words as usize
    }
}

fn align_up(address: u64) -> Option<u64> {
    address
        .checked_add(PAGE_MASK)
        .map(|value| value & !PAGE_MASK)
}

fn align_up_saturating(address: u64) -> u64 {
    align_up(address).unwrap_or(u64::MAX)
}

fn page_exclusion(start: u64, end: u64) -> Option<(u64, u64)> {
    if end <= start {
        return None;
    }
    Some((start & !PAGE_MASK, align_up_saturating(end)))
}

#[repr(C)]
pub struct BlockAllocator {
    // Zeroable storage is needed because Option<&mut [u64]> has a nonzero niche.
    bitmap: core::mem::MaybeUninit<Option<&'static mut [u64]>>,
    bitmap_ready: u64,
    layout: Layout,
    heads: [u64; ORDERS],
    end: u64,
    free_pages: u64,
    total_pages: u64,
}

impl BlockAllocator {
    pub const fn new() -> Self {
        Self {
            bitmap: core::mem::MaybeUninit::zeroed(),
            bitmap_ready: 0,
            layout: Layout::new(0),
            heads: [0; ORDERS],
            end: 0,
            free_pages: 0,
            total_pages: 0,
        }
    }

    fn bitmap(&self) -> Option<&[u64]> {
        if self.bitmap_ready == 0 {
            return None;
        }
        // The flag is set only after initialize writes a valid option.
        unsafe { self.bitmap.assume_init_ref() }.as_deref()
    }

    fn bitmap_mut(&mut self) -> Option<&mut [u64]> {
        if self.bitmap_ready == 0 {
            return None;
        }
        // The flag is set only after initialize writes a valid option.
        unsafe { self.bitmap.assume_init_mut() }.as_deref_mut()
    }

    /// Words that the bitmap needs for memory up to the address `end`.
    pub fn bitmap_words(end: u64) -> usize {
        Layout::new(end).words()
    }

    /// Starts with no free memory. The bitmap must have bitmap_words(end) words; it is cleared here.
    pub fn initialize(&mut self, bitmap: &'static mut [u64], end: u64) {
        for word in bitmap.iter_mut() {
            *word = 0;
        }
        self.heads = [0; ORDERS];
        self.layout = Layout::new(end);
        self.end = end;
        self.free_pages = 0;
        self.total_pages = 0;
        self.bitmap.write(Some(bitmap));
        self.bitmap_ready = 1;
    }

    /// Starts with all usable memory. The bitmap gets the first part with enough
    /// space. Returns `false` if there is none.
    ///
    /// # Safety
    /// Nothing else may use this memory. `pointer` tells where the kernel can
    /// access a physical address of it.
    pub unsafe fn take_over(
        &mut self,
        regions: &[MemoryRegion],
        reserved: &[(u64, u64)],
        access: &mut impl BlockAccess,
        pointer: impl Fn(u64) -> *mut u64,
    ) -> bool {
        let mut end = 0;
        usable_ranges(regions, reserved, &mut |_, stop| end = end.max(stop));
        let words = Self::bitmap_words(end);
        let size = align_up_saturating(words as u64 * 8);
        let mut place = None;
        usable_ranges(regions, reserved, &mut |start, stop| {
            if place.is_none() && start != 0 && stop - start >= size {
                place = Some(start);
            }
        });
        let Some(place) = place else {
            return false;
        };
        self.initialize(core::slice::from_raw_parts_mut(pointer(place), words), end);
        usable_ranges(regions, reserved, &mut |start, stop| {
            self.add(start, stop.min(place), access);
            self.add(start.max(place + size), stop, access);
        });
        true
    }

    fn ready(&self) -> bool {
        self.bitmap()
            .is_some_and(|bitmap| bitmap.len() >= self.layout.words())
    }

    fn bit_at(&self, index: u64) -> bool {
        let Some(bitmap) = self.bitmap() else {
            return false;
        };
        let Some(word) = bitmap.get((index / WORD_BITS) as usize) else {
            return false;
        };
        word & (1u64 << (index % WORD_BITS)) != 0
    }

    fn set_bit_at(&mut self, index: u64) -> bool {
        let Some(bitmap) = self.bitmap_mut() else {
            return false;
        };
        let Some(word) = bitmap.get_mut((index / WORD_BITS) as usize) else {
            return false;
        };
        *word |= 1u64 << (index % WORD_BITS);
        true
    }

    fn clear_bit_at(&mut self, index: u64) -> bool {
        let Some(bitmap) = self.bitmap_mut() else {
            return false;
        };
        let Some(word) = bitmap.get_mut((index / WORD_BITS) as usize) else {
            return false;
        };
        *word &= !(1u64 << (index % WORD_BITS));
        true
    }

    fn membership(&self, layout: &Layout, page: u64) -> bool {
        page < layout.pages && self.bit_at(page)
    }

    fn free_bit(&self, layout: &Layout, order: usize, page: u64) -> bool {
        if order >= ORDERS || page >= layout.pages {
            return false;
        }
        let block = page >> order;
        let Some(index) = layout.free_base[order].checked_add(block) else {
            return false;
        };
        index < layout.bits && self.bit_at(index)
    }

    fn page_is_free(&self, layout: &Layout, page: u64) -> bool {
        (0..ORDERS).any(|order| self.free_bit(layout, order, page))
    }

    fn block_belongs(&self, layout: &Layout, block_page: u64, order: usize) -> bool {
        if order >= ORDERS || block_page >= layout.pages {
            return false;
        }
        let count = 1u64 << order;
        if count > layout.pages - block_page {
            return false;
        }
        (0..count).all(|offset| self.membership(layout, block_page + offset))
    }

    fn remove_free(&mut self, block: u64, order: usize, access: &mut impl BlockAccess) {
        let next = access.read(block, 0);
        let previous = access.read(block, 1);
        if previous == 0 {
            self.heads[order] = next;
        } else {
            access.write(previous, 0, next);
        }
        if next != 0 {
            access.write(next, 1, previous);
        }
    }

    fn insert_linked(&mut self, block: u64, order: usize, access: &mut impl BlockAccess) {
        let head = self.heads[order];
        access.write(block, 0, head);
        access.write(block, 1, 0);
        if head != 0 {
            access.write(head, 1, block);
        }
        self.heads[order] = block;
    }

    fn insert_free(&mut self, mut block: u64, mut order: usize, access: &mut impl BlockAccess) {
        let layout = self.layout;
        while order + 1 < ORDERS {
            let size = PAGE_SIZE << order;
            let buddy = block ^ size;
            let buddy_page = buddy / PAGE_SIZE;
            if buddy == 0
                || !self.block_belongs(&layout, buddy_page, order)
                || !self.free_bit(&layout, order, buddy_page)
            {
                break;
            }
            self.remove_free(buddy, order, access);
            self.clear_bit_at(layout.free_base[order] + (buddy_page >> order));
            self.free_pages = self.free_pages.saturating_sub(1u64 << order);
            block = block.min(buddy);
            order += 1;
        }

        let block_page = block / PAGE_SIZE;
        let index = layout.free_base[order] + (block_page >> order);
        if !self.set_bit_at(index) {
            return;
        }
        self.insert_linked(block, order, access);
        self.free_pages = self.free_pages.saturating_add(1u64 << order);
    }

    fn insert_run(&mut self, start: u64, end: u64, access: &mut impl BlockAccess) {
        let mut cursor = end;
        while cursor > start {
            let remaining = (cursor - start) / PAGE_SIZE;
            let mut order = ORDERS - 1;
            while order > 0 {
                let size = PAGE_SIZE << order;
                if remaining >= (1u64 << order) && (cursor - size) & (size - 1) == 0 {
                    break;
                }
                order -= 1;
            }
            let size = PAGE_SIZE << order;
            let block = cursor - size;
            self.insert_free(block, order, access);
            cursor = block;
        }
    }

    /// Adds free memory, rounded inwards to whole pages, ignoring what lies beyond `end`.
    pub fn add(&mut self, start: u64, end: u64, access: &mut impl BlockAccess) {
        if !self.ready() || start >= end || start >= self.end {
            return;
        }
        let Some(start) = align_up(start) else {
            return;
        };
        let start = start.max(PAGE_SIZE);
        let limit = end.min(self.end) & !PAGE_MASK;
        if start >= limit {
            return;
        }
        let layout = self.layout;
        let mut cursor = start;
        while cursor < limit {
            let Some(next) = cursor.checked_add(PAGE_SIZE) else {
                return;
            };
            if self.membership(&layout, cursor / PAGE_SIZE) {
                cursor = next;
                continue;
            }
            let run_start = cursor;
            while cursor < limit {
                let Some(next) = cursor.checked_add(PAGE_SIZE) else {
                    return;
                };
                if self.membership(&layout, cursor / PAGE_SIZE) {
                    break;
                }
                cursor = next;
            }
            let run_end = cursor;
            let mut page = run_start;
            while page < run_end {
                self.set_bit_at(page / PAGE_SIZE);
                let Some(next) = page.checked_add(PAGE_SIZE) else {
                    return;
                };
                page = next;
            }
            self.total_pages = self
                .total_pages
                .saturating_add((run_end - run_start) / PAGE_SIZE);
            self.insert_run(run_start, run_end, access);
        }
    }

    pub fn allocate(&mut self, order: usize, access: &mut impl BlockAccess) -> Option<u64> {
        if order >= ORDERS || !self.ready() {
            return None;
        }
        let mut source_order = order;
        while source_order < ORDERS && self.heads[source_order] == 0 {
            source_order += 1;
        }
        if source_order == ORDERS {
            return None;
        }
        let block = self.heads[source_order];
        let mut splits = [(0u64, 0usize); ORDERS - 1];
        let mut split_count = 0;
        let mut current_order = source_order;
        while current_order > order {
            current_order -= 1;
            let upper = block.checked_add(PAGE_SIZE << current_order)?;
            splits[split_count] = (upper, current_order);
            split_count += 1;
        }

        self.remove_free(block, source_order, access);
        let layout = self.layout;
        self.clear_bit_at(layout.free_base[source_order] + ((block / PAGE_SIZE) >> source_order));
        self.free_pages = self.free_pages.saturating_sub(1u64 << source_order);
        for (upper, upper_order) in splits.into_iter().take(split_count) {
            self.insert_free(upper, upper_order, access);
        }
        Some(block)
    }

    /// Returns false and changes nothing for an invalid order, a misaligned or unknown address, or a block that is already free, wholly or in part.
    pub fn free(&mut self, block: u64, order: usize, access: &mut impl BlockAccess) -> bool {
        if block == 0 || order >= ORDERS || !self.ready() {
            return false;
        }
        let size = PAGE_SIZE << order;
        if block & (size - 1) != 0 {
            return false;
        }
        let layout = self.layout;
        let block_page = block / PAGE_SIZE;
        if !self.block_belongs(&layout, block_page, order) {
            return false;
        }
        let count = 1u64 << order;
        for offset in 0..count {
            if self.page_is_free(&layout, block_page + offset) {
                return false;
            }
        }
        self.insert_free(block, order, access);
        true
    }

    pub fn free_pages(&self) -> u64 {
        self.free_pages
    }

    pub fn total_pages(&self) -> u64 {
        self.total_pages
    }
}

/// Calls `found` for each usable part: regions of kind 1 without `reserved` ranges and without regions of another kind. In ascending order within a region, whole pages only.
pub fn usable_ranges(
    regions: &[MemoryRegion],
    reserved: &[(u64, u64)],
    found: &mut dyn FnMut(u64, u64),
) {
    for region in regions {
        if region.kind != 1 {
            continue;
        }
        let Some(region_end) = region.end() else {
            continue;
        };
        let Some(start) = align_up(region.base) else {
            continue;
        };
        let end = region_end & !PAGE_MASK;
        if start >= end {
            continue;
        }
        let mut cursor = start;
        loop {
            let mut next_start = end;
            let mut next_end = end;
            let mut have_exclusion = false;
            for (reserved_start, reserved_end) in reserved {
                let Some((exclusion_start, exclusion_end)) =
                    page_exclusion(*reserved_start, *reserved_end)
                else {
                    continue;
                };
                let exclusion_start = exclusion_start.max(cursor);
                let exclusion_end = exclusion_end.min(end);
                if exclusion_start >= exclusion_end || exclusion_end <= cursor {
                    continue;
                }
                if !have_exclusion
                    || exclusion_start < next_start
                    || (exclusion_start == next_start && exclusion_end > next_end)
                {
                    next_start = exclusion_start;
                    next_end = exclusion_end;
                    have_exclusion = true;
                }
            }
            for other in regions {
                if other.kind == 1 || other.length == 0 {
                    continue;
                }
                let Some(other_end) = other.end() else {
                    continue;
                };
                let Some((exclusion_start, exclusion_end)) =
                    page_exclusion(other.base, other_end)
                else {
                    continue;
                };
                let exclusion_start = exclusion_start.max(cursor);
                let exclusion_end = exclusion_end.min(end);
                if exclusion_start >= exclusion_end || exclusion_end <= cursor {
                    continue;
                }
                if !have_exclusion
                    || exclusion_start < next_start
                    || (exclusion_start == next_start && exclusion_end > next_end)
                {
                    next_start = exclusion_start;
                    next_end = exclusion_end;
                    have_exclusion = true;
                }
            }
            if !have_exclusion {
                found(cursor, end);
                break;
            }
            if next_start > cursor {
                found(cursor, next_start);
            }
            if next_end <= cursor {
                break;
            }
            cursor = next_end;
            if cursor >= end {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::vec;
    use std::vec::Vec;

    const BASE: u64 = 0x8000;
    const PAGES: u64 = 64;
    const END: u64 = BASE + PAGES * PAGE_SIZE;

    #[derive(Clone)]
    struct FakeMemory {
        words: HashMap<u64, [u64; 2]>,
        free: HashSet<u64>,
        allocated: HashSet<u64>,
        reads: usize,
        writes: usize,
    }

    impl FakeMemory {
        fn new() -> Self {
            Self {
                words: HashMap::new(),
                free: HashSet::new(),
                allocated: HashSet::new(),
                reads: 0,
                writes: 0,
            }
        }

        fn check(&self, page: u64) {
            assert!(self.free.contains(&page), "access to non-free page {page:#x}");
        }

        fn mark_added(&mut self, start: u64, end: u64, limit: u64) {
            let start = align_up(start).unwrap_or(u64::MAX).max(PAGE_SIZE);
            let end = end.min(limit) & !PAGE_MASK;
            let mut page = start;
            while page < end {
                if !self.allocated.contains(&page) {
                    self.free.insert(page);
                }
                page += PAGE_SIZE;
            }
        }

        fn add(&mut self, allocator: &mut BlockAllocator, start: u64, end: u64) {
            let limit = allocator.end;
            self.mark_added(start, end, limit);
            allocator.add(start, end, self);
        }

        fn allocate(&mut self, allocator: &mut BlockAllocator, order: usize) -> Option<u64> {
            let block = allocator.allocate(order, self);
            if let Some(block) = block {
                for offset in 0..(1u64 << order) {
                    let page = block + offset * PAGE_SIZE;
                    self.free.remove(&page);
                    self.allocated.insert(page);
                }
            }
            block
        }

        fn free(&mut self, allocator: &mut BlockAllocator, block: u64, order: usize) -> bool {
            for offset in 0..(1u64 << order) {
                let page = block + offset * PAGE_SIZE;
                self.allocated.remove(&page);
                self.free.insert(page);
            }
            let result = allocator.free(block, order, self);
            assert!(result, "valid free was rejected");
            result
        }
    }

    impl BlockAccess for FakeMemory {
        fn read(&mut self, page: u64, word: usize) -> u64 {
            self.check(page);
            assert!(word < 2);
            self.reads += 1;
            self.words.get(&page).copied().unwrap_or([0; 2])[word]
        }

        fn write(&mut self, page: u64, word: usize, value: u64) {
            self.check(page);
            assert!(word < 2);
            self.writes += 1;
            self.words.entry(page).or_insert([0; 2])[word] = value;
        }
    }

    fn allocator(end: u64) -> (BlockAllocator, FakeMemory) {
        let words = BlockAllocator::bitmap_words(end);
        let bitmap = std::boxed::Box::leak(std::vec![u64::MAX; words].into_boxed_slice());
        let mut allocator = BlockAllocator::new();
        allocator.initialize(bitmap, end);
        (allocator, FakeMemory::new())
    }

    fn managed_allocator() -> (BlockAllocator, FakeMemory) {
        let (mut allocator, mut memory) = allocator(END);
        memory.add(&mut allocator, BASE, END);
        (allocator, memory)
    }

    fn bounded_allocate(
        allocator: &mut BlockAllocator,
        memory: &mut FakeMemory,
        order: usize,
        maximum: &mut usize,
    ) -> Option<u64> {
        memory.reads = 0;
        memory.writes = 0;
        let result = memory.allocate(allocator, order);
        let accesses = memory.reads + memory.writes;
        *maximum = (*maximum).max(accesses);
        assert!(accesses <= 20, "allocation used {accesses} accesses");
        result
    }

    fn bounded_free(
        allocator: &mut BlockAllocator,
        memory: &mut FakeMemory,
        block: u64,
        order: usize,
        maximum: &mut usize,
    ) {
        memory.reads = 0;
        memory.writes = 0;
        memory.free(allocator, block, order);
        let accesses = memory.reads + memory.writes;
        *maximum = (*maximum).max(accesses);
        assert!(accesses <= 20, "free used {accesses} accesses");
    }

    fn assert_counts(allocator: &BlockAllocator, memory: &FakeMemory) {
        assert_eq!(
            allocator.free_pages() + memory.allocated.len() as u64,
            allocator.total_pages()
        );
        assert_eq!(allocator.total_pages(), PAGES);
    }

    #[test]
    fn new_allocator_is_all_zero_bytes() {
        let allocator = BlockAllocator::new();
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&allocator as *const BlockAllocator).cast::<u8>(),
                core::mem::size_of_val(&allocator),
            )
        };
        assert!(bytes.iter().all(|byte| *byte == 0));
        assert_eq!(allocator.free_pages(), 0);
        assert_eq!(allocator.total_pages(), 0);
    }

    #[test]
    fn bitmap_words_include_membership_and_all_orders() {
        assert_eq!(BlockAllocator::bitmap_words(0), 0);
        assert_eq!(BlockAllocator::bitmap_words(PAGE_SIZE), 1);
        assert_eq!(BlockAllocator::bitmap_words(4 * PAGE_SIZE), 1);
        let mib = 1024 * 1024;
        assert_eq!(BlockAllocator::bitmap_words(448 * mib), 5152);
        let _ = BlockAllocator::bitmap_words(u64::MAX);
    }

    #[test]
    fn splitting_and_joining_restore_the_starting_state() {
        let (mut allocator, mut memory) = managed_allocator();
        let initial_free = allocator.free_pages();
        let block = memory.allocate(&mut allocator, 2).unwrap();
        assert_eq!(block, BASE);
        assert_eq!(allocator.free_pages(), initial_free - 4);
        assert!(memory.free(&mut allocator, block, 2));
        assert_eq!(allocator.free_pages(), initial_free);

        let one = memory.allocate(&mut allocator, 0).unwrap();
        let two = memory.allocate(&mut allocator, 0).unwrap();
        assert_ne!(one, two);
        assert_eq!(one & PAGE_MASK, 0);
        assert_eq!(two & PAGE_MASK, 0);
        assert!(memory.free(&mut allocator, one, 0));
        assert!(memory.free(&mut allocator, two, 0));
        assert_eq!(allocator.free_pages(), initial_free);
        let restored = memory.allocate(&mut allocator, 2).unwrap();
        assert_eq!(restored & (4 * PAGE_SIZE - 1), 0);
        assert!(memory.free(&mut allocator, restored, 2));
        assert_eq!(allocator.free_pages(), initial_free);
    }

    #[test]
    fn blocks_are_aligned_and_never_overlap() {
        let (mut allocator, mut memory) = managed_allocator();
        let mut owned = Vec::new();
        let mut pages = HashSet::new();
        for order in 0..ORDERS {
            for _ in 0..8 {
                let Some(block) = memory.allocate(&mut allocator, order) else {
                    break;
                };
                assert_eq!(block & ((PAGE_SIZE << order) - 1), 0);
                for offset in 0..(1u64 << order) {
                    assert!(pages.insert(block + offset * PAGE_SIZE));
                }
                owned.push((block, order));
            }
        }
        for (block, order) in owned {
            memory.free(&mut allocator, block, order);
        }
        assert_eq!(allocator.free_pages(), PAGES);
    }

    #[test]
    fn every_order_hands_out_each_page_exactly_once() {
        for order in 0..ORDERS {
            let (mut allocator, mut memory) = managed_allocator();
            let mut result = Vec::new();
            while let Some(block) = memory.allocate(&mut allocator, order) {
                result.push(block);
            }
            let expected_pages = PAGES / (1u64 << order);
            assert_eq!(result.len() as u64, expected_pages);
            let mut pages = HashSet::new();
            for block in result {
                assert_eq!(block & ((PAGE_SIZE << order) - 1), 0);
                for offset in 0..(1u64 << order) {
                    assert!(pages.insert(block + offset * PAGE_SIZE));
                }
            }
            assert_eq!(pages.len() as u64, PAGES);
            assert_eq!(allocator.free_pages(), 0);
        }
    }

    #[test]
    fn adding_unaligned_touching_and_overflowing_ranges_is_checked() {
        let (mut allocator, mut memory) = allocator(END + 2 * PAGE_SIZE);
        memory.add(&mut allocator, BASE - 123, BASE + 3 * PAGE_SIZE + 456);
        assert_eq!(allocator.total_pages(), 3);
        memory.add(&mut allocator, BASE + 3 * PAGE_SIZE, BASE + 5 * PAGE_SIZE);
        assert_eq!(allocator.total_pages(), 5);
        memory.add(&mut allocator, BASE + 2 * PAGE_SIZE, BASE + 4 * PAGE_SIZE);
        assert_eq!(allocator.total_pages(), 5);
        let limit = allocator.end;
        memory.add(&mut allocator, limit, limit + 2 * PAGE_SIZE);
        assert_eq!(allocator.total_pages(), 5);
        memory.add(&mut allocator, u64::MAX - 10, u64::MAX);
        assert_eq!(allocator.total_pages(), 5);
        assert_eq!(allocator.free_pages(), 5);
        assert_eq!(memory.allocate(&mut allocator, 2), Some(BASE));
    }

    #[test]
    fn memory_can_start_at_the_first_page() {
        let (mut allocator, mut memory) = allocator(8 * PAGE_SIZE);
        memory.add(&mut allocator, 0, 3 * PAGE_SIZE);
        assert_eq!(allocator.total_pages(), 2);
        assert_eq!(memory.allocate(&mut allocator, 0), Some(PAGE_SIZE));
        assert_eq!(memory.allocate(&mut allocator, 0), Some(2 * PAGE_SIZE));
        assert_eq!(memory.allocate(&mut allocator, 0), None);
    }

    #[test]
    fn taking_over_all_memory_keeps_the_bitmap_and_reserved_parts() {
        const PAGE: usize = PAGE_SIZE as usize;
        // The first usable part is too small for the bitmap.
        let end = 0x1000_0000;
        let regions = [
            MemoryRegion::new(0, 0x3000, 1),
            MemoryRegion::new(0x10_0000, end - 0x10_0000, 1),
            MemoryRegion::new(0x20_0000, 0x1000, 2),
        ];
        let reserved = [(0, 0x1000), (0x30_0000, 0x30_1000)];
        let words = BlockAllocator::bitmap_words(end);
        let bitmap_pages = (words * 8).div_ceil(PAGE) as u64;
        assert!(bitmap_pages > 2);

        let storage = std::vec![u64::MAX; words].leak().as_mut_ptr() as usize;
        let places = std::cell::RefCell::new(Vec::new());
        let mut allocator = BlockAllocator::new();
        let mut memory = FakeMemory::new();
        memory.mark_added(0, end, end);
        assert!(unsafe {
            allocator.take_over(&regions, &reserved, &mut memory, |place| {
                places.borrow_mut().push(place);
                storage as *mut u64
            })
        });
        assert_eq!(*places.borrow(), [0x10_0000]);
        assert_eq!(
            allocator.total_pages(),
            2 + (end - 0x10_0000) / PAGE_SIZE - 2 - bitmap_pages
        );
        while let Some(page) = allocator.allocate(0, &mut memory) {
            assert!(page >= 0x1000 && page != 0x20_0000 && page != 0x30_0000);
            assert!(!(0x10_0000..0x10_0000 + bitmap_pages * PAGE_SIZE).contains(&page));
        }
        assert_eq!(allocator.free_pages(), 0);

        let mut nothing = BlockAllocator::new();
        assert!(!unsafe {
            nothing.take_over(&regions, &[(0, end)], &mut memory, |_| unreachable!())
        });
        assert_eq!(nothing.allocate(0, &mut memory), None);
    }

    #[test]
    fn invalid_frees_and_orders_change_nothing() {
        let (mut allocator, mut memory) = managed_allocator();
        let block = memory.allocate(&mut allocator, 0).unwrap();
        let before_free = allocator.free_pages();
        let before_total = allocator.total_pages();
        let before_words = memory.words.clone();
        let before_free_set = memory.free.clone();
        assert!(!allocator.free(block, ORDERS, &mut memory));
        assert!(!allocator.free(block + 1, 0, &mut memory));
        assert!(!allocator.free(0x9_0000, 0, &mut memory));
        assert!(!allocator.free(block, 1, &mut memory));
        assert_eq!(allocator.free_pages(), before_free);
        assert_eq!(allocator.total_pages(), before_total);
        assert_eq!(memory.words, before_words);
        assert_eq!(memory.free, before_free_set);
        assert!(memory.free(&mut allocator, block, 0));
        let before_words = memory.words.clone();
        assert!(!allocator.free(block, 0, &mut memory));
        assert_eq!(memory.words, before_words);
        assert_eq!(allocator.free_pages(), PAGES);
        assert!(allocator.allocate(ORDERS, &mut memory).is_none());
        assert!(allocator.allocate(usize::MAX, &mut memory).is_none());
    }

    #[test]
    fn allocated_link_looking_values_are_ignored() {
        let (mut allocator, mut memory) = managed_allocator();
        let first = memory.allocate(&mut allocator, 1).unwrap();
        let second = memory.allocate(&mut allocator, 1).unwrap();
        for block in [first, second] {
            for offset in 0..2 {
                let page = block + offset * PAGE_SIZE;
                memory.words.insert(page, [u64::MAX, u64::MAX - 1]);
            }
        }
        let third = memory.allocate(&mut allocator, 0).unwrap();
        memory.words.insert(third, [u64::MAX, u64::MAX]);
        assert!(memory.free(&mut allocator, first, 1));
        assert!(memory.free(&mut allocator, second, 1));
        assert!(memory.free(&mut allocator, third, 0));
        assert_eq!(allocator.free_pages(), PAGES);
        let restored = memory.allocate(&mut allocator, 2).unwrap();
        assert_eq!(restored & (4 * PAGE_SIZE - 1), 0);
        assert!(memory.free(&mut allocator, restored, 2));
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut value = self.0;
            value ^= value << 13;
            value ^= value >> 7;
            value ^= value << 17;
            self.0 = value;
            value
        }
    }

    fn verify_all_free_pages(
        allocator: &mut BlockAllocator,
        memory: &mut FakeMemory,
        allocated_pages: &mut HashSet<u64>,
    ) {
        let mut verification = Vec::new();
        while let Some(block) = memory.allocate(allocator, 0) {
            assert!(allocated_pages.insert(block));
            verification.push(block);
        }
        assert_eq!(allocated_pages.len() as u64, PAGES);
        assert_eq!(allocator.free_pages(), 0);
        for block in verification {
            assert!(memory.free(allocator, block, 0));
            assert!(allocated_pages.remove(&block));
        }
        assert_eq!(allocator.free_pages(), PAGES - allocated_pages.len() as u64);
    }

    #[test]
    fn random_operations_match_the_page_model() {
        for seed in [0x9e37_79b9_7f4a_7c15, 0x1234_5678_9abc_def0, 0xdead_beef_1234_5678, 0x8000_0000_0000_0001] {
            let (mut allocator, mut memory) = managed_allocator();
            let mut rng = Rng(seed);
            let mut owned: Vec<(u64, usize)> = Vec::new();
            let mut allocated_pages = HashSet::new();
            for step in 0..50_000 {
                let operation = rng.next() % 100;
                if operation < 42 && !owned.is_empty() {
                    let index = (rng.next() as usize) % owned.len();
                    let (block, order) = owned.swap_remove(index);
                    assert!(memory.free(&mut allocator, block, order));
                    for offset in 0..(1u64 << order) {
                        assert!(allocated_pages.remove(&(block + offset * PAGE_SIZE)));
                    }
                } else {
                    let order = (rng.next() % 5) as usize;
                    let before = allocator.free_pages();
                    let block = memory.allocate(&mut allocator, order);
                    if order >= ORDERS {
                        assert!(block.is_none());
                        assert_eq!(allocator.free_pages(), before);
                    } else if let Some(block) = block {
                        assert_eq!(block & ((PAGE_SIZE << order) - 1), 0);
                        for offset in 0..(1u64 << order) {
                            assert!(allocated_pages.insert(block + offset * PAGE_SIZE));
                        }
                        owned.push((block, order));
                    }
                }
                assert_counts(&allocator, &memory);
                assert_eq!(allocator.free_pages(), PAGES - allocated_pages.len() as u64);
                for (block, order) in &owned {
                    assert_eq!(block & ((PAGE_SIZE << order) - 1), 0);
                }
                if (step + 1) % 1_000 == 0 {
                    verify_all_free_pages(&mut allocator, &mut memory, &mut allocated_pages);
                }
            }
            while let Some((block, order)) = owned.pop() {
                assert!(memory.free(&mut allocator, block, order));
            }
            assert_eq!(allocator.free_pages(), PAGES);
            let mut blocks = Vec::new();
            while let Some(block) = memory.allocate(&mut allocator, 2) {
                blocks.push(block);
            }
            assert_eq!(blocks.len() as u64, PAGES / 4);
            let mut pages = HashSet::new();
            for block in blocks {
                assert_eq!(block & (4 * PAGE_SIZE - 1), 0);
                for offset in 0..4 {
                    assert!(pages.insert(block + offset * PAGE_SIZE));
                }
            }
            assert_eq!(pages.len() as u64, PAGES);
        }
    }

    #[test]
    fn allocations_and_frees_have_bounded_accesses() {
        const LARGE_BASE: u64 = 0x10_0000;
        const BLOCKS: usize = 10_000;
        const LARGE_PAGES: u64 = BLOCKS as u64 * 4;
        let end = LARGE_BASE + LARGE_PAGES * PAGE_SIZE;
        let mut maximum = 0;
        let mut rng = Rng(0x4d59_5df4_d0f3_3173);

        for target_order in 0..ORDERS {
            let (mut allocator, mut memory) = allocator(end);
            memory.add(&mut allocator, LARGE_BASE, end);
            let mut owned = Vec::new();
            for _ in 0..BLOCKS {
                owned.push(bounded_allocate(&mut allocator, &mut memory, 2, &mut maximum).unwrap());
            }
            assert_eq!(allocator.free_pages(), 0);

            for index in (1..owned.len()).rev() {
                let other = rng.next() as usize % (index + 1);
                owned.swap(index, other);
            }
            for block in owned {
                bounded_free(&mut allocator, &mut memory, block, 2, &mut maximum);
            }
            assert_eq!(allocator.free_pages(), LARGE_PAGES);

            for order in 0..ORDERS {
                let block = bounded_allocate(&mut allocator, &mut memory, order, &mut maximum).unwrap();
                bounded_free(&mut allocator, &mut memory, block, order, &mut maximum);
            }

            let mut allocated = Vec::new();
            while let Some(block) = bounded_allocate(&mut allocator, &mut memory, target_order, &mut maximum) {
                allocated.push(block);
            }
            assert_eq!(allocated.len() as u64, LARGE_PAGES / (1u64 << target_order));
            assert_eq!(allocator.free_pages(), 0);
            for block in allocated {
                bounded_free(&mut allocator, &mut memory, block, target_order, &mut maximum);
            }
            assert_eq!(allocator.free_pages(), LARGE_PAGES);
        }
        std::println!("largest bounded-test access count: {maximum}");
    }

    #[test]
    fn usable_ranges_subtract_reserved_and_other_kinds() {
        let base = 0x10000;
        let regions = [
            MemoryRegion::new(base, 0x10000, 1),
            MemoryRegion::new(base + 0x5000, 0x2000, 2),
        ];
        let reserved = [
            (base, base + 0x2000),
            (base + 0x5000, base + 0x7000),
            (base + 0x6000, base + 0x9000),
            (base + 0xe000, base + 0x10000),
        ];
        let mut ranges = Vec::new();
        usable_ranges(&regions, &reserved, &mut |start, end| ranges.push((start, end)));
        assert_eq!(
            ranges,
            vec![
                (base + 0x2000, base + 0x5000),
                (base + 0x9000, base + 0xe000),
            ]
        );
    }

    #[test]
    fn usable_ranges_handle_unaligned_and_overflowing_regions() {
        let base = 0x20003;
        let regions = [
            MemoryRegion::new(base, 0x5000, 1),
            MemoryRegion::new(u64::MAX - 10, 20, 1),
            MemoryRegion::new(0x80000, 0x1000, 2),
            MemoryRegion::new(u64::MAX - 10, 20, 2),
        ];
        let mut ranges = Vec::new();
        usable_ranges(&regions, &[], &mut |start, end| ranges.push((start, end)));
        assert_eq!(ranges, vec![(0x21000, 0x25000)]);
    }
}
