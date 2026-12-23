//! Hardware-independent allocation of extra memory in a program's address space.

use crate::pages::PAGE_SIZE;

pub const INVALID: i64 = -1;
pub const NO_MEMORY: i64 = -2;
pub const ADDRESS_SPACE_FULL: i64 = -3;
pub const NOT_MAPPED: i64 = -4;
pub const NOT_USER: i64 = -5;

/// The page tables of one program, for the range that extra memory may use.
pub trait PageTables {
    /// Whether nothing is at this page.
    fn is_free(&mut self, address: u64) -> bool;
    /// Whether this page is extra memory of the program.
    fn is_mapped(&mut self, address: u64) -> bool;
    /// Maps a new page of zeros that the program can write. Changes nothing and returns false if there is no memory.
    fn map(&mut self, address: u64) -> bool;
    /// Removes a mapped page and frees its memory.
    fn unmap(&mut self, address: u64) -> bool;
    /// Lets waiting interrupts happen. Called between two pages of a long
    /// operation, where the program can also be stopped for good.
    fn pause(&mut self) {}
}

/// Pages to handle without a pause.
const BURST: u64 = 64;

/// Addresses for extra memory, where the next search starts, and the bytes that
/// all programs share. A larger request fails without a search, which could take
/// very long.
#[derive(Clone, Copy)]
pub struct Area {
    pub start: u64,
    pub end: u64,
    pub next: u64,
    pub memory: u64,
}

fn pages(length: u64) -> Option<(u64, u64)> {
    let pages = length.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    let bytes = pages.checked_mul(PAGE_SIZE)?;
    Some((pages, bytes))
}

fn search(
    tables: &mut impl PageTables,
    area: &Area,
    mut candidate: u64,
    stop: u64,
    size: u64,
) -> Option<u64> {
    while candidate < stop {
        let end = candidate.checked_add(size)?;
        if end > area.end {
            return None;
        }

        let mut page = candidate;
        let mut occupied = None;
        while page < end {
            if !tables.is_free(page) {
                occupied = Some(page);
                break;
            }
            page = page.checked_add(PAGE_SIZE)?;
        }
        if occupied.is_none() {
            return Some(candidate);
        }
        candidate = occupied?.checked_add(PAGE_SIZE)?;
    }
    None
}

pub fn find_range(tables: &mut impl PageTables, area: &Area, size: u64) -> Option<u64> {
    let first = if area.next >= area.start && area.next < area.end {
        area.next
    } else {
        area.start
    };
    if let Some(found) = search(tables, area, first, area.end, size) {
        return Some(found);
    }
    if first != area.start {
        return search(tables, area, area.start, first, size);
    }
    None
}

pub fn map(tables: &mut impl PageTables, area: &mut Area, length: u64) -> i64 {
    if length == 0 {
        return INVALID;
    }
    let Some((pages, size)) = pages(length) else {
        return INVALID;
    };
    let Some(area_size) = area.end.checked_sub(area.start) else {
        return ADDRESS_SPACE_FULL;
    };
    if size > area_size {
        return ADDRESS_SPACE_FULL;
    }
    if size > area.memory {
        return NO_MEMORY;
    }
    let Some(start) = find_range(tables, area, size) else {
        return ADDRESS_SPACE_FULL;
    };

    for offset in 0..pages {
        if !tables.map(start + offset * PAGE_SIZE) {
            for mapped in (0..offset).rev() {
                let _ = tables.unmap(start + mapped * PAGE_SIZE);
                if mapped % BURST == 0 {
                    tables.pause();
                }
            }
            return NO_MEMORY;
        }
        if offset % BURST == BURST - 1 {
            tables.pause();
        }
    }
    area.next = start + size;
    start as i64
}

