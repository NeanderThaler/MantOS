//! Hardware-independent allocation of extra memory in a program's address space,
//! and the other changes to its pages while it runs.
//!
//! [`PageTables::map`] and the other methods change only the tables. The
//! functions here count in [`Process::extra_pages`], page by page.

use crate::pages::PAGE_SIZE;
use crate::process::Process;

pub const INVALID: i64 = -1;
pub const NO_MEMORY: i64 = -2;
pub const ADDRESS_SPACE_FULL: i64 = -3;
pub const NOT_MAPPED: i64 = -4;
pub const NOT_USER: i64 = -5;

/// The page tables of one program, as far as each kernel does it its own way:
/// the format of the entries, cache and translation buffers, and the layout of
/// the addresses. The methods take the address of a page or in a page.
pub trait PageTables {
    /// The record which counts the memory of the program. It stays at its place.
    fn record(&mut self) -> *mut Process;
    /// The range for extra memory of this program.
    fn area(&mut self) -> Area;
    /// Whether nothing is at this page.
    fn is_free(&mut self, address: u64) -> bool;
    /// Whether this page is extra memory of the program.
    fn is_mapped(&mut self, address: u64) -> bool;
    /// Maps a new page of zeros that the program can read, and if said write or
    /// run. Changes nothing and returns false if it cannot.
    fn map(&mut self, address: u64, writable: bool, executable: bool) -> bool;
    /// Removes a mapped page of the program and frees its memory.
    fn unmap(&mut self, address: u64) -> bool;
    /// Maps a page that the program does not own, at a free address.
    fn share(&mut self, address: u64, page: u64, writable: bool) -> bool;
    /// Removes such a mapping without freeing its page.
    fn unshare(&mut self, address: u64) -> bool;
    /// Closes a page to the program without freeing it. Returns false if the
    /// program has no page of its own there.
    fn guard(&mut self, address: u64) -> bool;
    /// Whether this page was closed with [`guard`](Self::guard).
    fn is_guarded(&mut self, address: u64) -> bool;
    /// Whether this page belongs to another program.
    fn is_shared(&mut self, address: u64) -> bool;
    /// Reserves a free page for a later stack growth without mapping it.
    fn reserve(&mut self, address: u64) -> bool;
    /// Returns a reserved page to the free list.
    fn unreserve(&mut self, address: u64) -> bool;
    /// Whether this page is reserved but not mapped.
    fn is_reserved(&mut self, address: u64) -> bool;
    /// Whether the program may read, or also write, this page.
    fn may_access(&mut self, address: u64, write: bool) -> bool;
    /// Whether the program may get stack at this fixed stack address.
    fn is_stack(&mut self, address: u64) -> bool;
    /// Whether there is a page of stack at this address already.
    fn has_stack_page(&mut self, address: u64) -> bool;
    /// Lets waiting interrupts happen. Called between two pages of a long
    /// operation, where the program can also be stopped for good.
    fn pause(&mut self) {}
}

fn count<T: PageTables>(tables: &mut T, change: impl FnOnce(u64) -> u64) {
    let record = tables.record();
    // Safety: the record stays at its place while its tables are used.
    unsafe { (*record).extra_pages = change((*record).extra_pages) };
}

/// Maps a page of extra memory which the program can write, and counts it.
fn add_page(tables: &mut impl PageTables, address: u64) -> bool {
    let added = tables.map(address, true, false);
    if added {
        count(tables, |pages| pages + 1);
    }
    added
}

/// Removes a page of extra memory and no longer counts it.
fn remove_page(tables: &mut impl PageTables, address: u64) -> bool {
    let removed = tables.unmap(address);
    if removed {
        count(tables, |pages| pages - 1);
    }
    removed
}

/// What [`grow_stack`] did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stack {
    /// A page was added and counted.
    Grown,
    /// There is a page already.
    There,
    /// No stack may be there, or there is no memory.
    Refused,
}

/// Adds the page of stack at this address. It counts as extra memory.
pub fn grow_stack(tables: &mut impl PageTables, address: u64) -> Stack {
    grow_stack_in_range(tables, address, 0, 0)
}

