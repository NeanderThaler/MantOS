pub const PRESENT_USER: u64 = 0x07;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const LARGE_PAGE: u64 = 1 << 7;

pub fn user_page_mapped<F>(pml4: u64, address: u64, mut read_entry: F) -> bool
where
    F: FnMut(u64, usize) -> u64,
{
    let pml4 = pml4 & ADDRESS_MASK;
    let pml4_entry = read_entry(pml4, ((address >> 39) & 0x1ff) as usize);
    if pml4_entry & PRESENT_USER != PRESENT_USER {
        return false;
    }

    let pdpt = pml4_entry & ADDRESS_MASK;
    let pdpt_entry = read_entry(pdpt, ((address >> 30) & 0x1ff) as usize);
    if pdpt_entry & PRESENT_USER != PRESENT_USER || pdpt_entry & LARGE_PAGE != 0 {
        return false;
    }

    let pd = pdpt_entry & ADDRESS_MASK;
    let pd_entry = read_entry(pd, ((address >> 21) & 0x1ff) as usize);
    if pd_entry & PRESENT_USER != PRESENT_USER || pd_entry & LARGE_PAGE != 0 {
        return false;
    }

    let pt = pd_entry & ADDRESS_MASK;
    let pt_entry = read_entry(pt, ((address >> 12) & 0x1ff) as usize);
    pt_entry & PRESENT_USER == PRESENT_USER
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
            read_entry(tables, table, index)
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
}
