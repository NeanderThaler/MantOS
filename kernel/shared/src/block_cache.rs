//! Write-through sector cache backed by physical pages.

use core::ptr;

use crate::block::{validate_sectors, BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::memory_files::PageAllocator;
use crate::pages::PAGE_SIZE;

const PAGE_SECTORS: usize = PAGE_SIZE as usize / SECTOR_SIZE;
const MAX_PAGES: usize = 16;
const MAX_ENTRIES: usize = MAX_PAGES * PAGE_SECTORS;
const MAX_CACHE_BYTES: u64 = MAX_PAGES as u64 * PAGE_SIZE;

#[derive(Clone, Copy)]
struct Entry {
    lba: u64,
    used: u64,
    valid: bool,
}

impl Entry {
    const EMPTY: Self = Self {
        lba: 0,
        used: 0,
        valid: false,
    };
}

/// A least-recently-used cache for single sectors. Runs bypass it and
/// invalidate every entry they touch.
pub struct Cached<B: BlockDevice, A: PageAllocator> {
    device: B,
    allocator: A,
    pages: [*mut u8; MAX_PAGES],
    page_used: [u8; MAX_PAGES],
    entries: [Entry; MAX_ENTRIES],
    used_pages: usize,
    tick: u64,
}

impl<B: BlockDevice, A: PageAllocator> Cached<B, A> {
    pub const fn new(device: B, allocator: A) -> Self {
        Self {
            device,
            allocator,
            pages: [ptr::null_mut(); MAX_PAGES],
            page_used: [0; MAX_PAGES],
            entries: [Entry::EMPTY; MAX_ENTRIES],
            used_pages: 0,
            tick: 0,
        }
    }

    pub fn inner(&self) -> &B {
        &self.device
    }
    pub fn inner_mut(&mut self) -> &mut B {
        &mut self.device
    }

    fn limit_pages(&self) -> usize {
        let bytes = MAX_CACHE_BYTES.min(self.allocator.total_memory() / 16);
        (bytes / PAGE_SIZE) as usize
    }

    fn free_pages(&mut self) {
        for index in 0..MAX_PAGES {
            if !self.pages[index].is_null() {
                self.allocator.free_page(self.pages[index]);
                self.pages[index] = ptr::null_mut();
            }
        }
        self.page_used = [0; MAX_PAGES];
        self.entries = [Entry::EMPTY; MAX_ENTRIES];
        self.used_pages = 0;
    }

    fn invalidate_index(&mut self, index: usize) {
        let page = index / PAGE_SECTORS;
        if self.entries[index].valid {
            self.entries[index].valid = false;
            self.page_used[page] -= 1;
        }
    }

    fn invalidate(&mut self, lba: u64) {
        for index in 0..MAX_ENTRIES {
            if self.entries[index].valid && self.entries[index].lba == lba {
                self.invalidate_index(index);
            }
        }
    }

    fn invalidate_run(&mut self, lba: u64, count: usize) {
        let end = lba + count as u64;
        for index in 0..MAX_ENTRIES {
            let entry = self.entries[index];
            if entry.valid && entry.lba >= lba && entry.lba < end {
                self.invalidate_index(index);
            }
        }
    }

    fn touch(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn evict(&mut self) -> bool {
        let mut oldest = None;
        let mut oldest_age = 0u64;
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.valid {
                let age = self.tick.wrapping_sub(entry.used);
                if oldest.is_none() || age > oldest_age {
                    oldest = Some(index);
                    oldest_age = age;
                }
            }
        }
        if let Some(index) = oldest {
            self.invalidate_index(index);
            true
        } else {
            false
        }
    }

    /// Returns an entry whose page is allocated and whose old value is invalid.
    fn entry_for(&mut self, lba: u64) -> Option<usize> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.valid && entry.lba == lba)
        {
            return Some(index);
        }
        if self.limit_pages() == 0 {
            return None;
        }
        loop {
            if let Some(index) = self.entries.iter().enumerate().position(|(index, entry)| {
                !entry.valid && !self.pages[index / PAGE_SECTORS].is_null()
            }) {
                return Some(index);
            }
            if self.used_pages < self.limit_pages() {
                if let Some(index) = self.entries.iter().position(|entry| !entry.valid) {
                    let page = index / PAGE_SECTORS;
                    let memory = self.allocator.allocate_page()?;
                    self.pages[page] = memory;
                    self.page_used[page] = 0;
                    self.used_pages += 1;
                    return Some(index);
                }
            }
            if !self.evict() {
                return None;
            }
        }
    }

    fn cache_write(&mut self, lba: u64, buffer: &Sector) {
        let Some(index) = self.entry_for(lba) else {
            return;
        };
        let page = index / PAGE_SECTORS;
        let slot = index % PAGE_SECTORS;
        let now = self.touch();
        unsafe {
            ptr::copy_nonoverlapping(
                buffer.as_ptr(),
                self.pages[page].add(slot * SECTOR_SIZE),
                SECTOR_SIZE,
            );
        }
        self.entries[index] = Entry {
            lba,
            used: now,
            valid: true,
        };
        self.page_used[page] += 1;
    }
}

impl<B: BlockDevice, A: PageAllocator> Drop for Cached<B, A> {
    fn drop(&mut self) {
        self.free_pages();
    }
}

impl<B: BlockDevice, A: PageAllocator> BlockDevice for Cached<B, A> {
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }
    fn flush(&mut self) -> Result<(), BlockError> {
        self.device.flush()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        let now = self.touch();
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.valid && entry.lba == lba)
        {
            let page = index / PAGE_SECTORS;
            let slot = index % PAGE_SECTORS;
            buffer.copy_from_slice(unsafe {
                core::slice::from_raw_parts(self.pages[page].add(slot * SECTOR_SIZE), SECTOR_SIZE)
            });
            self.entries[index].used = now;
            return Ok(());
        }
        let Some(index) = self.entry_for(lba) else {
            return self.device.read_sector(lba, buffer);
        };
        let page = index / PAGE_SECTORS;
        let slot = index % PAGE_SECTORS;
        let result = self.device.read_sector(lba, unsafe {
            &mut *(self.pages[page].add(slot * SECTOR_SIZE) as *mut Sector)
        });
        if result.is_err() {
            self.invalidate_index(index);
            return result;
        }
        let now = self.touch();
        self.entries[index] = Entry {
            lba,
            used: now,
            valid: true,
        };
        self.page_used[page] += 1;
        buffer.copy_from_slice(unsafe {
            core::slice::from_raw_parts(self.pages[page].add(slot * SECTOR_SIZE), SECTOR_SIZE)
        });
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.invalidate(lba);
        self.device.write_sector(lba, buffer)?;
        self.cache_write(lba, buffer);
        Ok(())
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        if count == 0 {
            return Ok(());
        }
        if count == 1 {
            return self.read_sector(lba, buffer);
        }
        self.invalidate_run(lba, count);
        self.device.read_sectors(lba, buffer)
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        let count = validate_sectors(lba, self.sector_count(), buffer.len())?;
        if count == 0 {
            return Ok(());
        }
        if count == 1 {
            return self.write_sector(lba, buffer);
        }
        self.invalidate_run(lba, count);
        self.device.write_sectors(lba, buffer)
    }
}
