//! Memory for `alloc`: small sizes share pages, large ones have pages of their own.
//!
//! A run is four pages with blocks of one size. The end of each page holds the
//! address of its run, so that a freed block finds it.

use core::alloc::Layout;
#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
use core::alloc::GlobalAlloc;
use core::ptr::{null_mut, write, write_bytes};

const PAGE_SIZE: usize = 4096;
const RUN_PAGES: usize = 4;
const RUN_HEADER: usize = 64;
const PAGE_HEADER: usize = 16;
const CLASS_COUNT: usize = 8;

pub(crate) trait Memory {
    fn map(&mut self, length: usize) -> Option<usize>;
    fn unmap(&mut self, address: usize, length: usize) -> bool;
    fn zeroed(&self) -> bool {
        true
    }
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
struct Syscalls;

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
impl Memory for Syscalls {
    fn map(&mut self, length: usize) -> Option<usize> {
        let address = crate::memory_map(length);
        (address > 0).then_some(address as usize)
    }

    fn unmap(&mut self, address: usize, length: usize) -> bool {
        crate::memory_unmap(address, length) == 0
    }
}

#[repr(C)]
struct PageHeader {
    run: *mut Run,
}

#[repr(C)]
struct Run {
    /// Neighbors in the list of runs with free blocks.
    previous: *mut Run,
    next: *mut Run,
    free: *mut u8,
    free_count: usize,
    capacity: usize,
    class: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LargeHeader {
    base: usize,
    length: usize,
}

const _: () = assert!(core::mem::size_of::<Run>() <= RUN_HEADER);

pub(crate) struct Heap<M> {
    memory: M,
    /// Runs with free blocks.
    available: [*mut Run; CLASS_COUNT],
    /// One run without used blocks is kept for each size, the others go back.
    empty: [*mut Run; CLASS_COUNT],
    map_calls: usize,
    unmap_calls: usize,
}

impl<M: Memory> Heap<M> {
    pub(crate) const fn new(memory: M) -> Self {
        Self {
            memory,
            available: [null_mut(); CLASS_COUNT],
            empty: [null_mut(); CLASS_COUNT],
            map_calls: 0,
            unmap_calls: 0,
        }
    }

    fn map(&mut self, length: usize) -> Option<usize> {
        self.map_calls += 1;
        self.memory.map(length)
    }

    fn unmap(&mut self, address: usize, length: usize) -> bool {
        self.unmap_calls += 1;
        self.memory.unmap(address, length)
    }

    fn small_class(layout: &Layout) -> Option<usize> {
        if layout.align() > 2048 {
            return None;
        }
        let Some(mut class) = layout.size().max(1).checked_next_power_of_two() else {
            return None;
        };
        class = class.max(16);
        if class > 2048 {
            return None;
        }
        class = class.max(layout.align());
        Some(class.trailing_zeros() as usize - 4)
    }

    fn class_size(index: usize) -> usize {
        16 << index
    }

    fn align_up(value: usize, alignment: usize) -> Option<usize> {
        value
            .checked_add(alignment - 1)
            .map(|value| value & !(alignment - 1))
    }

    fn page_header(page: usize) -> *mut PageHeader {
        (page + PAGE_SIZE - PAGE_HEADER) as *mut PageHeader
    }

    fn run_for(pointer: *mut u8) -> *mut Run {
        let page = pointer as usize & !(PAGE_SIZE - 1);
        unsafe { (*Self::page_header(page)).run }
    }

    fn insert_available(&mut self, run: *mut Run) {
        let class = unsafe { (*run).class };
        unsafe {
            (*run).previous = null_mut();
            (*run).next = self.available[class];
            if !self.available[class].is_null() {
                (*self.available[class]).previous = run;
            }
            self.available[class] = run;
        }
    }

    fn remove_available(&mut self, run: *mut Run) {
        let class = unsafe { (*run).class };
        unsafe {
            let previous = (*run).previous;
            let next = (*run).next;
            if previous.is_null() {
                self.available[class] = next;
            } else {
                (*previous).next = next;
            }
            if !next.is_null() {
                (*next).previous = previous;
            }
        }
    }

