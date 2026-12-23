use std::cell::Cell;
use std::rc::Rc;
use std::vec;
use std::vec::Vec;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::block_cache::Cached;
use mantos_core::memory_files::PageAllocator;
use mantos_core::pages::PAGE_SIZE;

struct Pages {
    total: u64,
    remaining: usize,
    live: Rc<Cell<usize>>,
}

impl Pages {
    fn new(total: u64, remaining: usize, live: Rc<Cell<usize>>) -> Self {
        Self {
            total,
            remaining,
            live,
        }
    }
}

impl PageAllocator for Pages {
    fn allocate_page(&mut self) -> Option<*mut u8> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let layout =
            std::alloc::Layout::from_size_align(PAGE_SIZE as usize, PAGE_SIZE as usize).unwrap();
        let page = unsafe { std::alloc::alloc(layout) };
        if page.is_null() {
            return None;
        }
        self.live.set(self.live.get() + 1);
        Some(page)
    }

    fn free_page(&mut self, page: *mut u8) {
        let layout =
            std::alloc::Layout::from_size_align(PAGE_SIZE as usize, PAGE_SIZE as usize).unwrap();
        unsafe { std::alloc::dealloc(page, layout) };
        self.live.set(self.live.get() - 1);
    }

    fn total_memory(&self) -> u64 {
        self.total
    }
}

struct Device {
    sectors: Vec<Sector>,
    reads: usize,
    writes: usize,
    flushes: usize,
    fail_read: Option<usize>,
    fail_write: Option<usize>,
}

impl Device {
    fn new(count: usize) -> Self {
        Self {
            sectors: vec![[0; SECTOR_SIZE]; count],
            reads: 0,
            writes: 0,
            flushes: 0,
            fail_read: None,
            fail_write: None,
        }
    }
}

impl BlockDevice for Device {
    fn sector_count(&self) -> u64 {
        self.sectors.len() as u64
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.flushes += 1;
        Ok(())
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.reads += 1;
        if self.fail_read == Some(self.reads) {
            self.fail_read = None;
            return Err(BlockError::ReadFailed);
        }
        let source = self
            .sectors
            .get(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        buffer.copy_from_slice(source);
        Ok(())
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.writes += 1;
        if self.fail_write == Some(self.writes) {
            self.fail_write = None;
            return Err(BlockError::WriteFailed);
        }
        let destination = self
            .sectors
            .get_mut(lba as usize)
            .ok_or(BlockError::OutOfBounds)?;
        destination.copy_from_slice(buffer);
        Ok(())
    }
}

fn cached(
    device: Device,
    pages: usize,
    total: u64,
    live: Rc<Cell<usize>>,
) -> Cached<Device, Pages> {
    Cached::new(device, Pages::new(total, pages, live))
}

#[test]
fn random_operations_match_a_model() {
    let live = Rc::new(Cell::new(0));
    let device = Device::new(64);
    let mut cache = cached(device, 16, 64 * 4096, live.clone());
    let mut model = vec![[0u8; SECTOR_SIZE]; 64];
    let mut random = 0x9e3779b97f4a7c15u64;
    for step in 0..10_000 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let lba = (random as usize % 64) as u64;
        let operation = random % 10;
        if operation < 4 {
            let mut expected = [0xa5; SECTOR_SIZE];
            let mut actual = expected;
            let result = cache.read_sector(lba, &mut actual);
            if cache.inner().fail_read == Some(cache.inner().reads + 1) {
                assert!(result.is_err());
            } else {
                result.unwrap();
                expected = model[lba as usize];
                assert_eq!(actual, expected, "read at step {step}");
            }
        } else if operation < 8 {
            let mut input = [0u8; SECTOR_SIZE];
            for (index, byte) in input.iter_mut().enumerate() {
                *byte = (step + index) as u8;
            }
            let fail = random % 37 == 0;
            if fail {
                cache.inner_mut().fail_write = Some(cache.inner().writes + 1);
            }
            let result = cache.write_sector(lba, &input);
            if fail {
                assert!(result.is_err());
            } else {
                result.unwrap();
                model[lba as usize] = input;
            }
        } else {
            let count = 2 + (random as usize % 15);
            let start = lba as usize % (64 - count);
            let mut input = vec![0u8; count * SECTOR_SIZE];
            for (index, byte) in input.iter_mut().enumerate() {
                *byte = (step + index) as u8;
            }
            let fail = random % 41 == 0;
            if fail {
                cache.inner_mut().fail_write = Some(cache.inner().writes + 1);
            }
            let result = cache.write_sectors(start as u64, &input);
            if fail {
                assert!(result.is_err());
            } else {
                result.unwrap();
                for index in 0..count {
                    model[start + index]
                        .copy_from_slice(&input[index * SECTOR_SIZE..(index + 1) * SECTOR_SIZE]);
                }
            }
            let mut output = vec![0u8; count * SECTOR_SIZE];
            cache.read_sectors(start as u64, &mut output).unwrap();
            for index in 0..count {
                assert_eq!(
                    &output[index * SECTOR_SIZE..(index + 1) * SECTOR_SIZE],
                    &model[start + index]
                );
            }
        }
        assert_eq!(
            cache.inner().sectors,
            model,
            "device mismatch at step {step}"
        );
    }
    cache.flush().unwrap();
    assert_eq!(cache.inner().flushes, 1);
    drop(cache);
    assert_eq!(live.get(), 0);
}

