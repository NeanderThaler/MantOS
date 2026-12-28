extern crate std;

use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

use mantos_core::extra_memory::{self, Area, Stack, NO_MEMORY};
use mantos_core::pages::PAGE_SIZE;

use super::super::page_table::{user_page, DYNAMIC_TABLE, LARGE_PAGE, PRESENT_USER, USER};
use super::*;

const KERNEL_PML4: u64 = 0x1000;
const KERNEL_PD: u64 = 0x2000;
const ANON: u64 = range::ANON_START;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Write(u64, usize, u64),
    Forget(u64),
    Free(u64),
}

/// Pages from 16 MiB on, as many as the test allows.
struct Fake {
    limit: usize,
    next: u64,
    pages: BTreeMap<u64, Box<[u64; ENTRIES]>>,
    kernel: BTreeSet<u64>,
    events: Vec<Event>,
}

impl Fake {
    /// `limit` counts only the pages of the program.
    fn new(limit: usize) -> Self {
        let mut pml4 = Box::new([0; ENTRIES]);
        pml4[256] = 0x3000 | 3;
        let mut pd = Box::new([0; ENTRIES]);
        // The kernel, and something where the image of a program goes.
        pd[0] = 0x83;
        pd[2] = 0x83;
        Self {
            limit,
            next: 0x100_0000,
            pages: BTreeMap::from([(KERNEL_PML4, pml4), (KERNEL_PD, pd)]),
            kernel: BTreeSet::from([KERNEL_PML4, KERNEL_PD]),
            events: Vec::new(),
        }
    }

    fn used(&self) -> usize {
        self.pages.len() - self.kernel.len()
    }
}

impl Pages for Fake {
    fn allocate(&mut self) -> Option<u64> {
        if self.used() >= self.limit {
            return None;
        }
        self.next += PAGE_SIZE;
        self.pages.insert(self.next, Box::new([0; ENTRIES]));
        Some(self.next)
    }

    fn free(&mut self, page: u64) {
        assert!(!self.kernel.contains(&page), "{page:#x} belongs to the kernel");
        assert!(self.pages.remove(&page).is_some(), "{page:#x} is not in use");
        self.events.push(Event::Free(page));
    }

    fn read(&self, table: u64, index: usize) -> Option<u64> {
        self.pages.get(&table).map(|page| page[index])
    }

    fn write(&mut self, table: u64, index: usize, entry: u64) -> bool {
        self.events.push(Event::Write(table, index, entry));
        self.pages.get_mut(&table).map(|page| page[index] = entry).is_some()
    }

    fn forget(&mut self, address: u64) {
        self.events.push(Event::Forget(address));
    }

    fn memory(&self) -> u64 {
        1 << 30
    }
}

fn space(limit: usize) -> AddressSpace<Fake> {
    let mut pages = Fake::new(limit);
    let process = Box::leak(Box::new(Process::EMPTY));
    let root = new_directory(&mut pages, KERNEL_PML4, KERNEL_PD, process).unwrap();
    AddressSpace { pages, root, process }
}

fn counts(space: &AddressSpace<Fake>) -> (u64, u32) {
    unsafe { ((*space.process).extra_pages, (*space.process).page_table_pages) }
}

fn area(pages: u64) -> Area {
    Area { start: ANON, end: ANON + pages * PAGE_SIZE, next: ANON, memory: pages * PAGE_SIZE }
}

/// One page of extra memory, mapped or removed with its count.
fn map(space: &mut AddressSpace<Fake>, address: u64) -> bool {
    let mut area = Area { start: address, end: address + PAGE_SIZE, next: address, ..area(1) };
    extra_memory::map(space, &mut area, PAGE_SIZE) == address as i64
}

fn unmap(space: &mut AddressSpace<Fake>, address: u64) -> bool {
    extra_memory::unmap(space, &area(1 << 20), address, PAGE_SIZE) == 0
}

fn release_all(space: &mut AddressSpace<Fake>) {
    release(&mut space.pages, space.root);
    space.pages.free(space.root);
    assert_eq!(space.pages.used(), 0);
}

