pub const PRESENT: u64 = 1;
pub const WRITE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
pub const PRESENT_USER: u64 = PRESENT | WRITE | USER;
pub const SHARED_PAGE: u64 = 1 << 9;
// Closed to the program, but its page belongs to it.
pub const GUARD_PAGE: u64 = 1 << 10;
pub const NOT_EXECUTE: u64 = 1 << 63;
pub const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
pub const LARGE_PAGE: u64 = 1 << 7;

pub const fn user_page(writable: bool, executable: bool) -> u64 {
    let mut flags = PRESENT | USER;
    if writable {
        flags |= WRITE;
    }
    if !executable {
        flags |= NOT_EXECUTE;
    }
    flags
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageState {
    Free,
    Mapped,
    Occupied,
}

fn upper_entry_state(entry: u64) -> PageState {
    if entry & PRESENT == 0
        || (entry & PRESENT_USER == PRESENT_USER && entry & LARGE_PAGE == 0)
    {
        PageState::Free
    } else {
        PageState::Occupied
    }
}

pub fn page_state<F>(pml4: u64, address: u64, mut read_entry: F) -> PageState
where
    F: FnMut(u64, usize) -> Option<u64>,
{
    let Some(pml4_entry) = read_entry(pml4 & ADDRESS_MASK, ((address >> 39) & 0x1ff) as usize)
    else {
        return PageState::Occupied;
    };
    if pml4_entry & PRESENT == 0 {
        return PageState::Free;
    }
    if pml4_entry & PRESENT_USER != PRESENT_USER || pml4_entry & LARGE_PAGE != 0 {
        return PageState::Occupied;
    }

    let Some(pdpt_entry) = read_entry(
        pml4_entry & ADDRESS_MASK,
        ((address >> 30) & 0x1ff) as usize,
    ) else {
        return PageState::Occupied;
    };
    match upper_entry_state(pdpt_entry) {
        PageState::Free if pdpt_entry & PRESENT == 0 => return PageState::Free,
        PageState::Occupied => return PageState::Occupied,
        _ => {}
    }

    let Some(pd_entry) = read_entry(
        pdpt_entry & ADDRESS_MASK,
        ((address >> 21) & 0x1ff) as usize,
    ) else {
        return PageState::Occupied;
    };
    match upper_entry_state(pd_entry) {
        PageState::Free if pd_entry & PRESENT == 0 => return PageState::Free,
        PageState::Occupied => return PageState::Occupied,
        _ => {}
    }

    let Some(pt_entry) = read_entry(
        pd_entry & ADDRESS_MASK,
        ((address >> 12) & 0x1ff) as usize,
    ) else {
        return PageState::Occupied;
    };
    if pt_entry & PRESENT == 0 {
        PageState::Free
    } else if pt_entry & PRESENT != 0 && pt_entry & 0x04 != 0 {
        PageState::Mapped
    } else {
        PageState::Occupied
    }
}

pub fn user_page_mapped<F>(pml4: u64, address: u64, read_entry: F) -> bool
where
    F: FnMut(u64, usize) -> Option<u64>,
{
    page_state(pml4, address, read_entry) == PageState::Mapped
}

#[cfg(test)]
mod tests {
    use super::*;

    const PML4: u64 = 0x70000;
    const PDPT: u64 = 0x71000;
    const PD: u64 = 0x72000;
    const PT: u64 = 0x73000;
    const IMAGE: u64 = 0x400000;
    const STACK: u64 = 0x700000;

    fn tables() -> [[u64; 512]; 4] {
        let mut tables = [[0; 512]; 4];
        tables[0][0] = PDPT | PRESENT_USER;
        tables[1][0] = PD | PRESENT_USER;
        tables[2][2] = PT | PRESENT_USER;
        tables[2][3] = PT | PRESENT_USER;
        tables[3][0] = 0x800000 | PRESENT_USER;
        tables[3][256] = 0x900000 | PRESENT_USER;
        tables
    }

    fn read_entry(tables: &[[u64; 512]; 4], table: u64, index: usize) -> u64 {
        let slot = match table {
            PML4 => 0,
            PDPT => 1,
            PD => 2,
            PT => 3,
            _ => return 0,
        };
        tables[slot][index]
    }

    fn mapped(tables: &[[u64; 512]; 4], address: u64) -> bool {
        user_page_mapped(PML4, address, |table, index| {
            Some(read_entry(tables, table, index))
        })
    }

    #[test]
    fn accepts_present_user_4k_pages() {
        let tables = tables();
        assert!(mapped(&tables, IMAGE));
        assert!(mapped(&tables, STACK));
    }

    #[test]
    fn rejects_missing_present_or_user_permission_at_each_level() {
        let indices = [0, 0, 2, 0];
        for level in 0..4 {
            let mut tables = tables();
            tables[level][indices[level]] &= !PRESENT_USER;
            assert!(!mapped(&tables, IMAGE), "level {}", level);
        }

        let mut tables = tables();
        tables[3][0] &= !1;
        assert!(!mapped(&tables, IMAGE));
    }

    #[test]
    fn rejects_large_pages_and_unmapped_leaves() {
        let mut large_pdpt = tables();
        large_pdpt[1][0] |= LARGE_PAGE;
        assert!(!mapped(&large_pdpt, IMAGE));

        let mut large_pd = tables();
        large_pd[2][2] |= LARGE_PAGE;
        assert!(!mapped(&large_pd, IMAGE));

        let mut unmapped = tables();
        unmapped[3][0] = 0;
        assert!(!mapped(&unmapped, IMAGE));
    }

    #[test]
    fn pte_bit_seven_is_pat_not_a_large_page() {
        let mut tables = tables();
        tables[3][0] |= LARGE_PAGE;
        assert!(mapped(&tables, IMAGE));
    }

    #[test]
    fn supervisor_and_large_upper_pages_are_not_walked() {
        let mut supervisor_root = tables();
        supervisor_root[0][0] &= !0x04;
        assert!(!mapped(&supervisor_root, IMAGE));

        let mut supervisor_pd = tables();
        supervisor_pd[2][2] &= !0x04;
        assert!(!mapped(&supervisor_pd, IMAGE));

        let mut large_root = tables();
        large_root[0][0] |= LARGE_PAGE;
        assert!(!mapped(&large_root, IMAGE));
    }

    #[test]
    fn classifies_free_mapped_and_occupied_pages() {
        let mut tables = tables();
        tables[2][0] = PT | PRESENT;
        let state = |address| {
            page_state(PML4, address, |table, index| Some(read_entry(&tables, table, index)))
        };
        assert_eq!(state(IMAGE), PageState::Mapped);
        assert_eq!(state(IMAGE + 0x1000), PageState::Free);
        assert_eq!(state(0), PageState::Occupied);
    }
}
