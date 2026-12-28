//! The four levels of page tables of one program, in memory behind [`Pages`], so
//! that host tests can check them with fake memory.
//!
//! Tables made here carry [`page_table::DYNAMIC_TABLE`]. Only these are changed
//! and freed; other entries belong to the kernel.

use mantos_core::extra_memory::{Area, PageTables};
use mantos_core::process::Process;

use super::page_table::{
    self, guard_entry, is_dynamic_table, is_user_table, user_entry, ADDRESS_MASK, PRESENT,
    RESERVED_PAGE, TABLE_FLAGS,
};
use super::range;

const ENTRIES: usize = 512;

/// Memory for the pages and page tables of programs.
pub trait Pages {
    /// Returns a page of zeros.
    fn allocate(&mut self) -> Option<u64>;
    fn free(&mut self, page: u64);
    /// `None` if the table cannot be accessed.
    fn read(&self, table: u64, index: usize) -> Option<u64>;
    fn write(&mut self, table: u64, index: usize, entry: u64) -> bool;
    /// Makes the processor forget what it knows about this address.
    fn forget(&mut self, address: u64);
    /// Lets waiting interrupts happen.
    fn pause(&mut self) {}
    /// The bytes that all programs share.
    fn memory(&self) -> u64;
}

fn indices(address: u64) -> [usize; 4] {
    [39, 30, 21, 12].map(|shift| ((address >> shift) & 0x1ff) as usize)
}

/// The way from the first table towards the entry of an address.
struct Walk {
    /// The first table and the ones below it that were entered.
    tables: [u64; 4],
    /// The number of entered entries; 3 if the page table was reached.
    depth: usize,
    /// The entry that was not entered, or `None` if it could not be read.
    refused: Option<u64>,
}

/// The only walk down the tables. It enters the entries that `enter` accepts.
#[inline]
fn walk<P: Pages>(pages: &P, root: u64, address: u64, enter: impl Fn(u64) -> bool) -> Walk {
    let index = indices(address);
    let mut walk = Walk { tables: [root, 0, 0, 0], depth: 0, refused: None };
    for level in 0..3 {
        let Some(entry) = pages.read(walk.tables[level], index[level]) else { break };
        if !enter(entry) {
            walk.refused = Some(entry);
            break;
        }
        walk.tables[level + 1] = entry & ADDRESS_MASK;
        walk.depth = level + 1;
    }
    walk
}

/// The page table of an address and the entry in it.
#[inline]
fn leaf<P: Pages>(
    pages: &P,
    root: u64,
    address: u64,
    enter: impl Fn(u64) -> bool,
) -> Option<(u64, u64)> {
    let walk = walk(pages, root, address, enter);
    if walk.depth != 3 {
        return None;
    }
    let table = walk.tables[3];
    pages.read(table, indices(address)[3]).map(|entry| (table, entry))
}

/// The page of memory that the program sees at this address.
pub fn loaded_physical<P: Pages>(pages: &P, root: u64, address: u64) -> Option<u64> {
    let (_, entry) = leaf(pages, root, address, is_user_table)?;
    user_entry(entry).then_some(entry & ADDRESS_MASK)
}

/// Like [`loaded_physical`], but only in the ranges of programs, and if `write`
/// only for memory that the program can write.
pub fn physical_address<P: Pages>(pages: &P, root: u64, address: u64, write: bool) -> Option<u64> {
    if !range::valid_interval(address, 1) {
        return None;
    }
    let (_, entry) = leaf(pages, root, address, is_user_table)?;
    (user_entry(entry) && (!write || entry & page_table::WRITE != 0))
        .then_some(entry & ADDRESS_MASK)
}

/// The first table of a new program: the kernel as in `kernel_pml4` and
/// `kernel_pd`, and nothing in the ranges of programs. Its three tables are
/// counted in `process`.
pub fn new_directory<P: Pages>(
    pages: &mut P,
    kernel_pml4: u64,
    kernel_pd: u64,
    process: *mut Process,
) -> Option<u64> {
    let root = pages.allocate()?;
    let Some(pdpt) = pages.allocate() else {
        pages.free(root);
        return None;
    };
    let Some(pd) = pages.allocate() else {
        pages.free(root);
        pages.free(pdpt);
        return None;
    };
    if !fill_directory(pages, [root, pdpt, pd], kernel_pml4, kernel_pd) {
        pages.free(root);
        pages.free(pdpt);
        pages.free(pd);
        return None;
    }
    unsafe { (*process).page_table_pages += 3 };
    Some(root)
}

