use super::page_table::{self, PageState, ADDRESS_MASK, PRESENT, PRESENT_USER};
use super::{physical, range};
use mantos_core::extra_memory::{self, Area, PageTables, NOT_USER};

const ENTRIES: usize = 512;
const DYNAMIC_TABLE: u64 = 1 << 11;
const TABLE_FLAGS: u64 = PRESENT_USER | DYNAMIC_TABLE;

static mut NEXT_ADDRESS: [u64; super::MAX_PROCESSES] = [range::ANON_START; super::MAX_PROCESSES];
static mut DATA_PAGES: [u64; super::MAX_PROCESSES] = [0; super::MAX_PROCESSES];
static mut TABLE_PAGES: [u64; super::MAX_PROCESSES] = [0; super::MAX_PROCESSES];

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
            return if entry & PRESENT_USER == PRESENT_USER {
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

fn ensure_table(parent: u64, index: usize, slot: usize) -> Option<u64> {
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
    unsafe { TABLE_PAGES[slot] = TABLE_PAGES[slot].saturating_add(1) };
    Some(table)
}

fn table_is_empty(table: u64) -> bool {
    (0..ENTRIES).all(|entry| read(table, entry).map_or(false, |value| value & PRESENT == 0))
}

fn prune_empty_tables(page_directory: u64, address: u64, slot: usize) {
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
        unsafe { TABLE_PAGES[slot] = TABLE_PAGES[slot].saturating_sub(1) };
        invalidate(address);
    }
}

fn map_one(page_directory: u64, address: u64, slot: usize) -> bool {
    if state(page_directory, address) != PageState::Free {
        return false;
    }
    let Some(data) = physical::allocate_page() else { return false };
    if !physical::zero_page(data) {
        physical::free_page(data);
        return false;
    }

    let index = indices(address);
    let Some(pdpt) = ensure_table(page_directory, index[0], slot) else {
        physical::free_page(data);
        prune_empty_tables(page_directory, address, slot);
        return false;
    };
    let Some(pd) = ensure_table(pdpt, index[1], slot) else {
        physical::free_page(data);
        prune_empty_tables(page_directory, address, slot);
        return false;
    };
    let Some(pt) = ensure_table(pd, index[2], slot) else {
        physical::free_page(data);
        prune_empty_tables(page_directory, address, slot);
        return false;
    };
    if !write(pt, index[3], data | PRESENT_USER) {
        physical::free_page(data);
        prune_empty_tables(page_directory, address, slot);
        return false;
    }
    invalidate(address);
    unsafe { DATA_PAGES[slot] = DATA_PAGES[slot].saturating_add(1) };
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
    (entry & PRESENT != 0 && entry & PRESENT_USER == PRESENT_USER)
        .then_some(entry & ADDRESS_MASK)
}

fn unmap_one(page_directory: u64, address: u64, slot: usize) -> bool {
    let index = indices(address);
    let Some(pml4_entry) = read(page_directory, index[0]) else { return false };
    if !is_dynamic_table(pml4_entry) {
        return false;
    }
    let pdpt = pml4_entry & ADDRESS_MASK;
    let Some(pdpt_entry) = read(pdpt, index[1]) else { return false };
    if !is_dynamic_table(pdpt_entry) {
        return false;
    }
    let pd = pdpt_entry & ADDRESS_MASK;
    let Some(pd_entry) = read(pd, index[2]) else { return false };
    if !is_dynamic_table(pd_entry) {
        return false;
    }
    let pt = pd_entry & ADDRESS_MASK;
    let Some(entry) = read(pt, index[3]) else { return false };
    if entry & PRESENT_USER != PRESENT_USER || entry & PRESENT == 0 {
        return false;
    }
    if !write(pt, index[3], 0) {
        return false;
    }
    invalidate(address);
    physical::free_page(entry & ADDRESS_MASK);
    unsafe { DATA_PAGES[slot] = DATA_PAGES[slot].saturating_sub(1) };
    prune_empty_tables(page_directory, address, slot);
    true
}