/// Adds a page in a registered additional-thread stack. Metadata and the guard
/// are below `bottom`; `top` is the exclusive end of the usable stack.
pub fn grow_stack_in_range(
    tables: &mut impl PageTables,
    address: u64,
    bottom: u64,
    top: u64,
) -> Stack {
    let registered = bottom != 0 && top != 0;
    if registered && (address < bottom + 2 * PAGE_SIZE || address >= top) {
        return Stack::Refused;
    }
    if !registered && !tables.is_stack(address) {
        return Stack::Refused;
    }
    if tables.has_stack_page(address) {
        return Stack::There;
    }
    if registered && !tables.is_reserved(address) {
        return Stack::Refused;
    }
    if add_page(tables, address) {
        Stack::Grown
    } else {
        Stack::Refused
    }
}

/// Maps one particular free page of extra memory. The caller keeps the range
/// registered while it is using the page.
pub fn map_at(tables: &mut impl PageTables, area: &Area, address: u64) -> bool {
    if address < area.start
        || address >= area.end
        || address & (PAGE_SIZE - 1) != 0
        || !tables.is_free(address)
    {
        return false;
    }
    add_page(tables, address)
}

/// Reserves a range without allocating its pages. A failed reservation leaves
/// every page free again.
pub fn reserve(tables: &mut impl PageTables, area: &Area, address: u64, length: u64) -> bool {
    if address < area.start
        || address >= area.end
        || address & (PAGE_SIZE - 1) != 0
        || length == 0
        || length & (PAGE_SIZE - 1) != 0
    {
        return false;
    }
    let Some((pages, size)) = pages(length) else { return false };
    let Some(end) = address.checked_add(size) else { return false };
    if end > area.end || pages == 0 {
        return false;
    }
    for offset in 0..pages {
        if !tables.is_free(address + offset * PAGE_SIZE) {
            return false;
        }
    }
    for offset in 0..pages {
        if !tables.reserve(address + offset * PAGE_SIZE) {
            for reserved in (0..offset).rev() {
                let _ = tables.unreserve(address + reserved * PAGE_SIZE);
            }
            return false;
        }
        if offset % BURST == BURST - 1 {
            tables.pause();
        }
    }
    true
}

