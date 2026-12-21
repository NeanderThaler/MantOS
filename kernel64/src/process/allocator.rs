pub const MAX_SLOTS: usize = 8;
pub const PAGE_SIZE: u64 = 4096;
pub const SLOT_STRIDE: u64 = 0x400000;
pub const ALLOCATOR_START: u64 = 0x400000;
pub const IDENTITY_MAP_END: u64 = 0x4000000;
pub const MAX_MEMORY_MAP_ENTRIES: usize = 128;

const MEMORY_MAP_COUNT_ADDRESS: usize = 0x9100;
const MEMORY_MAP_ENTRIES_ADDRESS: usize = 0x9104;
const MEMORY_MAP_ENTRY_SIZE: usize = 24;

const RESERVED_RANGES: &[(u64, u64)] = &[
    // Boot data, the 32-bit loader/heap, scheduler stacks, and module slots.
    (0x000000, 0x800000),
    // The fixed graphics back-buffer reservation.
    (0x1000000, 0x1800000),
];

#[derive(Clone, Copy)]
pub struct MemoryRegion {
    pub base: u64,
    pub length: u64,
    pub kind: u32,
}

impl MemoryRegion {
    pub const EMPTY: Self = Self {
        base: 0,
        length: 0,
        kind: 0,
    };

    pub const fn new(base: u64, length: u64, kind: u32) -> Self {
        Self { base, length, kind }
    }

    fn end(&self) -> Option<u64> {
        self.base.checked_add(self.length)
    }
}

#[repr(C, packed)]
struct RawMemoryRegion {
    base_low: u32,
    base_high: u32,
    length_low: u32,
    length_high: u32,
    kind: u32,
    acpi: u32,
}

static mut MEMORY_MAP: [MemoryRegion; MAX_MEMORY_MAP_ENTRIES] =
    [MemoryRegion::EMPTY; MAX_MEMORY_MAP_ENTRIES];
static mut MEMORY_MAP_COUNT: usize = 0;

fn read_memory_map_count(address: usize) -> usize {
    (unsafe { core::ptr::read_volatile(address as *const u16) }) as usize
}

pub fn memory_map() -> Option<&'static [MemoryRegion]> {
    let count = unsafe { MEMORY_MAP_COUNT };
    if count == 0 || count > MAX_MEMORY_MAP_ENTRIES {
        return None;
    }
    Some(unsafe { &(&*core::ptr::addr_of!(MEMORY_MAP))[..count] })
}

pub fn init() {
    let count = read_memory_map_count(MEMORY_MAP_COUNT_ADDRESS);
    if count == 0 || count > MAX_MEMORY_MAP_ENTRIES {
        unsafe { MEMORY_MAP_COUNT = 0 };
        return;
    }

    let mut regions = [MemoryRegion::EMPTY; MAX_MEMORY_MAP_ENTRIES];
    for (index, region) in regions.iter_mut().take(count).enumerate() {
        let address = MEMORY_MAP_ENTRIES_ADDRESS + index * MEMORY_MAP_ENTRY_SIZE;
        let raw = unsafe { core::ptr::read_unaligned(address as *const RawMemoryRegion) };
        *region = MemoryRegion {
            base: u64::from(raw.base_low) | (u64::from(raw.base_high) << 32),
            length: u64::from(raw.length_low) | (u64::from(raw.length_high) << 32),
            kind: raw.kind,
        };
    }
    unsafe {
        MEMORY_MAP = regions;
        MEMORY_MAP_COUNT = count;
    }
}

fn ranges_overlap(left_start: u64, left_end: u64, right_start: u64, right_end: u64) -> bool {
    left_start < right_end && right_start < left_end
}

