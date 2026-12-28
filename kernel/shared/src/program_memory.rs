//! The memory of programs: the system calls for extra memory, shared pages and
//! stack growth of a running program, and what the rest of the kernel needs
//! from it. [`crate::loader`] makes it.
//!
//! Each change holds the thread and disables interrupts, so nobody else sees
//! the tables meanwhile, except at a [`PageTables::pause`]. A kernel only says
//! how to reach the tables of a program, see [`ProgramMemory`].

use crate::extra_memory::{self, PageTables, Stack, INVALID, NOT_MAPPED, NOT_USER};
use crate::pages::PAGE_SIZE;
use crate::process::Process;
use crate::runtime::{self, Target, ERROR_BUSY};

/// The kernel around the tables. Every [`Target`] has it.
pub trait Caller {
    /// Runs while no other thread runs.
    fn held<R>(operation: impl FnOnce() -> R) -> R;
    /// Runs with interrupts disabled.
    fn masked<R>(operation: impl FnOnce() -> R) -> R;
    /// The record of the running program, which stays at its place.
    fn running() -> Option<*mut Process>;
    /// Bounds of the running additional thread's registered stack.
    fn running_thread_stack() -> (u64, u64) {
        (0, 0)
    }
    fn running_id() -> u32;
    /// The record of the program with this ID.
    fn record_of(id: u32) -> Option<*mut Process>;
    /// Whether the kernel still uses some of this memory of the program.
    fn in_use(id: u32, address: u64, length: u64) -> bool;
    /// A page of zeros for the kernel, and where the kernel sees it.
    fn allocate_work_page() -> Option<(u64, *mut u8)>;
    fn free_work_page(page: u64);
}

impl<T: Target> Caller for T {
    #[inline]
    fn held<R>(operation: impl FnOnce() -> R) -> R {
        T::hold();
        let result = operation();
        T::release();
        result
    }

    #[inline]
    fn masked<R>(operation: impl FnOnce() -> R) -> R {
        let saved = T::interrupt_save();
        let result = operation();
        T::interrupt_restore(saved);
        result
    }

    fn running() -> Option<*mut Process> {
        let index = T::current_process()?;
        Some(runtime::locked::<T, _>(|table| table.record(index)))
    }

    fn running_thread_stack() -> (u64, u64) {
        if T::current_process().is_none() {
            return (0, 0);
        }
        let index = T::current_thread_process();
        runtime::locked::<T, _>(|table| table.thread_stack_bounds(index))
    }

    fn running_id() -> u32 {
        T::current_id()
    }

    fn record_of(id: u32) -> Option<*mut Process> {
        runtime::locked::<T, _>(|table| table.find(id).map(|index| table.record(index)))
    }

    fn in_use(id: u32, address: u64, length: u64) -> bool {
        runtime::user_range_busy::<T>(id, address, length)
    }

    fn allocate_work_page() -> Option<(u64, *mut u8)> {
        let page = T::allocate_page()?;
        let pointer = T::zero_page(page).then(|| T::page_pointer(page)).flatten();
        if pointer.is_none() {
            T::free_page(page);
        }
        Some((page, pointer?))
    }

    fn free_work_page(page: u64) {
        T::free_page(page);
    }
}

/// The memory of the programs of one kernel.
pub trait ProgramMemory: Caller + Sized {
    type Tables: PageTables;
    /// Runs `operation` with the tables of the program with this record.
    fn with_tables<R>(process: *mut Process, operation: impl FnOnce(&mut Self::Tables) -> R) -> R;
    /// Where the kernel sees the page which the program has at this address.
    fn loaded_page(process: &Process, address: u64) -> Option<*mut u8>;
    /// Frees all memory of a program which does not run.
    fn free_memory(process: &Process);
    /// Memory of the running program, if it may read it, or also write it.
    /// Memory of length zero is always allowed. Valid until the program
    /// changes it.
    fn user_memory(address: u64, length: usize, write: bool) -> Option<*mut [u8]>;

    /// Gives a loaded program empty pages from its `context_address` on. After a
    /// failure, [`free_memory`](Self::free_memory) frees those that it got.
    fn map_context(process: &mut Process, pages: u32) -> bool {
        let process: *mut Process = process;
        // Safety: the record stays at its place while its tables are used.
        Self::with_tables(process, |tables| {
            (0..pages).all(|index| {
                let start = unsafe { (*process).context_address };
                let mapped = tables.map(start + u64::from(index) * PAGE_SIZE, true, false);
                if mapped {
                    unsafe { (*process).context_pages += 1 };
                }
                mapped
            })
        })
    }