fn fill_directory<P: Pages>(
    pages: &mut P,
    [root, pdpt, pd]: [u64; 3],
    kernel_pml4: u64,
    kernel_pd: u64,
) -> bool {
    if !pages.write(pdpt, 0, pd | TABLE_FLAGS) || !pages.write(root, 0, pdpt | TABLE_FLAGS) {
        return false;
    }
    for index in 0..ENTRIES {
        let address = index as u64 * (1 << 21);
        let end = address + (1 << 21);
        let overlaps = |start: u64, stop: u64| address < stop && end > start;
        let process_range = overlaps(range::IMAGE_START, range::IMAGE_END)
            || overlaps(range::STACK_START, range::STACK_END)
            || overlaps(range::LARGE_IMAGE_START, range::LARGE_IMAGE_END)
            || overlaps(range::LARGE_STACK_START, range::CONTEXT_END);
        let entry = if process_range { 0 } else { pages.read(kernel_pd, index).unwrap_or(0) };
        if !pages.write(pd, index, entry) {
            return false;
        }
    }
    for index in 256..ENTRIES {
        let Some(entry) = pages.read(kernel_pml4, index) else { return false };
        if !pages.write(root, index, entry) {
            return false;
        }
    }
    true
}

fn free_table<P: Pages>(pages: &mut P, table: u64, level: usize) {
    for index in 0..ENTRIES {
        let Some(entry) = pages.read(table, index) else { continue };
        if entry & PRESENT == 0 {
            continue;
        }
        if level == 3 {
            if (entry & page_table::USER != 0 || guard_entry(entry))
                && entry & page_table::SHARED_PAGE == 0
            {
                pages.free(entry & ADDRESS_MASK);
            }
        } else if is_dynamic_table(entry) {
            free_table(pages, entry & ADDRESS_MASK, level + 1);
        }
    }
    pages.free(table);
}