fn range_is_usable(entries: &[MemoryRegion], start: u64, end: u64) -> bool {
    if start >= end {
        return false;
    }
    for entry in entries {
        let Some(entry_end) = entry.end() else {
            return false;
        };
        if entry.kind != 1 && ranges_overlap(start, end, entry.base, entry_end) {
            return false;
        }
    }

    let mut cursor = start;
    while cursor < end {
        let mut next = None;
        for entry in entries {
            if entry.kind != 1 {
                continue;
            }
            let Some(entry_end) = entry.end() else {
                return false;
            };
            if entry.base <= cursor && entry_end > cursor {
                next = Some(next.map_or(entry_end, |current: u64| current.max(entry_end)));
            }
        }
        let Some(next) = next else {
            return false;
        };
        cursor = next.min(end);
    }
    true
}

fn range_is_reserved(start: u64, end: u64) -> bool {
    RESERVED_RANGES
        .iter()
        .any(|(reserved_start, reserved_end)| ranges_overlap(start, end, *reserved_start, *reserved_end))
}

pub fn find_slot_base(
    entries: &[MemoryRegion],
    bases: &[u64; MAX_SLOTS],
    used: &[bool; MAX_SLOTS],
    slot: usize,
) -> Option<u64> {
    if slot >= MAX_SLOTS || used[slot] {
        return None;
    }

    let mut candidate = ALLOCATOR_START;
    while candidate.checked_add(SLOT_STRIDE)? <= IDENTITY_MAP_END {
        let end = candidate + SLOT_STRIDE;
        let overlaps_allocated = (0..MAX_SLOTS).any(|other| {
            other != slot
                && used[other]
                && (bases[other] > u64::MAX - SLOT_STRIDE
                    || ranges_overlap(candidate, end, bases[other], bases[other] + SLOT_STRIDE))
        });
        if !overlaps_allocated
            && !range_is_reserved(candidate, end)
            && range_is_usable(entries, candidate, end)
        {
            return Some(candidate);
        }
        candidate = end;
    }
    None
}

/// Validate a kernel-owned DMA interval against the firmware's E820 map.
/// Process allocation reservations do not apply to these linked kernel statics.
pub fn network_checkpoint(
    start: u64,
    end: u64,
) -> Result<mantos_core::boot::Checkpoint, mantos_core::boot::BootError> {
    let entries = memory_map().ok_or(mantos_core::boot::BootError::InvalidMap)?;
    network_checkpoint_from(entries, start, end)
}

fn network_checkpoint_from(
    entries: &[MemoryRegion],
    start: u64,
    end: u64,
) -> Result<mantos_core::boot::Checkpoint, mantos_core::boot::BootError> {
    use mantos_core::{BootInfo, MemoryRange};

    if entries.is_empty() || entries.len() > MAX_MEMORY_MAP_ENTRIES {
        return Err(mantos_core::boot::BootError::InvalidMap);
    }
    for entry in entries {
        entry
            .end()
            .ok_or(mantos_core::boot::BootError::InvalidMap)?;
    }
    let window = MemoryRange::new(start, end)
        .map_err(mantos_core::boot::BootError::from)?;
    let exclusive_end = end
        .checked_add(1)
        .ok_or(mantos_core::boot::BootError::InvalidMap)?;
    if !range_is_usable(entries, start, exclusive_end) {
        return Err(mantos_core::boot::BootError::NoUsableWindow);
    }

    // range_is_usable has already rejected every firmware reservation. BootInfo
    // needs only the proven interval, not a duplicate of the complete E820 map.
    let usable = [window];
    let info = BootInfo::new(&usable, &[]).map_err(mantos_core::boot::BootError::from)?;
    mantos_core::boot::checkpoint(&info, window)
}