/// Whether the program may read, or also write, all of this memory.
pub fn may_access(tables: &mut impl PageTables, address: u64, length: usize, write: bool) -> bool {
    let Some(end) = address.checked_add(length as u64) else {
        return false;
    };
    let mut next = address;
    while next < end {
        if !tables.may_access(next, write) {
            return false;
        }
        let Some(page) = (next | (PAGE_SIZE - 1)).checked_add(1) else { break };
        next = page;
    }
    true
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
        if !add_page(tables, start + offset * PAGE_SIZE) {
            for mapped in (0..offset).rev() {
                let _ = remove_page(tables, start + mapped * PAGE_SIZE);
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
        let page = address + offset * PAGE_SIZE;
        if !tables.is_mapped(page) && !tables.is_reserved(page) {
            return NOT_MAPPED;
        }
    }
    for offset in (0..pages).rev() {
        let page = address + offset * PAGE_SIZE;
        let removed = if tables.is_reserved(page) {
            tables.unreserve(page)
        } else {
            remove_page(tables, page)
        };
        if !removed {
            return NOT_MAPPED;
        }
        if offset % BURST == 0 {
            tables.pause();
        }
    }
    0
}

#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod tests {
    extern crate std;

    use super::fake::{Fake, START};
    use super::*;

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
        assert!(tables.mapped.contains_key(&START));
        assert!(tables.mapped.contains_key(&(START + PAGE_SIZE)));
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
        assert!(tables.mapped.contains_key(&(START + 2 * PAGE_SIZE)));
        assert!(tables.mapped.contains_key(&(START + 3 * PAGE_SIZE)));
        assert!(!tables.mapped.contains_key(&(START + PAGE_SIZE)));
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
    fn extra_pages_are_counted_with_each_page() {
        let mut tables = Fake::new();
        let mut area = area(200);
        assert_eq!(map(&mut tables, &mut area, 130 * PAGE_SIZE), START as i64);
        assert_eq!(tables.counted(), 130);
        // The count follows the tables: at each pause of a long call too.
        assert_eq!(tables.pauses.as_slice(), &[(64, 64), (128, 128)]);

        tables.pauses.clear();
        assert_eq!(unmap(&mut tables, &area, START, 130 * PAGE_SIZE), 0);
        assert_eq!(tables.counted(), 0);
        assert_eq!(tables.pauses.as_slice(), &[(128, 128), (64, 64), (0, 0)]);

        // A failed call leaves the count as it was.
        tables.limit = Some(100);
        tables.pauses.clear();
        assert_eq!(map(&mut tables, &mut area, 130 * PAGE_SIZE), NO_MEMORY);
        assert_eq!(tables.counted(), 0);
        assert!(tables.pauses.iter().all(|&(mapped, counted)| mapped as u64 == counted));
    }

    #[test]
    fn a_shared_page_in_a_range_stops_unmapping_and_the_count_stays_right() {
        let mut tables = Fake::new();
        let mut area = area(4);
        assert_eq!(map(&mut tables, &mut area, PAGE_SIZE), START as i64);
        assert!(tables.share(START + PAGE_SIZE, 7, true));
        assert_eq!(map(&mut tables, &mut area, PAGE_SIZE), (START + 2 * PAGE_SIZE) as i64);
        assert_eq!(unmap(&mut tables, &area, START, 3 * PAGE_SIZE), NOT_MAPPED);
        assert_eq!(tables.mapped.len(), 1);
        assert_eq!(tables.counted(), 1);
    }

    #[test]
    fn stack_grows_once_and_only_where_it_may() {
        let mut tables = Fake::new();
        let stack = fake::STACK + PAGE_SIZE;
        assert_eq!(grow_stack(&mut tables, stack + 5), Stack::Grown);
        assert_eq!(grow_stack(&mut tables, stack), Stack::There);
        assert_eq!(grow_stack(&mut tables, fake::STACK), Stack::Refused);
        assert_eq!(grow_stack(&mut tables, START), Stack::Refused);
        tables.limit = Some(1);
        assert_eq!(grow_stack(&mut tables, stack + PAGE_SIZE), Stack::Refused);
        assert_eq!(tables.counted(), 1);
    }

    #[test]
    fn a_registered_stack_grows_only_inside_its_range() {
        let mut tables = Fake::new();
        let area = area(10);
        assert!(map_at(&mut tables, &area, START));
        assert!(map_at(&mut tables, &area, START + PAGE_SIZE));
        assert!(map_at(&mut tables, &area, START + 2 * PAGE_SIZE));
        assert!(tables.guard(START + PAGE_SIZE));
        let bottom = START;
        let top = START + 6 * PAGE_SIZE;
        assert!(map_at(&mut tables, &area, top - PAGE_SIZE));
        assert!(reserve(&mut tables, &area, START + 3 * PAGE_SIZE, 2 * PAGE_SIZE));

        assert_eq!(
            grow_stack_in_range(&mut tables, START + 3 * PAGE_SIZE + 1, bottom, top),
            Stack::Grown
        );
        assert_eq!(
            grow_stack_in_range(&mut tables, START + 3 * PAGE_SIZE, bottom, top),
            Stack::There
        );
        assert!(tables.is_guarded(START + PAGE_SIZE));
        assert_eq!(
            grow_stack_in_range(&mut tables, START + PAGE_SIZE, bottom, top),
            Stack::Refused
        );
        assert_eq!(
            grow_stack_in_range(&mut tables, top, bottom, top),
            Stack::Refused
        );
        assert_eq!(unmap(&mut tables, &area, START, 6 * PAGE_SIZE), 0);
        assert_eq!(tables.counted(), 0);
        assert!(!tables.is_guarded(START + PAGE_SIZE));
    }

    #[test]
    fn a_failed_reservation_leaves_the_whole_range_free() {
        let mut tables = Fake::new();
        let area = area(8);
        tables.foreign.insert(START + 2 * PAGE_SIZE);
        assert!(!reserve(&mut tables, &area, START, 3 * PAGE_SIZE));
        assert!(tables.is_free(START));
        assert!(tables.is_free(START + PAGE_SIZE));
        assert!(!reserve(&mut tables, &area, START, u64::MAX));
        assert!(tables.is_free(START));
    }

    #[test]
    fn access_needs_every_page() {
        let mut tables = Fake::new();
        let mut area = area(4);
        assert_eq!(map(&mut tables, &mut area, 2 * PAGE_SIZE), START as i64);
        assert!(may_access(&mut tables, START + 5, 2 * PAGE_SIZE as usize - 5, true));
        assert!(!may_access(&mut tables, START + 5, 2 * PAGE_SIZE as usize - 4, false));
        assert!(may_access(&mut tables, START - 1, 0, false));
        assert!(!may_access(&mut tables, u64::MAX, 2, false));
        assert!(tables.guard(START + PAGE_SIZE));
        assert!(!may_access(&mut tables, START, PAGE_SIZE as usize + 1, false));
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