/// Frees all memory of the program except the first table. It must not run any
/// more.
// Its tables are not in CR3, and loading CR3 empties the processor's caches (no PCID
// is used). So the processor cannot use them, and they may be freed in any order.
pub fn release<P: Pages>(pages: &mut P, root: u64) {
    for index in 0..256 {
        if let Some(entry) = pages.read(root, index) {
            if is_dynamic_table(entry) {
                let _ = pages.write(root, index, 0);
                free_table(pages, entry & ADDRESS_MASK, 1);
                pages.forget(index as u64 * (1u64 << 39));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PageState {
    Free,
    Reserved,
    Mapped,
    Occupied,
}

/// The tables of one program. Changes are counted in its record, `process`.
pub struct AddressSpace<P> {
    pub pages: P,
    pub root: u64,
    pub process: *mut Process,
}

impl<P: Pages> AddressSpace<P> {
    fn state(&self, address: u64) -> PageState {
        let walk = walk(&self.pages, self.root, address, is_dynamic_table);
        if walk.depth != 3 {
            // Do not adopt an unfamiliar table into the dynamically owned hierarchy.
            return match walk.refused {
                Some(entry) if entry & PRESENT == 0 => PageState::Free,
                _ => PageState::Occupied,
            };
        }
        match self.pages.read(walk.tables[3], indices(address)[3]) {
            Some(entry) if entry == RESERVED_PAGE => PageState::Reserved,
            Some(entry) if entry & PRESENT == 0 => PageState::Free,
            Some(entry) if user_entry(entry) => PageState::Mapped,
            _ => PageState::Occupied,
        }
    }

    /// The page table and entry of a page in tables made here.
    fn own_leaf(&self, address: u64) -> Option<(u64, u64)> {
        leaf(&self.pages, self.root, address, is_dynamic_table)
    }

    fn ensure_table(&mut self, parent: u64, index: usize) -> Option<u64> {
        let entry = self.pages.read(parent, index).unwrap_or(0);
        if entry & PRESENT != 0 {
            return is_dynamic_table(entry).then_some(entry & ADDRESS_MASK);
        }
        let table = self.pages.allocate()?;
        if !self.pages.write(parent, index, table | TABLE_FLAGS) {
            self.pages.free(table);
            return None;
        }
        unsafe { (*self.process).page_table_pages += 1 };
        Some(table)
    }

    fn table_is_empty(&self, table: u64) -> bool {
        (0..ENTRIES).all(|index| self.pages.read(table, index) == Some(0))
    }

    fn prune_empty_tables(&mut self, address: u64) {
        let index = indices(address);
        let walk = walk(&self.pages, self.root, address, is_dynamic_table);
        for level in (0..walk.depth).rev() {
            let table = walk.tables[level + 1];
            if !self.table_is_empty(table)
                || !self.pages.write(walk.tables[level], index[level], 0)
            {
                break;
            }
            // The processor may use the table until it forgets it, and `free` writes into it.
            self.pages.forget(address);
            self.pages.free(table);
            unsafe { (*self.process).page_table_pages -= 1 };
        }
    }

    /// Maps a page at a free address. Changes nothing and returns false if it
    /// cannot. The page stays the caller's to count.
    pub fn map_page(&mut self, address: u64, page: u64, flags: u64) -> bool {
        if !matches!(self.state(address), PageState::Free | PageState::Reserved) {
            return false;
        }
        let index = indices(address);
        let mapped = (|| {
            let mut table = self.root;
            for level in 0..3 {
                table = self.ensure_table(table, index[level])?;
            }
            self.pages.write(table, index[3], page | flags).then_some(())
        })();
        if mapped.is_none() {
            self.prune_empty_tables(address);
            return false;
        }
        self.pages.forget(address);
        true
    }

    /// Maps a new page of zeros. Changes nothing and returns false if it cannot.
    /// The caller counts the page.
    pub fn map_new(&mut self, address: u64, flags: u64) -> bool {
        let Some(page) = self.pages.allocate() else { return false };
        if !self.map_page(address, page, flags) {
            self.pages.free(page);
            return false;
        }
        true
    }

    fn reserve_page(&mut self, address: u64) -> bool {
        self.state(address) == PageState::Free && self.map_page(address, 0, RESERVED_PAGE)
    }

    fn unreserve_page(&mut self, address: u64) -> bool {
        let Some((table, entry)) = self.own_leaf(address) else { return false };
        if entry != RESERVED_PAGE
            || !self.pages.write(table, indices(address)[3], 0)
        {
            return false;
        }
        self.pages.forget(address);
        self.prune_empty_tables(address);
        true
    }

    /// Removes a page. A shared page stays in memory; another one is freed.
    fn remove(&mut self, address: u64, shared: bool) -> bool {
        let Some((table, entry)) = self.own_leaf(address) else { return false };
        let allowed = if shared {
            entry & page_table::USER != 0
        } else {
            user_entry(entry) || guard_entry(entry)
        };
        if entry & PRESENT == 0 || !allowed || (entry & page_table::SHARED_PAGE != 0) != shared {
            return false;
        }
        if !self.pages.write(table, indices(address)[3], 0) {
            return false;
        }
        self.pages.forget(address);
        if !shared {
            self.pages.free(entry & ADDRESS_MASK);
        }
        self.prune_empty_tables(address);
        true
    }
}

impl<P: Pages> PageTables for AddressSpace<P> {
    fn record(&mut self) -> *mut Process {
        self.process
    }

    fn area(&mut self) -> Area {
        Area {
            start: range::ANON_START,
            end: range::USER_CANONICAL_END,
            next: unsafe { (*self.process).extra_next },
            memory: self.pages.memory(),
        }
    }

    fn is_free(&mut self, address: u64) -> bool {
        self.state(address) == PageState::Free
    }

    fn is_mapped(&mut self, address: u64) -> bool {
        self.own_leaf(address)
            .is_some_and(|(_, entry)| user_entry(entry) || guard_entry(entry))
    }

    fn map(&mut self, address: u64, writable: bool, executable: bool) -> bool {
        self.map_new(address, page_table::user_page(writable, executable))
    }

    fn unmap(&mut self, address: u64) -> bool {
        self.remove(address, false)
    }

    fn share(&mut self, address: u64, page: u64, writable: bool) -> bool {
        if self.is_reserved(address) {
            return false;
        }
        let flags = page_table::user_page(writable, false) | page_table::SHARED_PAGE;
        self.map_page(address, page, flags)
    }

    fn unshare(&mut self, address: u64) -> bool {
        self.remove(address, true)
    }

    fn guard(&mut self, address: u64) -> bool {
        let Some((table, entry)) = self.own_leaf(address) else { return false };
        if entry & PRESENT == 0
            || entry & page_table::SHARED_PAGE != 0
            || (!user_entry(entry) && !guard_entry(entry))
        {
            return false;
        }
        if guard_entry(entry) {
            return true;
        }
        let closed = (entry & !page_table::USER) | page_table::GUARD_PAGE;
        if !self.pages.write(table, indices(address)[3], closed) {
            return false;
        }
        self.pages.forget(address);
        true
    }

    fn is_guarded(&mut self, address: u64) -> bool {
        self.own_leaf(address).is_some_and(|(_, entry)| guard_entry(entry))
    }

    fn is_shared(&mut self, address: u64) -> bool {
        self.own_leaf(address)
            .is_some_and(|(_, entry)| entry & page_table::SHARED_PAGE != 0)
    }

    fn reserve(&mut self, address: u64) -> bool {
        self.reserve_page(address)
    }

    fn unreserve(&mut self, address: u64) -> bool {
        self.unreserve_page(address)
    }

    fn is_reserved(&mut self, address: u64) -> bool {
        self.own_leaf(address).is_some_and(|(_, entry)| entry == RESERVED_PAGE)
    }

    fn may_access(&mut self, address: u64, write: bool) -> bool {
        physical_address(&self.pages, self.root, address, write).is_some()
    }

    fn is_stack(&mut self, address: u64) -> bool {
        range::stack_page_allowed(address)
    }

    fn has_stack_page(&mut self, address: u64) -> bool {
        loaded_physical(&self.pages, self.root, address).is_some()
    }

    fn pause(&mut self) {
        self.pages.pause();
    }
}

#[cfg(test)]
mod tests;
