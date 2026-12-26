//! Physical memory as the firmware describes it. [`crate::blocks`] hands it out.

pub const PAGE_SIZE: u64 = 4096;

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

    pub fn end(&self) -> Option<u64> {
        self.base.checked_add(self.length)
    }
}
