use super::page_table::{self, PageState, ADDRESS_MASK, PRESENT, PRESENT_USER};
use super::{physical, range};
use mantos_core::extra_memory::{self, Area, PageTables, INVALID, NOT_MAPPED, NOT_USER};
use mantos_core::process::Process;
use mantos_core::pages::PAGE_SIZE;
use mantos_core::runtime::{self, ERROR_BUSY};

const ENTRIES: usize = 512;
const DYNAMIC_TABLE: u64 = 1 << 11;
const TABLE_FLAGS: u64 = PRESENT_USER | DYNAMIC_TABLE;

fn indices(address: u64) -> [usize; 4] {
    [
        ((address >> 39) & 0x1ff) as usize,
        ((address >> 30) & 0x1ff) as usize,
        ((address >> 21) & 0x1ff) as usize,
        ((address >> 12) & 0x1ff) as usize,
    ]
}

fn read(table: u64, index: usize) -> Option<u64> {
    physical::read_entry_checked(table, index)
}

fn write(table: u64, index: usize, value: u64) -> bool {
    physical::write_entry_checked(table, index, value)
}

fn user_entry(entry: u64) -> bool {
    entry & PRESENT != 0 && entry & page_table::USER != 0
}

fn guard_entry(entry: u64) -> bool {
    entry & PRESENT != 0
        && entry & page_table::GUARD_PAGE != 0
        && entry & page_table::USER == 0
}

fn invalidate(address: u64) {
    unsafe {
        core::arch::asm!(
            "invlpg [{}]",
            in(reg) address,
            options(nostack, preserves_flags)
        );
    }
}

fn state(page_directory: u64, address: u64) -> PageState {
    let index = indices(address);
    let mut table = page_directory;
    for level in 0..4 {
        let Some(entry) = read(table, index[level]) else {
            return PageState::Occupied;
        };
        if level == 3 {
            if entry & PRESENT == 0 {
                return PageState::Free;
            }
            return if user_entry(entry) {
                PageState::Mapped
            } else {
                PageState::Occupied
            };
        }
        if entry & PRESENT == 0 {
            return PageState::Free;
        }
        // Do not adopt an unfamiliar table into the dynamically owned hierarchy.
        if !is_dynamic_table(entry) {
            return PageState::Occupied;
        }
        table = entry & ADDRESS_MASK;
    }
    PageState::Occupied
}

fn is_dynamic_table(entry: u64) -> bool {
    entry & PRESENT != 0
        && entry & PRESENT_USER == PRESENT_USER
        && entry & page_table::LARGE_PAGE == 0
        && entry & DYNAMIC_TABLE != 0
}

fn ensure_table(parent: u64, index: usize, process: *mut Process) -> Option<u64> {
    let entry = read(parent, index).unwrap_or(0);
    if entry & PRESENT != 0 {
        return is_dynamic_table(entry).then_some(entry & ADDRESS_MASK);
    }
    let table = physical::allocate_page()?;
    if !physical::zero_page(table) {
        physical::free_page(table);
        return None;
    }
    if !write(parent, index, table | TABLE_FLAGS) {
        physical::free_page(table);
        return None;
    }
    unsafe { (*process).page_table_pages += 1 };
    Some(table)
}

fn table_is_empty(table: u64) -> bool {
    (0..ENTRIES).all(|entry| read(table, entry).map_or(false, |value| value & PRESENT == 0))
}

fn prune_empty_tables(page_directory: u64, address: u64, process: *mut Process) {
    let index = indices(address);
    let mut parents = [page_directory, 0, 0];
    let mut children = [0u64; 3];
    let mut depth = 0usize;
    let mut parent = page_directory;
    for level in 0..3 {
        let Some(entry) = read(parent, index[level]) else { break };
        if !is_dynamic_table(entry) {
            break;
        }
        parents[level] = parent;
        children[level] = entry & ADDRESS_MASK;
        depth += 1;
        parent = children[level];
    }

    for level in (0..depth).rev() {
        let table = children[level];
        if !table_is_empty(table) || !write(parents[level], index[level], 0) {
            break;
        }
        physical::free_page(table);
        unsafe { (*process).page_table_pages -= 1 };
        invalidate(address);
    }
}