struct Tables {
    page_directory: u64,
    slot: usize,
}

impl PageTables for Tables {
    fn is_free(&mut self, address: u64) -> bool {
        state(self.page_directory, address) == PageState::Free
    }

    fn is_mapped(&mut self, address: u64) -> bool {
        anonymous_data_page(self.page_directory, address).is_some()
    }

    fn map(&mut self, address: u64) -> bool {
        map_one(self.page_directory, address, self.slot)
    }

    fn unmap(&mut self, address: u64) -> bool {
        unmap_one(self.page_directory, address, self.slot)
    }

    fn pause(&mut self) {
        crate::sched::handle_pending();
    }
}

fn area(slot: usize) -> Area {
    Area {
        start: range::ANON_START,
        end: range::USER_CANONICAL_END,
        next: unsafe { NEXT_ADDRESS[slot] },
        memory: physical::usable_memory_bytes(),
    }
}

pub fn reset(slot: usize) {
    if slot >= super::MAX_PROCESSES {
        return;
    }
    unsafe {
        NEXT_ADDRESS[slot] = range::ANON_START;
        DATA_PAGES[slot] = 0;
        TABLE_PAGES[slot] = 0;
    }
}

pub fn memory_usage(slot: usize) -> (u64, u64) {
    if slot >= super::MAX_PROCESSES {
        return (0, 0);
    }
    let flags = crate::sched::interrupt_save();
    let usage = unsafe { (DATA_PAGES[slot], TABLE_PAGES[slot]) };
    crate::sched::interrupt_restore(flags);
    usage
}

pub fn map(length: u64) -> i64 {
    let flags = crate::sched::interrupt_save();
    let Some((page_directory, slot)) = crate::process::current_address_space() else {
        crate::sched::interrupt_restore(flags);
        return NOT_USER;
    };
    let mut tables = Tables { page_directory, slot };
    let mut area = area(slot);
    let result = extra_memory::map(&mut tables, &mut area, length);
    unsafe { NEXT_ADDRESS[slot] = area.next };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn unmap(address: u64, length: u64) -> i64 {
    let flags = crate::sched::interrupt_save();
    let Some((page_directory, slot)) = crate::process::current_address_space() else {
        crate::sched::interrupt_restore(flags);
        return NOT_USER;
    };
    let mut tables = Tables { page_directory, slot };
    let result = extra_memory::unmap(&mut tables, &area(slot), address, length);
    crate::sched::interrupt_restore(flags);
    result
}

fn free_dynamic_table(table: u64, level: usize) {
    for index in 0..ENTRIES {
        let Some(entry) = read(table, index) else { continue };
        if entry & PRESENT == 0 {
            continue;
        }
        if level == 3 {
            if entry & PRESENT_USER == PRESENT_USER {
                physical::free_page(entry & ADDRESS_MASK);
            }
        } else if is_dynamic_table(entry) {
            let child = entry & ADDRESS_MASK;
            free_dynamic_table(child, level + 1);
        }
    }
    physical::free_page(table);
}

pub fn release(page_directory: u64, slot: usize) {
    if slot >= super::MAX_PROCESSES || page_directory == 0 {
        return;
    }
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
    reset(slot);
    crate::sched::interrupt_restore(flags);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::allocator::PAGE_SIZE;

    #[test]
    fn anonymous_range_is_canonical_and_page_aligned() {
        assert_eq!(range::ANON_START, 1u64 << 39);
        assert_eq!(range::USER_CANONICAL_END, 1u64 << 47);
        assert!(range::valid_interval(range::ANON_START, PAGE_SIZE as usize));
        assert!(!range::valid_interval(range::USER_CANONICAL_END - 1, 2));
    }

    #[test]
    fn usage_ignores_invalid_slots() {
        assert_eq!(memory_usage(crate::process::MAX_PROCESSES), (0, 0));
    }
}
