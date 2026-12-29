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
// A table that belongs to one program and is freed with it.
pub const DYNAMIC_TABLE: u64 = 1 << 11;
// A non-present leaf which reserves an address for a later stack page.
// Bit 12 is otherwise unused in user leaf entries.
pub const RESERVED_PAGE: u64 = 1 << 12;
pub const TABLE_FLAGS: u64 = PRESENT_USER | DYNAMIC_TABLE;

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

/// Whether this entry of an upper table leads to a table that programs may use.
pub fn is_user_table(entry: u64) -> bool {
    entry & PRESENT_USER == PRESENT_USER && entry & LARGE_PAGE == 0
}

pub fn is_dynamic_table(entry: u64) -> bool {
    is_user_table(entry) && entry & DYNAMIC_TABLE != 0
}

/// Whether this entry of a page table is a page that the program can access.
pub fn user_entry(entry: u64) -> bool {
    entry & PRESENT != 0 && entry & USER != 0
}

pub fn guard_entry(entry: u64) -> bool {
    entry & PRESENT != 0 && entry & GUARD_PAGE != 0 && entry & USER == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_user_pages_are_mapped_data() {
        assert!(user_entry(0x1000 | user_page(false, false)));
        assert!(user_entry(0x1000 | user_page(true, false)));
        assert!(!user_entry(0x1000 | PRESENT));
    }

    #[test]
    fn guard_pages_are_present_but_not_user_pages() {
        let guard = 0x1000 | PRESENT | GUARD_PAGE;
        assert!(guard_entry(guard));
        assert!(!guard_entry(guard | USER));
        assert!(!guard_entry(GUARD_PAGE));
        assert!(!guard_entry(0x1000 | user_page(false, false)));
        assert!(!user_entry(guard));
    }
}