    /// Where the kernel sees this address of such a page.
    fn context_pointer(process: &Process, address: u64) -> Option<*mut u8> {
        let page = Self::masked(|| Self::loaded_page(process, address))?;
        // Safety: the offset stays within the page.
        Some(unsafe { page.add((address & (PAGE_SIZE - 1)) as usize) })
    }

    /// Addresses for pages that the program with this ID can share.
    fn shared_range(id: u32, pages: usize) -> Option<u64> {
        let process = Self::record_of(id)?;
        let size = (pages as u64).checked_mul(PAGE_SIZE)?;
        alone::<Self, _>(|| {
            Self::with_tables(process, |tables| {
                let area = tables.area();
                extra_memory::find_range(tables, &area, size)
            })
        })
    }

    /// Maps a shared page into the program with this ID.
    fn map_shared_page(id: u32, address: u64, page: *mut u8, writable: bool) -> bool {
        Self::record_of(id).is_some_and(|process| {
            alone::<Self, _>(|| {
                Self::with_tables(process, |tables| tables.share(address, page as u64, writable))
            })
        })
    }

    /// Removes a shared page, unless the kernel still uses it.
    fn unmap_shared_page(id: u32, address: u64) -> bool {
        Self::record_of(id).is_some_and(|process| {
            alone::<Self, _>(|| {
                !Self::in_use(id, address, PAGE_SIZE)
                    && Self::with_tables(process, |tables| tables.unshare(address))
            })
        })
    }
}

fn alone<M: Caller, R>(operation: impl FnOnce() -> R) -> R {
    M::held(|| M::masked(operation))
}

/// Lets the running program have more memory. See [`extra_memory::map`].
pub fn map<M: ProgramMemory>(length: u64) -> i64 {
    alone::<M, _>(|| {
        M::running().map_or(NOT_USER, |process| {
            M::with_tables(process, |tables| {
                let mut area = tables.area();
                let address = extra_memory::map(tables, &mut area, length);
                // Safety: the record of a running program stays at its place.
                unsafe { (*process).extra_next = area.next };
                address
            })
        })
    })
}

/// Takes extra memory of the running program back. See [`extra_memory::unmap`].
pub fn unmap<M: ProgramMemory>(address: u64, length: u64) -> i64 {
    alone::<M, _>(|| {
        if M::in_use(M::running_id(), address, length) {
            return i64::from(ERROR_BUSY);
        }
        M::running().map_or(NOT_USER, |process| {
            M::with_tables(process, |tables| {
                let area = tables.area();
                extra_memory::unmap(tables, &area, address, length)
            })
        })
    })
}

/// Closes one page of extra memory to its program.
pub fn guard<M: ProgramMemory>(address: u64) -> i64 {
    alone::<M, _>(|| {
        if M::in_use(M::running_id(), address, PAGE_SIZE) {
            return i64::from(ERROR_BUSY);
        }
        M::running().map_or(NOT_USER, |process| {
            M::with_tables(process, |tables| {
                let area = tables.area();
                if address < area.start || address >= area.end || address & (PAGE_SIZE - 1) != 0 {
                    INVALID
                } else if tables.guard(address) {
                    0
                } else {
                    NOT_MAPPED
                }
            })
        })
    })
}

/// Whether the running program has closed the page at this address with
/// [`guard`].
pub fn is_guard<M: ProgramMemory>(address: u64) -> bool {
    M::running().is_some_and(|process| {
        M::masked(|| M::with_tables(process, |tables| tables.is_guarded(address)))
    })
}

/// Bounds of the running additional thread's stack, including metadata and guard.
pub fn thread_stack_bounds<M: ProgramMemory>() -> (u64, u64) {
    M::running_thread_stack()
}

/// Gives the running program the page of stack at this address.
pub fn grow_stack<M: ProgramMemory>(address: u64) -> Stack {
    alone::<M, _>(|| {
        let (bottom, top) = thread_stack_bounds::<M>();
        let Some(process) = M::running() else { return Stack::Refused };
        M::with_tables(process, |tables| {
            extra_memory::grow_stack_in_range(tables, address, bottom, top)
        })
    })
}

#[cfg(test)]
mod tests;