#[test]
fn a_new_directory_has_the_kernel_but_nothing_of_a_program() {
    let mut space = space(3);
    assert_eq!(counts(&space), (0, 3));
    assert_eq!(space.pages.read(space.root, 256), Some(0x3000 | 3));
    assert_eq!(space.state(0), PageState::Occupied);
    assert_eq!(space.state(range::IMAGE_START), PageState::Free);
    assert_eq!(space.state(ANON), PageState::Free);
    release_all(&mut space);
}

#[test]
fn a_directory_without_enough_memory_leaves_nothing() {
    for limit in 0..3 {
        let mut pages = Fake::new(limit);
        let mut process = Process::EMPTY;
        assert_eq!(new_directory(&mut pages, KERNEL_PML4, KERNEL_PD, &mut process), None);
        assert_eq!((pages.used(), process.page_table_pages), (0, 0));
    }
    // Kernel tables which cannot be read.
    let mut pages = Fake::new(3);
    let mut process = Process::EMPTY;
    assert_eq!(new_directory(&mut pages, 0x9000, KERNEL_PD, &mut process), None);
    assert_eq!((pages.used(), process.page_table_pages), (0, 0));
}

#[test]
fn mapped_pages_and_empty_tables_are_free_again() {
    let mut space = space(99);
    assert!(map(&mut space, ANON));
    assert!(map(&mut space, ANON + PAGE_SIZE));
    // Three tables and two pages.
    assert_eq!(counts(&space), (2, 6));
    assert_eq!(space.pages.used(), 8);
    assert!(!map(&mut space, ANON), "it is there already");
    assert!(space.is_mapped(ANON) && !space.is_free(ANON));
    let page = loaded_physical(&space.pages, space.root, ANON).unwrap();
    assert_eq!(physical_address(&space.pages, space.root, ANON, true), Some(page));

    assert!(unmap(&mut space, ANON));
    assert!(!unmap(&mut space, ANON));
    assert_eq!(counts(&space), (1, 6));
    assert!(unmap(&mut space, ANON + PAGE_SIZE));
    assert_eq!(counts(&space), (0, 3));
    assert_eq!(space.pages.used(), 3);
    assert!(space.is_free(ANON));
    release_all(&mut space);
}

#[test]
fn an_entry_is_removed_and_forgotten_before_its_memory_is_free() {
    let mut space = space(99);
    assert!(map(&mut space, ANON));
    let index = indices(ANON);
    let tables = walk(&space.pages, space.root, ANON, is_dynamic_table).tables;
    let page = loaded_physical(&space.pages, space.root, ANON).unwrap();
    space.pages.events.clear();
    assert!(unmap(&mut space, ANON));
    // The page, then the three tables from the lowest up.
    let freed = [page, tables[3], tables[2], tables[1]];
    let expected: Vec<Event> = (0..4)
        .rev()
        .zip(freed)
        .flat_map(|(level, memory)| {
            let removed = Event::Write(tables[level], index[level], 0);
            [removed, Event::Forget(ANON), Event::Free(memory)]
        })
        .collect();
    assert_eq!(space.pages.events, expected);
    release_all(&mut space);
}

#[test]
fn read_only_pages_cannot_be_written() {
    let mut space = space(99);
    assert!(space.map_new(range::IMAGE_START, user_page(false, true)));
    let page = loaded_physical(&space.pages, space.root, range::IMAGE_START);
    assert!(page.is_some());
    let root = space.root;
    assert_eq!(physical_address(&space.pages, root, range::IMAGE_START, false), page);
    assert_eq!(physical_address(&space.pages, root, range::IMAGE_START, true), None);
    // Outside the ranges of programs, also for a mapped kernel entry.
    assert_eq!(physical_address(&space.pages, root, 0, false), None);
    assert_eq!(loaded_physical(&space.pages, root, 0), None);
    release_all(&mut space);
}