#[test]
fn run_failure_and_lru_eviction_do_not_return_stale_sectors() {
    let live = Rc::new(Cell::new(0));
    let mut device = Device::new(32);
    for (lba, sector) in device.sectors.iter_mut().enumerate() {
        sector.fill(lba as u8);
    }
    let mut cache = cached(device, 1, 16 * 4096, live.clone());
    let input = [0x77; 3 * SECTOR_SIZE];
    cache.inner_mut().fail_write = Some(cache.inner().writes + 2);
    assert!(cache.write_sectors(0, &input).is_err());
    assert_eq!(cache.inner().sectors[0], [0x77; SECTOR_SIZE]);
    assert_eq!(cache.inner().sectors[1], [1; SECTOR_SIZE]);
    cache.inner_mut().sectors[1] = [0x44; SECTOR_SIZE];
    let mut output = [0u8; SECTOR_SIZE];
    cache.read_sector(1, &mut output).unwrap();
    assert_eq!(output, [0x44; SECTOR_SIZE]);

    for lba in 0..8 {
        cache.read_sector(lba, &mut output).unwrap();
    }
    cache.read_sector(0, &mut output).unwrap();
    let before = cache.inner().reads;
    cache.read_sector(8, &mut output).unwrap();
    cache.read_sector(0, &mut output).unwrap();
    assert_eq!(cache.inner().reads, before + 1);
    cache.read_sector(1, &mut output).unwrap();
    assert_eq!(cache.inner().reads, before + 2);
    drop(cache);
    assert_eq!(live.get(), 0);
}

#[test]
fn failures_invalidate_and_memory_can_be_full() {
    let live = Rc::new(Cell::new(0));
    let mut device = Device::new(4);
    device.sectors[1] = [0x11; SECTOR_SIZE];
    let mut cache = cached(device, 2, 2 * 4096, live.clone());
    let mut output = [0u8; SECTOR_SIZE];
    cache.read_sector(1, &mut output).unwrap();
    assert_eq!(output, [0x11; SECTOR_SIZE]);
    cache.inner_mut().sectors[1] = [0x22; SECTOR_SIZE];
    cache.inner_mut().fail_write = Some(cache.inner().writes + 1);
    assert!(cache.write_sector(1, &[0x33; SECTOR_SIZE]).is_err());
    cache.inner_mut().sectors[1] = [0x44; SECTOR_SIZE];
    cache.read_sector(1, &mut output).unwrap();
    assert_eq!(output, [0x44; SECTOR_SIZE]);
    drop(cache);
    assert_eq!(live.get(), 0);

    let live = Rc::new(Cell::new(0));
    let mut cache = cached(Device::new(2), 0, 0, live);
    cache.write_sector(0, &[0x55; SECTOR_SIZE]).unwrap();
    cache.read_sector(0, &mut output).unwrap();
    assert_eq!(output, [0x55; SECTOR_SIZE]);
}