    fn new_run(&mut self, class: usize) -> *mut Run {
        let base = match self.map(RUN_PAGES * PAGE_SIZE) {
            Some(base) => base,
            None => return null_mut(),
        };
        let run = base as *mut Run;
        let size = Self::class_size(class);
        unsafe {
            write(run, Run {
                previous: null_mut(),
                next: null_mut(),
                free: null_mut(),
                free_count: 0,
                capacity: 0,
                class,
            });
            for page_index in 0..RUN_PAGES {
                let page = base + page_index * PAGE_SIZE;
                write(Self::page_header(page), PageHeader { run });
                let start = if page_index == 0 {
                    Self::align_up(base + RUN_HEADER, size).unwrap()
                } else {
                    page
                };
                let end = page + PAGE_SIZE - PAGE_HEADER;
                let mut block = start;
                while block + size <= end {
                    (*(block as *mut *mut u8)) = (*run).free;
                    (*run).free = block as *mut u8;
                    (*run).free_count += 1;
                    (*run).capacity += 1;
                    block += size;
                }
            }
        }
        self.insert_available(run);
        run
    }

    fn allocate_small(&mut self, class: usize) -> *mut u8 {
        if self.available[class].is_null() && self.new_run(class).is_null() {
            return null_mut();
        }
        let run = self.available[class];
        unsafe {
            let pointer = (*run).free;
            (*run).free = *(pointer as *mut *mut u8);
            (*run).free_count -= 1;
            if self.empty[class] == run {
                self.empty[class] = null_mut();
            }
            if (*run).free_count == 0 {
                self.remove_available(run);
            }
            pointer
        }
    }

    fn allocate_large(&mut self, layout: &Layout) -> *mut u8 {
        let size = layout.size().max(1);
        let header = core::mem::size_of::<LargeHeader>();
        let needed = match size
            .checked_add(header)
            .and_then(|value| value.checked_add(layout.align() - 1))
        {
            Some(value) => value,
            None => return null_mut(),
        };
        let length = match needed.checked_add(PAGE_SIZE - 1) {
            Some(value) => value & !(PAGE_SIZE - 1),
            None => return null_mut(),
        };
        let base = match self.map(length) {
            Some(base) => base,
            None => return null_mut(),
        };
        let user = match Self::align_up(base + header, layout.align()) {
            Some(user) => user,
            None => {
                self.unmap(base, length);
                return null_mut();
            }
        };
        if user.checked_add(size).is_none_or(|end| end > base + length) {
            self.unmap(base, length);
            return null_mut();
        }
        unsafe {
            write((user - header) as *mut LargeHeader, LargeHeader { base, length });
        }
        user as *mut u8
    }

    pub(crate) fn allocate(&mut self, layout: &Layout) -> *mut u8 {
        match Self::small_class(layout) {
            Some(class) => self.allocate_small(class),
            None => self.allocate_large(layout),
        }
    }

    pub(crate) fn allocate_zeroed(&mut self, layout: &Layout) -> *mut u8 {
        let small = Self::small_class(layout).is_some();
        let pointer = self.allocate(layout);
        if pointer.is_null() {
            return pointer;
        }
        if small || !self.memory.zeroed() {
            unsafe { write_bytes(pointer, 0, layout.size()) };
        }
        pointer
    }

    pub(crate) fn deallocate(&mut self, pointer: *mut u8, layout: &Layout) {
        if let Some(class) = Self::small_class(layout) {
            let run = Self::run_for(pointer);
            unsafe {
                debug_assert_eq!((*run).class, class);
                let was_full = (*run).free_count == 0;
                *(pointer as *mut *mut u8) = (*run).free;
                (*run).free = pointer;
                (*run).free_count += 1;
                if was_full {
                    self.insert_available(run);
                }
                if (*run).free_count == (*run).capacity {
                    if self.empty[class].is_null() {
                        self.empty[class] = run;
                    } else {
                        self.remove_available(run);
                        self.unmap(run as usize, RUN_PAGES * PAGE_SIZE);
                    }
                }
            }
        } else {
            let header = core::mem::size_of::<LargeHeader>();
            let header = unsafe { *(pointer.sub(header) as *const LargeHeader) };
            self.unmap(header.base, header.length);
        }
    }

