use mantos_core::pages::PAGE_SIZE;

pub const IMAGE_START: u64 = 0x400000;
pub const IMAGE_END: u64 = 0x500000;
pub const LARGE_IMAGE_START: u64 = 0x10000000;
pub const LARGE_IMAGE_END: u64 = LARGE_IMAGE_START + 128 * 1024 * 1024;
pub const STACK_START: u64 = 0x700000;
pub const STACK_END: u64 = 0x800000;
pub const LARGE_STACK_END: u64 = 0x3080_0000;
pub const LARGE_STACK_START: u64 = LARGE_STACK_END - 8 * 1024 * 1024;
pub const CONTEXT_START: u64 = 0x3090_0000;
pub const CONTEXT_END: u64 = CONTEXT_START + 34 * 4096;
pub const IMAGE_LIMIT: u64 = 128 * 1024 * 1024;
pub const ANON_START: u64 = 1 << 39;
pub const USER_CANONICAL_END: u64 = 1 << 47;

/// Whether a program may get stack at this address. The lowest page of a stack
/// stays closed.
pub fn stack_page_allowed(address: u64) -> bool {
    (address >= STACK_START + PAGE_SIZE && address < STACK_END)
        || (address >= LARGE_STACK_START + PAGE_SIZE && address < LARGE_STACK_END)
}

pub fn valid_interval(address: u64, length: usize) -> bool {
    if length == 0 {
        return true;
    }
    let end = match address.checked_add(length as u64) {
        Some(end) => end,
        None => return false,
    };
    (address >= IMAGE_START && end <= IMAGE_END)
        || (address >= LARGE_IMAGE_START && end <= LARGE_IMAGE_END)
        || (address >= STACK_START && end <= STACK_END)
        || (address >= LARGE_STACK_START && end <= CONTEXT_END)
        || (address >= ANON_START && end <= USER_CANONICAL_END)
}

pub fn mapped_range<F>(address: u64, length: usize, mut page_mapped: F) -> bool
where
    F: FnMut(u64) -> bool,
{
    if !valid_interval(address, length) {
        return false;
    }

    let mut current = address;
    let mut remaining = length;
    while remaining != 0 {
        if !page_mapped(current) {
            return false;
        }
        let page_end = (current & !0xfff) + 0x1000;
        let chunk = remaining.min((page_end - current) as usize);
        current += chunk as u64;
        remaining -= chunk;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stack_addresses_above_the_guard_page_can_grow() {
        assert!(!stack_page_allowed(0));
        assert!(!stack_page_allowed(STACK_START));
        assert!(!stack_page_allowed(STACK_START + PAGE_SIZE - 1));
        assert!(stack_page_allowed(STACK_START + PAGE_SIZE));
        assert!(stack_page_allowed(STACK_START + PAGE_SIZE + 1));
        assert!(stack_page_allowed(STACK_END - 1));
        assert!(!stack_page_allowed(STACK_END));
        assert!(!stack_page_allowed(u64::MAX));
    }

    #[test]
    fn anonymous_range_is_canonical_and_page_aligned() {
        assert_eq!(ANON_START, 1u64 << 39);
        assert_eq!(USER_CANONICAL_END, 1u64 << 47);
        assert!(valid_interval(ANON_START, PAGE_SIZE as usize));
        assert!(!valid_interval(USER_CANONICAL_END - 1, 2));
    }

    #[test]
    fn accepts_image_and_stack_boundaries() {
        assert!(valid_interval(IMAGE_START, 1));
        assert!(valid_interval(IMAGE_END - 1, 1));
        assert!(valid_interval(STACK_START, 1));
        assert!(valid_interval(STACK_END - 1, 1));
        assert!(valid_interval(IMAGE_START, 0));
    }

    #[test]
    fn rejects_kernel_gap_and_overflow_addresses() {
        assert!(!valid_interval(0, 1));
        assert!(!valid_interval(0x1000, 1));
        assert!(!valid_interval(IMAGE_END, 1));
        assert!(!valid_interval(LARGE_IMAGE_END, 1));
        assert!(!valid_interval(STACK_START - 1, 1));
        assert!(!valid_interval(STACK_END, 1));
        assert!(!valid_interval(LARGE_STACK_START - 1, 1));
        assert!(!valid_interval(u64::MAX, 2));
        assert!(!valid_interval(LARGE_IMAGE_END - 1, 2));
        assert!(!valid_interval(
            LARGE_STACK_START,
            (CONTEXT_END - LARGE_STACK_START + 1) as usize
        ));
    }

    #[test]
    fn checks_every_page_crossed_by_a_range() {
        let mut checked = [0; 2];
        let mut count = 0;
        assert!(mapped_range(0x400ffe, 4, |address| {
            checked[count] = address;
            count += 1;
            true
        }));
        assert_eq!(checked, [0x400ffe, 0x401000]);

        assert!(!mapped_range(0x400ffe, 4, |address| address < 0x401000));
        assert!(!mapped_range(0x401000, 1, |_| false));
    }

    #[test]
    fn rejects_ranges_that_cross_into_an_unmapped_image_page() {
        assert!(!mapped_range(
            IMAGE_START,
            (IMAGE_END - IMAGE_START) as usize,
            |address| address < 0x4ff000
        ));
        assert!(mapped_range(
            STACK_START,
            (STACK_END - STACK_START) as usize,
            |_| true
        ));
    }
}