fn map_physical(
    page_directory: u64,
    address: u64,
    data: u64,
    flags: u64,
    process: *mut Process,
    anonymous: bool,
) -> bool {
    if state(page_directory, address) != PageState::Free {
        return false;
    }
    let index = indices(address);
    let mapped = (|| {
        let pdpt = ensure_table(page_directory, index[0], process)?;
        let pd = ensure_table(pdpt, index[1], process)?;
        let pt = ensure_table(pd, index[2], process)?;
        write(pt, index[3], data | flags).then_some(())
    })();
    if mapped.is_none() {
        prune_empty_tables(page_directory, address, process);
        return false;
    }
    invalidate(address);
    if anonymous {
        unsafe { (*process).extra_pages += 1 };
    }
    true
}

fn map_one(page_directory: u64, address: u64, process: *mut Process) -> bool {
    let Some(data) = physical::allocate_page() else { return false };
    if !physical::zero_page(data) {
        physical::free_page(data);
        return false;
    }
    if !map_physical(
        page_directory,
        address,
        data,
        page_table::user_page(true, false),
        process,
        true,
    ) {
        physical::free_page(data);
        return false;
    }
    true
}

fn anonymous_data_page(page_directory: u64, address: u64) -> Option<u64> {
    let index = indices(address);
    let pml4_entry = read(page_directory, index[0])?;
    if !is_dynamic_table(pml4_entry) {
        return None;
    }
    let pdpt = pml4_entry & ADDRESS_MASK;
    let pdpt_entry = read(pdpt, index[1])?;
    if !is_dynamic_table(pdpt_entry) {
        return None;
    }
    let pd = pdpt_entry & ADDRESS_MASK;
    let pd_entry = read(pd, index[2])?;
    if !is_dynamic_table(pd_entry) {
        return None;
    }
    let entry = read(pd_entry & ADDRESS_MASK, index[3])?;
    (user_entry(entry) || guard_entry(entry)).then_some(entry & ADDRESS_MASK)
}

fn unmap_entry(page_directory: u64, address: u64, process: *mut Process, shared: bool) -> bool {
    let index = indices(address);
    let mut table = page_directory;
    for level in 0..3 {
        let Some(entry) = read(table, index[level]) else { return false };
        if !is_dynamic_table(entry) { return false; }
        table = entry & ADDRESS_MASK;
    }
    let Some(entry) = read(table, index[3]) else { return false };
    let allowed = if shared {
        entry & page_table::USER != 0
    } else {
        user_entry(entry) || guard_entry(entry)
    };
    if entry & PRESENT == 0
        || !allowed
        || (entry & page_table::SHARED_PAGE != 0) != shared
    {
        return false;
    }
    if !write(table, index[3], 0) { return false; }
    invalidate(address);
    if !shared {
        physical::free_page(entry & ADDRESS_MASK);
        unsafe { (*process).extra_pages -= 1 };
    }
    prune_empty_tables(page_directory, address, process);
    true
}

fn unmap_one(page_directory: u64, address: u64, process: *mut Process) -> bool {
    unmap_entry(page_directory, address, process, false)
}

struct Tables {
    page_directory: u64,
    process: *mut Process,
}

impl Tables {
    fn new(process: *mut Process) -> Self {
        Self { page_directory: unsafe { (*process).page_directory }, process }
    }
}

impl PageTables for Tables {
    fn is_free(&mut self, address: u64) -> bool {
        state(self.page_directory, address) == PageState::Free
    }

    fn is_mapped(&mut self, address: u64) -> bool {
        anonymous_data_page(self.page_directory, address).is_some()
    }

    fn map(&mut self, address: u64) -> bool {
        map_one(self.page_directory, address, self.process)
    }

    fn unmap(&mut self, address: u64) -> bool {
        unmap_one(self.page_directory, address, self.process)
    }

    fn pause(&mut self) {
        crate::sched::handle_pending();
    }
}

pub fn loaded_physical(page_directory: u64, address: u64) -> Option<u64> {
    let index = indices(address);
    let mut table = page_directory;
    for level in 0..4 {
        let entry = read(table, index[level])?;
        if level == 3 {
            return user_entry(entry).then_some(entry & ADDRESS_MASK);
        }
        if entry & PRESENT == 0
            || entry & PRESENT_USER != PRESENT_USER
            || entry & page_table::LARGE_PAGE != 0
        {
            return None;
        }
        table = entry & ADDRESS_MASK;
    }
    None
}

pub fn map_loaded(
    page_directory: u64,
    address: u64,
    page: u64,
    flags: u64,
    process: *mut Process,
) -> bool {
    map_physical(page_directory, address, page, flags, process, false)
}

pub fn dynamic_root(page_directory: u64, index: usize) -> bool {
    read(page_directory, index).is_some_and(is_dynamic_table)
}