    pub(crate) fn reallocate(&mut self, pointer: *mut u8, layout: &Layout, new_size: usize) -> *mut u8 {
        let old_class = Self::small_class(layout);
        let new_layout = match Layout::from_size_align(new_size, layout.align()) {
            Ok(layout) => layout,
            Err(_) => return null_mut(),
        };
        let new_class = Self::small_class(&new_layout);
        if old_class.is_some() && old_class == new_class {
            return pointer;
        }
        if old_class.is_none() && new_class.is_none() {
            let header = core::mem::size_of::<LargeHeader>();
            let old = unsafe { *(pointer.sub(header) as *const LargeHeader) };
            let space = old.length - (pointer as usize - old.base);
            // A piece that became much smaller moves, and gives its pages back.
            if new_size <= space && new_size > space / 2 {
                return pointer;
            }
        }
        let new_pointer = self.allocate(&new_layout);
        if new_pointer.is_null() {
            return if new_size <= layout.size() { pointer } else { null_mut() };
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                pointer,
                new_pointer,
                layout.size().min(new_size),
            );
            self.deallocate(pointer, layout);
        }
        new_pointer
    }
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
static mut HEAP: Heap<Syscalls> = Heap::new(Syscalls);

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
static HEAP_LOCK: crate::thread::Mutex<()> = crate::thread::Mutex::new(());

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
struct GlobalAllocator;

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
fn with_heap<R>(f: impl FnOnce(&mut Heap<Syscalls>) -> R) -> R {
    if crate::thread::threaded() {
        let _guard = HEAP_LOCK.lock();
        let heap = unsafe { &mut *core::ptr::addr_of_mut!(HEAP) };
        f(heap)
    } else {
        let heap = unsafe { &mut *core::ptr::addr_of_mut!(HEAP) };
        f(heap)
    }
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
pub fn stats() -> (usize, usize) {
    with_heap(|heap| (heap.map_calls, heap.unmap_calls))
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
unsafe impl GlobalAlloc for GlobalAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        with_heap(|heap| heap.allocate(&layout))
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        with_heap(|heap| heap.allocate_zeroed(&layout))
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        with_heap(|heap| heap.deallocate(pointer, &layout));
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        with_heap(|heap| heap.reallocate(pointer, &layout, new_size))
    }
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: GlobalAllocator = GlobalAllocator;

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
struct Message {
    bytes: [u8; 128],
    length: usize,
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
impl core::fmt::Write for Message {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let count = text.len().min(self.bytes.len() - self.length);
        self.bytes[self.length..self.length + count].copy_from_slice(&text.as_bytes()[..count]);
        self.length += count;
        Ok(())
    }
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut message = Message { bytes: [0; 128], length: 0 };
    let _ = core::fmt::Write::write_fmt(&mut message, format_args!("{}", info.message()));
    let text = &message.bytes[..message.length];
    if text.windows(b"memory allocation".len()).any(|part| part == b"memory allocation")
        || text.windows(b"allocation failed".len()).any(|part| part == b"allocation failed")
    {
        crate::write_str("alloc: out of memory\n");
    } else {
        crate::write_str("program panic\n");
    }
    crate::exit(1)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::alloc::{alloc as host_alloc, dealloc as host_dealloc};
    use std::collections::BTreeMap;
    use std::vec::Vec;

    struct Mock {
        mapped: BTreeMap<usize, usize>,
        limit: Option<usize>,
        zeroed: bool,
        maps: usize,
        unmaps: usize,
    }

    impl Mock {
        fn new() -> Self {
            Self {
                mapped: BTreeMap::new(),
                limit: None,
                zeroed: true,
                maps: 0,
                unmaps: 0,
            }
        }
    }

    impl Memory for Mock {
        fn map(&mut self, length: usize) -> Option<usize> {
            let length = length.next_multiple_of(PAGE_SIZE);
            let used: usize = self.mapped.values().sum();
            if self.limit.is_some_and(|limit| used + length > limit) {
                return None;
            }
            let layout = Layout::from_size_align(length, PAGE_SIZE).unwrap();
            let pointer = unsafe { host_alloc(layout) } as usize;
            if pointer == 0 {
                return None;
            }
            if !self.zeroed {
                unsafe { write_bytes(pointer as *mut u8, 0xa5, length) };
            } else {
                unsafe { write_bytes(pointer as *mut u8, 0, length) };
            }
            self.mapped.insert(pointer, length);
            self.maps += 1;
            Some(pointer)
        }

        fn unmap(&mut self, address: usize, length: usize) -> bool {
            if self.mapped.get(&address) != Some(&length) {
                return false;
            }
            self.mapped.remove(&address);
            unsafe { host_dealloc(address as *mut u8, Layout::from_size_align(length, PAGE_SIZE).unwrap()) };
            self.unmaps += 1;
            true
        }

        fn zeroed(&self) -> bool {
            self.zeroed
        }
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            for (address, length) in core::mem::take(&mut self.mapped) {
                unsafe { host_dealloc(address as *mut u8, Layout::from_size_align(length, PAGE_SIZE).unwrap()) };
            }
        }
    }

    fn assert_only_empty_runs(heap: &Heap<Mock>) {
        let kept = heap.empty.iter().filter(|run| !run.is_null()).count();
        assert_eq!(heap.memory.mapped.len(), kept);
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[test]
    fn small_blocks_are_aligned_reused_and_runs_are_returned() {
        let mut heap = Heap::new(Mock::new());
        let first = heap.allocate(&layout(16, 16));
        let second = heap.allocate(&layout(16, 16));
        assert!(!first.is_null() && !second.is_null());
        assert_eq!(first as usize % 16, 0);
        assert_eq!(second as usize % 16, 0);
        assert_ne!(first, second);
        heap.deallocate(first, &layout(16, 16));
        heap.deallocate(second, &layout(16, 16));
        assert_eq!(heap.memory.mapped.len(), 1);
        let again = heap.allocate(&layout(16, 16));
        assert!(!again.is_null());
        heap.deallocate(again, &layout(16, 16));
        assert_eq!(heap.memory.mapped.len(), 1);
        assert_only_empty_runs(&heap);
    }

    #[test]
    fn alignment_realloc_contents_and_large_unmap_work() {
        let mut heap = Heap::new(Mock::new());
        let small = heap.allocate(&layout(100, 128));
        assert_eq!(small as usize % 128, 0);
        unsafe { write_bytes(small, 0x5a, 100) };
        let grown = heap.reallocate(small, &layout(100, 128), 100);
        assert_eq!(grown, small);
        assert!(unsafe { core::slice::from_raw_parts(grown, 100) }.iter().all(|byte| *byte == 0x5a));
        heap.deallocate(grown, &layout(100, 128));

        let large = heap.allocate(&layout(5000, 4096));
        assert_eq!(large as usize % 4096, 0);
        unsafe { write_bytes(large, 0x3c, 5000) };
        let stayed = heap.reallocate(large, &layout(5000, 4096), 8000);
        assert_eq!(stayed, large);
        let moved = heap.reallocate(stayed, &layout(8000, 4096), 20_000);
        assert!(!moved.is_null());
        assert!(unsafe { core::slice::from_raw_parts(moved, 4000) }.iter().all(|byte| *byte == 0x3c));
        heap.deallocate(moved, &layout(20_000, 4096));
        assert!(heap.memory.unmaps >= 2);
        assert_only_empty_runs(&heap);
    }

    #[test]
    fn a_large_piece_that_shrinks_gives_pages_back() {
        let mut heap = Heap::new(Mock::new());
        let large = heap.allocate(&layout(1 << 20, 8));
        unsafe { write_bytes(large, 0x77, 1 << 20) };
        let small = heap.reallocate(large, &layout(1 << 20, 8), 10_000);
        assert!(heap.memory.mapped.values().sum::<usize>() <= 4 * PAGE_SIZE);
        assert!(unsafe { core::slice::from_raw_parts(small, 10_000) }.iter().all(|byte| *byte == 0x77));
        // Without memory for the move it stays where it is.
        heap.memory.limit = Some(0);
        assert_eq!(heap.reallocate(small, &layout(10_000, 8), 100), small);
    }

    #[test]
    fn zeroed_and_out_of_memory_are_explicit() {
        let mut heap = Heap::new(Mock::new());
        heap.memory.zeroed = false;
        let pointer = heap.allocate_zeroed(&layout(5000, 4096));
        assert!(!pointer.is_null());
        assert!(unsafe { core::slice::from_raw_parts(pointer, 5000) }.iter().all(|byte| *byte == 0));
        heap.deallocate(pointer, &layout(5000, 4096));
        heap.memory.limit = Some(PAGE_SIZE);
        assert!(heap.allocate(&layout(16, 16)).is_null());
        assert!(heap.allocate(&layout(5000, 4096)).is_null());
    }

    #[test]
    fn ten_megabyte_small_workload_returns_empty_runs() {
        let mut heap = Heap::new(Mock::new());
        let layout = layout(1024, 8);
        let mut pointers = Vec::new();
        for _ in 0..10_000 {
            let pointer = heap.allocate(&layout);
            assert!(!pointer.is_null());
            pointers.push(pointer);
        }
        for pointer in pointers {
            heap.deallocate(pointer, &layout);
        }
        assert_eq!(heap.memory.mapped.len(), 1);
        assert_eq!(heap.memory.mapped.values().sum::<usize>(), RUN_PAGES * PAGE_SIZE);
        assert!(heap.memory.unmaps > 0);
    }

    #[derive(Clone)]
    struct Entry {
        layout: Layout,
        bytes: Vec<u8>,
    }

    #[test]
    fn random_operations_match_a_model() {
        let mut heap = Heap::new(Mock::new());
        let mut model = BTreeMap::<usize, Entry>::new();
        let mut random = 0x1234_5678u64;
        for step in 0..20_000 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let action = random % 3;
            if action == 0 || model.is_empty() {
                let size = (random as usize % 9000).max(1);
                let align = 1usize << ((random >> 32) % 14);
                let layout = layout(size, align);
                let pointer = heap.allocate(&layout);
                if pointer.is_null() {
                    continue;
                }
                assert_eq!(pointer as usize % align, 0);
                let start = pointer as usize;
                let end = start + size;
                assert!(model.keys().all(|other| {
                    let entry = &model[other];
                    end <= *other || start >= *other + entry.layout.size()
                }));
                let bytes: Vec<u8> = (0..size).map(|index| (index as u8).wrapping_add(step as u8)).collect();
                unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, size) };
                model.insert(start, Entry { layout, bytes });
            } else if action == 1 {
                let index = (random as usize) % model.len();
                let key = *model.keys().nth(index).unwrap();
                let mut entry = model.remove(&key).unwrap();
                let new_size = (random as usize % 9000).max(1);
                let pointer = heap.reallocate(key as *mut u8, &entry.layout, new_size);
                if pointer.is_null() {
                    model.insert(key, entry);
                    continue;
                }
                assert_eq!(pointer as usize % entry.layout.align(), 0);
                let copied = entry.layout.size().min(new_size);
                assert_eq!(unsafe { core::slice::from_raw_parts(pointer, copied) }, &entry.bytes[..copied]);
                entry.bytes.resize(new_size, 0);
                for (index, byte) in entry.bytes.iter_mut().enumerate().skip(copied) {
                    *byte = index as u8;
                    unsafe { pointer.add(index).write(*byte) };
                }
                entry.layout = layout(new_size, entry.layout.align());
                model.insert(pointer as usize, entry);
            } else {
                let index = (random as usize) % model.len();
                let key = *model.keys().nth(index).unwrap();
                let entry = model.remove(&key).unwrap();
                heap.deallocate(key as *mut u8, &entry.layout);
            }
        }
        for (pointer, entry) in model {
            heap.deallocate(pointer as *mut u8, &entry.layout);
        }
        assert_only_empty_runs(&heap);
    }
}