pub fn allocate_slot(
    slot: usize,
    bases: &[u64; MAX_SLOTS],
    used: &[bool; MAX_SLOTS],
) -> Option<u64> {
    let entries = unsafe { &*core::ptr::addr_of!(MEMORY_MAP) };
    let count = unsafe { MEMORY_MAP_COUNT };
    if count == 0 {
        return None;
    }
    find_slot_base(&entries[..count], bases, used, slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usable_through(end: u64) -> [MemoryRegion; 1] {
        [MemoryRegion::new(0, end, 1)]
    }

    #[test]
    fn allocates_aligned_slots_and_skips_reserved_ranges() {
        let entries = usable_through(IDENTITY_MAP_END);
        let mut bases = [0; MAX_SLOTS];
        let mut used = [false; MAX_SLOTS];
        let first = find_slot_base(&entries, &bases, &used, 0).unwrap();
        assert_eq!(first, 0x800000);
        bases[0] = first;
        used[0] = true;
        let second = find_slot_base(&entries, &bases, &used, 1).unwrap();
        assert_eq!(second, 0xc00000);
        bases[1] = second;
        used[1] = true;
        let third = find_slot_base(&entries, &bases, &used, 2).unwrap();
        assert_eq!(third, 0x1800000);
    }

    #[test]
    fn rejects_unusable_or_overlapping_memory() {
        let entries = usable_through(0x800000);
        let bases = [0; MAX_SLOTS];
        let used = [false; MAX_SLOTS];
        assert!(find_slot_base(&entries, &bases, &used, 0).is_none());

        let mut entries = usable_through(IDENTITY_MAP_END);
        entries[0].kind = 2;
        assert!(find_slot_base(&entries, &bases, &used, 0).is_none());
    }

    #[test]
    fn used_slots_cannot_be_allocated_again() {
        let entries = usable_through(IDENTITY_MAP_END);
        let bases = [0; MAX_SLOTS];
        let mut used = [false; MAX_SLOTS];
        used[0] = true;
        assert!(find_slot_base(&entries, &bases, &used, 0).is_none());
    }

    #[test]
    fn released_slots_can_reuse_their_physical_range() {
        let entries = usable_through(IDENTITY_MAP_END);
        let mut bases = [0; MAX_SLOTS];
        let mut used = [false; MAX_SLOTS];
        let first = find_slot_base(&entries, &bases, &used, 0).unwrap();
        bases[0] = first;
        used[0] = true;
        for slot in 1..MAX_SLOTS {
            let base = find_slot_base(&entries, &bases, &used, slot).unwrap();
            bases[slot] = base;
            used[slot] = true;
        }
        used[0] = false;
        assert_eq!(find_slot_base(&entries, &bases, &used, 0), Some(first));
    }

    #[test]
    fn memory_map_count_ignores_unwritten_upper_padding() {
        let count_word = 0xffff_0003u32;
        let address = &count_word as *const u32 as usize;
        assert_eq!(read_memory_map_count(address), 3);
    }

    #[test]
    fn network_checkpoint_uses_the_supplied_kernel_dma_interval() {
        let entries = [MemoryRegion::new(0, 0x0800_0000, 1)];
        let checkpoint = network_checkpoint_from(&entries, 0x0070_0000, 0x0070_00ff).unwrap();
        assert_eq!(checkpoint.window.start(), 0x0070_0000);
        assert_eq!(checkpoint.window.end(), 0x0070_00ff);
    }

    #[test]
    fn network_checkpoint_rejects_firmware_reservation_overlap() {
        let entries = [
            MemoryRegion::new(0, 0x0800_0000, 1),
            MemoryRegion::new(0x0070_0000, 0x1000, 2),
        ];
        assert_eq!(
            network_checkpoint_from(&entries, 0x0070_0000, 0x0070_00ff),
            Err(mantos_core::boot::BootError::NoUsableWindow)
        );
    }

    #[test]
    fn network_checkpoint_rejects_missing_coverage_and_overflow() {
        let entries = [MemoryRegion::new(0, 0x0070_0000, 1)];
        assert_eq!(
            network_checkpoint_from(&entries, 0x0070_0000, 0x0070_00ff),
            Err(mantos_core::boot::BootError::NoUsableWindow)
        );

        let overflow = [MemoryRegion::new(u64::MAX - 1, 4, 1)];
        assert_eq!(
            network_checkpoint_from(&overflow, 0x0070_0000, 0x0070_00ff),
            Err(mantos_core::boot::BootError::InvalidMap)
        );
    }
}