pub fn new_page_directory(process: *mut Process) -> Option<u64> {
    let root = physical::allocate_page()?;
    if !physical::zero_page(root) {
        physical::free_page(root);
        return None;
    }
    let pdpt = physical::allocate_page();
    let Some(pdpt) = pdpt else {
        physical::free_page(root);
        return None;
    };
    let pd = physical::allocate_page();
    let Some(pd) = pd else {
        physical::free_page(root);
        physical::free_page(pdpt);
        return None;
    };
    if !physical::zero_page(pdpt)
        || !physical::zero_page(pd)
        || !write(pdpt, 0, pd | TABLE_FLAGS)
        || !write(root, 0, pdpt | TABLE_FLAGS)
    {
        physical::free_page(root);
        physical::free_page(pdpt);
        physical::free_page(pd);
        return None;
    }
    for index in 0..ENTRIES {
        let address = index as u64 * (1 << 21);
        let end = address + (1 << 21);
        let overlaps = |start: u64, stop: u64| address < stop && end > start;
        let process_range = overlaps(range::IMAGE_START, range::IMAGE_END)
            || overlaps(range::STACK_START, range::STACK_END)
            || overlaps(range::LARGE_IMAGE_START, range::LARGE_IMAGE_END)
            || overlaps(range::LARGE_STACK_START, range::CONTEXT_END);
        let entry = if process_range { 0 } else { read(0x72000, index).unwrap_or(0) };
        if !write(pd, index, entry) {
            physical::free_page(root);
            physical::free_page(pdpt);
            physical::free_page(pd);
            return None;
        }
    }
    for index in 256..ENTRIES {
        let Some(entry) = read(0x70000, index) else {
            physical::free_page(root);
            physical::free_page(pdpt);
            physical::free_page(pd);
            return None;
        };
        if !write(root, index, entry) {
            physical::free_page(root);
            physical::free_page(pdpt);
            physical::free_page(pd);
            return None;
        }
    }
    unsafe { (*process).page_table_pages += 3 };
    Some(root)
}

pub fn physical_address(page_directory: u64, address: u64, write: bool) -> Option<u64> {
    if !range::valid_interval(address, 1) {
        return None;
    }
    let index = indices(address);
    let mut table = page_directory;
    for level in 0..4 {
        let entry = read(table, index[level])?;
        if level == 3 {
            if entry & PRESENT == 0
                || entry & 0x04 == 0
                || (write && entry & PRESENT_USER != PRESENT_USER)
            {
                return None;
            }
            return Some(entry & ADDRESS_MASK);
        }
        if entry & PRESENT == 0
            || entry & PRESENT_USER != PRESENT_USER
            || entry & page_table::LARGE_PAGE != 0
        {
            return None;
        }
        table = entry & ADDRESS_MASK;
    }
    None
}

pub fn shared_range(process: *mut Process, pages: usize) -> Option<u64> {
    let size = (pages as u64).checked_mul(PAGE_SIZE as u64)?;
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let range = extra_memory::find_range(&mut Tables::new(process), &area(process), size);
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    range
}

pub fn map_shared(process: *mut Process, address: u64, page: u64, writable: bool) -> bool {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let page_flags = page_table::user_page(writable, false) | page_table::SHARED_PAGE;
    let mapped = map_physical(
        unsafe { (*process).page_directory },
        address,
        page,
        page_flags,
        process,
        false,
    );
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    mapped
}

pub fn unmap_shared(process: *mut Process, owner: u32, address: u64) -> bool {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let unmapped = !runtime::user_range_busy::<super::Pc>(owner, address, PAGE_SIZE)
        && unmap_entry(unsafe { (*process).page_directory }, address, process, true);
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    unmapped
}

fn area(process: *mut Process) -> Area {
    Area {
        start: range::ANON_START,
        end: range::USER_CANONICAL_END,
        next: unsafe { (*process).extra_next },
        memory: physical::usable_memory_bytes(),
    }
}