#[test]
fn shared_pages_are_not_freed_or_counted() {
    let mut space = space(99);
    let shared = 0x7000_0000;
    let flags = user_page(true, false) | page_table::SHARED_PAGE;
    assert!(space.map_page(ANON, shared, flags));
    assert_eq!(counts(&space), (0, 6));
    assert!(!space.map_page(ANON, shared, flags));
    assert!(!unmap(&mut space, ANON));
    assert!(!space.guard(ANON));
    assert!(map(&mut space, ANON + PAGE_SIZE));
    assert!(!space.unshare(ANON + PAGE_SIZE));
    assert!(space.unshare(ANON));
    assert!(!space.unshare(ANON));
    assert!(space.map_page(ANON, shared, flags));
    // The fake would refuse to free the shared page.
    release_all(&mut space);
    assert!(!space.pages.events.contains(&Event::Free(shared)));
}

#[test]
fn guarded_pages_stay_until_they_are_removed() {
    let mut space = space(99);
    assert!(map(&mut space, ANON));
    assert!(map(&mut space, ANON + PAGE_SIZE));
    assert!(!space.guard(ANON + 2 * PAGE_SIZE));
    space.pages.events.clear();
    assert!(space.guard(ANON));
    assert!(space.guard(ANON));
    assert!(matches!(space.pages.events[..], [Event::Write(..), Event::Forget(ANON)]));
    assert!(space.is_guarded(ANON) && !space.is_guarded(ANON + PAGE_SIZE));
    assert!(space.is_mapped(ANON) && !space.is_free(ANON));
    assert_eq!(loaded_physical(&space.pages, space.root, ANON), None);
    assert_eq!(physical_address(&space.pages, space.root, ANON, false), None);
    assert_eq!(counts(&space).0, 2);
    assert!(unmap(&mut space, ANON));
    assert!(space.guard(ANON + PAGE_SIZE));
    release_all(&mut space);
}

#[test]
fn a_stack_grows_down_to_its_guard_page() {
    let mut space = space(99);
    let top = range::STACK_END;
    assert!(space.map_new(top - PAGE_SIZE, user_page(true, false)));
    assert!(extra_memory::grow_stack(&mut space, top - 1) == Stack::There, "it is there already");
    assert_eq!(counts(&space).0, 0);
    assert_eq!(extra_memory::grow_stack(&mut space, top - 3 * PAGE_SIZE - 1), Stack::Grown);
    assert_eq!(extra_memory::grow_stack(&mut space, range::STACK_START + PAGE_SIZE), Stack::Grown);
    assert_eq!(extra_memory::grow_stack(&mut space, range::LARGE_STACK_END - 1), Stack::Grown);
    assert_eq!(counts(&space).0, 3);
    for outside in [range::STACK_START, range::STACK_START + 0xfff, top, 0, u64::MAX] {
        assert_eq!(extra_memory::grow_stack(&mut space, outside), Stack::Refused, "{outside:#x}");
    }
    space.pages.limit = space.pages.used();
    assert_eq!(
        extra_memory::grow_stack(&mut space, range::STACK_START + 2 * PAGE_SIZE),
        Stack::Refused
    );
    assert_eq!(counts(&space).0, 3);
    release_all(&mut space);
}

#[test]
fn a_registered_stack_preserves_its_guard_and_cleans_reserved_pages() {
    let mut space = space(99);
    let area = area(10);
    assert!(extra_memory::map_at(&mut space, &area, ANON));
    assert!(extra_memory::map_at(&mut space, &area, ANON + PAGE_SIZE));
    assert!(extra_memory::map_at(&mut space, &area, ANON + 2 * PAGE_SIZE));
    assert!(space.guard(ANON + PAGE_SIZE));
    let bottom = ANON;
    let top = ANON + 6 * PAGE_SIZE;
    assert!(extra_memory::map_at(&mut space, &area, top - PAGE_SIZE));
    assert!(extra_memory::reserve(
        &mut space,
        &area,
        ANON + 3 * PAGE_SIZE,
        2 * PAGE_SIZE,
    ));
    assert_eq!(
        extra_memory::grow_stack_in_range(
            &mut space,
            ANON + 3 * PAGE_SIZE + 1,
            bottom,
            top,
        ),
        Stack::Grown
    );
    assert!(space.is_guarded(ANON + PAGE_SIZE));
    assert_eq!(
        extra_memory::grow_stack_in_range(&mut space, ANON + PAGE_SIZE, bottom, top),
        Stack::Refused
    );
    assert_eq!(
        extra_memory::grow_stack_in_range(&mut space, top, bottom, top),
        Stack::Refused
    );
    assert_eq!(extra_memory::unmap(&mut space, &area, ANON, 6 * PAGE_SIZE), 0);
    assert_eq!(counts(&space).0, 0);
    release_all(&mut space);
}