pub fn unmap(tables: &mut impl PageTables, area: &Area, address: u64, length: u64) -> i64 {
    if address < area.start
        || address >= area.end
        || address & (PAGE_SIZE - 1) != 0
        || length == 0
    {
        return INVALID;
    }
    let Some((pages, size)) = pages(length) else {
        return INVALID;
    };
    let Some(end) = address.checked_add(size) else {
        return INVALID;
    };
    if pages == 0 || end > area.end {
        return INVALID;
    }

    for offset in 0..pages {
        if !tables.is_mapped(address + offset * PAGE_SIZE) {
            return NOT_MAPPED;
        }
    }
    for offset in (0..pages).rev() {
        if !tables.unmap(address + offset * PAGE_SIZE) {
            return NOT_MAPPED;
        }
        if offset % BURST == 0 {
            tables.pause();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::collections::BTreeSet;
    use std::vec::Vec;

    const START: u64 = 0x1000_0000;

    struct Fake {
        mapped: BTreeSet<u64>,
        foreign: BTreeSet<u64>,
        limit: Option<usize>,
        unmaps: Vec<u64>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                mapped: BTreeSet::new(),
                foreign: BTreeSet::new(),
                limit: None,
                unmaps: Vec::new(),
            }
        }
    }

    impl PageTables for Fake {
        fn is_free(&mut self, address: u64) -> bool {
            !self.mapped.contains(&address) && !self.foreign.contains(&address)
        }

        fn is_mapped(&mut self, address: u64) -> bool {
            self.mapped.contains(&address)
        }

        fn map(&mut self, address: u64) -> bool {
            if self.limit.is_some_and(|limit| self.mapped.len() >= limit)
                || self.mapped.contains(&address)
                || self.foreign.contains(&address)
            {
                return false;
            }
            self.mapped.insert(address);
            true
        }

        fn unmap(&mut self, address: u64) -> bool {
            if !self.mapped.remove(&address) {
                return false;
            }
            self.unmaps.push(address);
            true
        }
    }

    fn area(pages: u64) -> Area {
        Area {
            start: START,
            end: START + pages * PAGE_SIZE,
            next: START,
            memory: pages * PAGE_SIZE,
        }
    }

    #[test]
    fn rounds_sizes_and_continues_behind_the_last_mapping() {
        let mut tables = Fake::new();
        let mut area = area(5);
        assert_eq!(map(&mut tables, &mut area, PAGE_SIZE + 1), START as i64);
        assert!(tables.mapped.contains(&START));
        assert!(tables.mapped.contains(&(START + PAGE_SIZE)));
        assert_eq!(area.next, START + 2 * PAGE_SIZE);

        assert_eq!(map(&mut tables, &mut area, PAGE_SIZE), (START + 2 * PAGE_SIZE) as i64);
        assert_eq!(area.next, START + 3 * PAGE_SIZE);
    }

    #[test]
    fn wraps_to_freed_space_when_the_end_is_reached() {
        let mut tables = Fake::new();
        let mut area = area(6);
        assert_eq!(map(&mut tables, &mut area, 4 * PAGE_SIZE), START as i64);
        assert_eq!(unmap(&mut tables, &area, START, 3 * PAGE_SIZE), 0);

        assert_eq!(map(&mut tables, &mut area, 3 * PAGE_SIZE), START as i64);
        assert_eq!(area.next, START + 3 * PAGE_SIZE);
    }

    #[test]
    fn skips_occupied_pages_and_finds_an_exact_size_range() {
        let mut tables = Fake::new();
        tables.foreign.insert(START + PAGE_SIZE);
        let mut area = area(4);

        assert_eq!(map(&mut tables, &mut area, 2 * PAGE_SIZE), (START + 2 * PAGE_SIZE) as i64);
        assert!(tables.mapped.contains(&(START + 2 * PAGE_SIZE)));
        assert!(tables.mapped.contains(&(START + 3 * PAGE_SIZE)));
        assert!(!tables.mapped.contains(&(START + PAGE_SIZE)));
    }

    #[test]
    fn failed_mapping_rolls_back_and_preserves_next() {
        let mut tables = Fake::new();
        tables.limit = Some(1);
        let mut area = area(4);
        area.next = START + PAGE_SIZE;

        assert_eq!(map(&mut tables, &mut area, 2 * PAGE_SIZE), NO_MEMORY);
        assert!(tables.mapped.is_empty());
        assert_eq!(area.next, START + PAGE_SIZE);
        assert_eq!(tables.unmaps.as_slice(), &[START + PAGE_SIZE]);
    }

    #[test]
    fn more_than_all_memory_is_refused_without_a_search() {
        let mut tables = Fake::new();
        tables.foreign.insert(START);
        let mut area = Area { end: 1 << 47, ..area(3) };
        assert_eq!(map(&mut tables, &mut area, 1 << 46), NO_MEMORY);
        assert_eq!(map(&mut tables, &mut area, 3 * PAGE_SIZE), (START + PAGE_SIZE) as i64);
    }

    #[test]
    fn rejects_invalid_sizes_and_unmap_addresses() {
        let mut tables = Fake::new();
        let mut area = area(4);
        assert_eq!(map(&mut tables, &mut area, 0), INVALID);
        assert_eq!(map(&mut tables, &mut area, u64::MAX), INVALID);
        assert_eq!(map(&mut tables, &mut area, 4 * PAGE_SIZE + 1), ADDRESS_SPACE_FULL);

        assert_eq!(unmap(&mut tables, &area, START - PAGE_SIZE, PAGE_SIZE), INVALID);
        assert_eq!(unmap(&mut tables, &area, area.end, PAGE_SIZE), INVALID);
        assert_eq!(unmap(&mut tables, &area, START + 1, PAGE_SIZE), INVALID);
        assert_eq!(unmap(&mut tables, &area, START, 0), INVALID);
        assert_eq!(unmap(&mut tables, &area, START, u64::MAX), INVALID);
        assert_eq!(unmap(&mut tables, &area, area.end - PAGE_SIZE, 2 * PAGE_SIZE), INVALID);
        assert_eq!(unmap(&mut tables, &area, START, PAGE_SIZE), NOT_MAPPED);
    }

    #[test]
    fn unmapping_a_range_with_a_hole_changes_nothing() {
        let mut tables = Fake::new();
        let mut area = area(4);
        assert_eq!(map(&mut tables, &mut area, 3 * PAGE_SIZE), START as i64);
        tables.mapped.remove(&(START + PAGE_SIZE));
        let before = tables.mapped.clone();
        tables.unmaps.clear();

        assert_eq!(unmap(&mut tables, &area, START, 3 * PAGE_SIZE), NOT_MAPPED);
        assert_eq!(tables.mapped, before);
        assert!(tables.unmaps.is_empty());
    }

    #[test]
    fn unmaps_from_the_last_page_to_the_first() {
        let mut tables = Fake::new();
        let mut area = area(4);
        assert_eq!(map(&mut tables, &mut area, 3 * PAGE_SIZE), START as i64);
        tables.unmaps.clear();

        assert_eq!(unmap(&mut tables, &area, START, 3 * PAGE_SIZE), 0);
        assert_eq!(
            tables.unmaps.as_slice(),
            &[START + 2 * PAGE_SIZE, START + PAGE_SIZE, START]
        );
    }

    #[test]
    fn whole_area_mapping_works_once_then_reports_full() {
        let mut tables = Fake::new();
        let mut area = area(3);
        assert_eq!(map(&mut tables, &mut area, 3 * PAGE_SIZE), START as i64);
        assert_eq!(area.next, area.end);
        assert_eq!(map(&mut tables, &mut area, PAGE_SIZE), ADDRESS_SPACE_FULL);
        assert_eq!(tables.mapped.len(), 3);
    }
}
