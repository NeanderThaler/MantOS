#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::alloc::{AllocError, Allocator, GlobalAlloc, Layout};
use core::mem::MaybeUninit;
use core::panic::PanicInfo;
use core::ptr::{null_mut, read_volatile, write_volatile, NonNull};

const ARENA_SIZE: usize = 4096;
const ARENA_ALIGN: usize = 4096;
const VALUES: usize = 32;

#[repr(align(4096))]
struct Arena([u8; ARENA_SIZE]);

// This single-threaded probe never reclaims arena storage.
static mut ARENA: Arena = Arena([0; ARENA_SIZE]);
static mut USED: usize = 0;

struct ArenaAllocator;

#[global_allocator]
static ALLOCATOR: ArenaAllocator = ArenaAllocator;

unsafe impl GlobalAlloc for ArenaAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > ARENA_ALIGN {
            return null_mut();
        }

        let used = core::ptr::addr_of!(USED).read();
        let mask = layout.align() - 1;
        let offset = match used.checked_add(mask) {
            Some(value) => value & !mask,
            None => return null_mut(),
        };
        let end = match offset.checked_add(layout.size()) {
            Some(value) => value,
            None => return null_mut(),
        };
        if end > ARENA_SIZE {
            return null_mut();
        }

        let address = core::ptr::addr_of_mut!(ARENA.0)
            .cast::<u8>()
            .wrapping_add(offset);
        core::ptr::addr_of_mut!(USED).write(end);
        address
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = self.alloc(layout);
        if !pointer.is_null() {
            for index in 0..layout.size() {
                write_volatile(pointer.add(index), 0);
            }
        }
        pointer
    }

    unsafe fn dealloc(&self, _pointer: *mut u8, _layout: Layout) {}

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_layout = match Layout::from_size_align(new_size, layout.align()) {
            Ok(layout) => layout,
            Err(_) => return null_mut(),
        };
        let new_pointer = self.alloc(new_layout);
        if new_pointer.is_null() {
            return null_mut();
        }

        let count = layout.size().min(new_size);
        for index in 0..count {
            let byte = read_volatile(pointer.cast::<MaybeUninit<u8>>().add(index));
            write_volatile(new_pointer.cast::<MaybeUninit<u8>>().add(index), byte);
        }
        self.dealloc(pointer, layout);
        new_pointer
    }
}

unsafe impl Allocator for ArenaAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let pointer = unsafe { GlobalAlloc::alloc(self, layout) };
        let pointer = NonNull::new(pointer).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(pointer, layout.size()))
    }

    unsafe fn deallocate(&self, pointer: NonNull<u8>, layout: Layout) {
        unsafe { GlobalAlloc::dealloc(self, pointer.as_ptr(), layout) }
    }

    unsafe fn grow(
        &self,
        pointer: NonNull<u8>,
        old_layout: Layout,
        new_layout: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        if old_layout.align() == new_layout.align() {
            let layout = Layout::from_size_align(new_layout.size(), old_layout.align())
                .map_err(|_| AllocError)?;
            let new_pointer =
                unsafe { GlobalAlloc::realloc(self, pointer.as_ptr(), old_layout, layout.size()) };
            let new_pointer = NonNull::new(new_pointer).ok_or(AllocError)?;
            return Ok(NonNull::slice_from_raw_parts(new_pointer, layout.size()));
        }

        let new_pointer = self.allocate(new_layout)?;
        let new_bytes = new_pointer.as_ptr() as *mut u8;
        unsafe {
            for index in 0..old_layout.size() {
                let byte = read_volatile(pointer.as_ptr().cast::<MaybeUninit<u8>>().add(index));
                write_volatile(new_bytes.cast::<MaybeUninit<u8>>().add(index), byte);
            }
            self.deallocate(pointer, old_layout);
        }
        Ok(new_pointer)
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}

#[no_mangle]
pub extern "C" fn _start() -> usize {
    let mut values: Vec<u64, ArenaAllocator> = Vec::new_in(ArenaAllocator);
    for value in 0..VALUES {
        if values.try_reserve(1).is_err() {
            return 1;
        }
        unsafe {
            let end = values.as_mut_ptr().add(values.len());
            write_volatile(end, value as u64 + 11);
            values.set_len(values.len() + 1);
        }
    }

    if values.len() != VALUES || values.capacity() < VALUES {
        return 2;
    }
    for index in 0..VALUES {
        let expected = index as u64 + 11;
        let actual = unsafe { read_volatile(values.as_ptr().add(index)) };
        if actual != expected {
            return 3;
        }
    }
    73
}