pub fn map(length: u64) -> i64 {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let result = crate::process::current_record().map_or(NOT_USER, |process| {
        let mut area = area(process);
        let address = extra_memory::map(&mut Tables::new(process), &mut area, length);
        unsafe { (*process).extra_next = area.next };
        address
    });
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

pub fn unmap(address: u64, length: u64) -> i64 {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let result = if runtime::user_range_busy::<super::Pc>(crate::process::current_id(), address, length) {
        i64::from(ERROR_BUSY)
    } else {
        crate::process::current_record().map_or(NOT_USER, |process| {
            extra_memory::unmap(&mut Tables::new(process), &area(process), address, length)
        })
    };
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

pub fn guard(address: u64) -> i64 {
    crate::sched::hold();
    let flags = crate::sched::interrupt_save();
    let result = if runtime::user_range_busy::<super::Pc>(crate::process::current_id(), address, PAGE_SIZE) {
        i64::from(ERROR_BUSY)
    } else {
        crate::process::current_record().map_or(NOT_USER, |process| {
            let area = area(process);
            if address < area.start || address >= area.end || address & (PAGE_SIZE - 1) != 0 {
                return INVALID;
            }
            let page_directory = unsafe { (*process).page_directory };
            let index = indices(address);
            let mut table = page_directory;
            for level in 0..3 {
                let Some(entry) = read(table, index[level]) else {
                    return NOT_MAPPED;
                };
                if !is_dynamic_table(entry) {
                    return NOT_MAPPED;
                }
                table = entry & ADDRESS_MASK;
            }
            let Some(entry) = read(table, index[3]) else {
                return NOT_MAPPED;
            };
            if entry & PRESENT == 0
                || entry & page_table::SHARED_PAGE != 0
                || (!user_entry(entry) && !guard_entry(entry))
            {
                return NOT_MAPPED;
            }
            if guard_entry(entry) {
                return 0;
            }
            if write(table, index[3], (entry & !page_table::USER) | page_table::GUARD_PAGE) {
                invalidate(address);
                0
            } else {
                NOT_MAPPED
            }
        })
    };
    crate::sched::interrupt_restore(flags);
    crate::sched::release();
    result
}

pub fn is_guard(address: u64) -> bool {
    crate::process::current_record().is_some_and(|process| {
        anonymous_data_page(unsafe { (*process).page_directory }, address)
            .is_some_and(|_| {
                let index = indices(address);
                let mut table = unsafe { (*process).page_directory };
                for level in 0..3 {
                    let Some(entry) = read(table, index[level]) else {
                        return false;
                    };
                    if !is_dynamic_table(entry) {
                        return false;
                    }
                    table = entry & ADDRESS_MASK;
                }
                read(table, index[3]).is_some_and(guard_entry)
            })
    })
}

fn free_dynamic_table(table: u64, level: usize) {
    for index in 0..ENTRIES {
        let Some(entry) = read(table, index) else { continue };
        if entry & PRESENT == 0 {
            continue;
        }
        if level == 3 {
            if (entry & page_table::USER != 0 || guard_entry(entry))
                && entry & page_table::SHARED_PAGE == 0
            {
                physical::free_page(entry & ADDRESS_MASK);
            }
        } else if is_dynamic_table(entry) {
            let child = entry & ADDRESS_MASK;
            free_dynamic_table(child, level + 1);
        }
    }
    physical::free_page(table);
}

pub fn release(page_directory: u64) {
    let flags = crate::sched::interrupt_save();
    for root_index in 0..256 {
        if let Some(root) = read(page_directory, root_index) {
            if is_dynamic_table(root) {
                let _ = write(page_directory, root_index, 0);
                free_dynamic_table(root & ADDRESS_MASK, 1);
                invalidate(root_index as u64 * (1u64 << 39));
            }
        }
    }
    crate::sched::interrupt_restore(flags);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::allocator::PAGE_SIZE;

    #[test]
    fn read_only_user_pages_are_mapped_data() {
        assert!(user_entry(0x1000 | page_table::user_page(false, false)));
        assert!(user_entry(0x1000 | page_table::user_page(true, false)));
        assert!(!user_entry(0x1000 | page_table::PRESENT));
    }

    #[test]
    fn guard_pages_are_present_but_not_user_pages() {
        let guard = 0x1000 | PRESENT | page_table::GUARD_PAGE;
        assert!(guard_entry(guard));
        assert!(!guard_entry(guard | page_table::USER));
        assert!(!guard_entry(page_table::GUARD_PAGE));
        assert!(!guard_entry(0x1000 | page_table::user_page(false, false)));
        assert!(!user_entry(guard));
    }

    #[test]
    fn anonymous_range_is_canonical_and_page_aligned() {
        assert_eq!(range::ANON_START, 1u64 << 39);
        assert_eq!(range::USER_CANONICAL_END, 1u64 << 47);
        assert!(range::valid_interval(range::ANON_START, PAGE_SIZE as usize));
        assert!(!range::valid_interval(range::USER_CANONICAL_END - 1, 2));
    }
}