#[test]
fn a_mapping_without_enough_memory_leaves_nothing() {
    // The first page needs three tables and itself.
    for limit in 3..7 {
        let mut space = space(limit);
        assert!(!map(&mut space, ANON), "limit {limit}");
        assert_eq!((space.pages.used(), counts(&space)), (3, (0, 3)));
        assert!(space.is_free(ANON));
    }
    // The image shares its upper tables with the kernel, which must stay.
    let mut space = space(3);
    assert!(!space.map_new(range::IMAGE_START, user_page(true, false)));
    assert_eq!((space.pages.used(), counts(&space)), (3, (0, 3)));
}

#[test]
fn a_long_operation_without_enough_memory_is_undone() {
    // 1,024 pages need a second page table after 512 pages.
    for limit in [3 + 3 + 100, 3 + 3 + 512, 3 + 3 + 513] {
        let mut space = space(limit);
        let mut area = area(1024);
        let result = extra_memory::map(&mut space, &mut area, 1024 * PAGE_SIZE);
        assert_eq!(result, NO_MEMORY, "limit {limit}");
        assert_eq!((space.pages.used(), counts(&space)), (3, (0, 3)));
        assert_eq!(area.next, ANON);
        release_all(&mut space);
    }
}

#[test]
fn a_released_space_owns_nothing() {
    let mut space = space(999);
    for address in [range::IMAGE_START, range::LARGE_IMAGE_START, range::CONTEXT_START] {
        assert!(space.map_new(address, user_page(true, false)));
    }
    let mut area = area(1024);
    assert_eq!(extra_memory::map(&mut space, &mut area, 600 * PAGE_SIZE), ANON as i64);
    assert!(map(&mut space, range::USER_CANONICAL_END - PAGE_SIZE));
    release_all(&mut space);
}

#[test]
fn only_user_tables_are_entered() {
    let mut space = space(99);
    let address = range::IMAGE_START;
    assert!(space.map_new(address, user_page(true, false)));
    let index = indices(address);
    let path = walk(&space.pages, space.root, address, is_user_table).tables;
    for level in 0..3 {
        let entry = space.pages.read(path[level], index[level]).unwrap();
        for changed in [entry & !1, entry & !2, entry & !USER, entry | LARGE_PAGE] {
            assert!(space.pages.write(path[level], index[level], changed));
            assert_eq!(loaded_physical(&space.pages, space.root, address), None, "{level}");
        }
        // A table that was not made here is neither changed nor taken over.
        assert!(space.pages.write(path[level], index[level], entry & !DYNAMIC_TABLE));
        assert!(loaded_physical(&space.pages, space.root, address).is_some());
        assert_eq!(space.state(address + PAGE_SIZE), PageState::Occupied);
        assert!(!space.is_mapped(address) && !unmap(&mut space, address));
        assert!(space.pages.write(path[level], index[level], entry));
    }
    // Bit 7 of a page is not the mark of a large page.
    let entry = space.pages.read(path[3], index[3]).unwrap();
    assert!(space.pages.write(path[3], index[3], entry | LARGE_PAGE));
    assert!(loaded_physical(&space.pages, space.root, address).is_some());
    assert!(space.pages.write(path[3], index[3], PRESENT_USER & !USER));
    assert_eq!(loaded_physical(&space.pages, space.root, address), None);
    assert_eq!(space.state(address), PageState::Occupied);
}
