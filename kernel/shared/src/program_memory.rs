//! What the kernel does with the memory of a program while it runs: the system
//! calls for extra memory, shared pages and stack growth.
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
    fn running_id() -> u32;
    /// The record of the program with this ID.
    fn record_of(id: u32) -> Option<*mut Process>;
    /// Whether the kernel still uses some of this memory of the program.
    fn in_use(id: u32, address: u64, length: u64) -> bool;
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

    fn running_id() -> u32 {
        T::current_id()
    }

    fn record_of(id: u32) -> Option<*mut Process> {
        runtime::locked::<T, _>(|table| table.find(id).map(|index| table.record(index)))
    }

    fn in_use(id: u32, address: u64, length: u64) -> bool {
        runtime::user_range_busy::<T>(id, address, length)
    }
}

/// The memory of the programs of one kernel.
pub trait ProgramMemory: Caller {
    type Tables: PageTables;
    /// Runs `operation` with the tables of the program with this record.
    fn with_tables<R>(process: *mut Process, operation: impl FnOnce(&mut Self::Tables) -> R) -> R;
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

/// Addresses for pages that the program with this ID can share.
pub fn shared_range<M: ProgramMemory>(id: u32, pages: usize) -> Option<u64> {
    let process = M::record_of(id)?;
    let size = (pages as u64).checked_mul(PAGE_SIZE)?;
    alone::<M, _>(|| {
        M::with_tables(process, |tables| {
            let area = tables.area();
            extra_memory::find_range(tables, &area, size)
        })
    })
}

/// Maps a shared page into the program with this ID.
pub fn map_shared<M: ProgramMemory>(id: u32, address: u64, page: u64, writable: bool) -> bool {
    M::record_of(id).is_some_and(|process| {
        alone::<M, _>(|| M::with_tables(process, |tables| tables.share(address, page, writable)))
    })
}

/// Removes a shared page, unless the kernel still uses it.
pub fn unmap_shared<M: ProgramMemory>(id: u32, address: u64) -> bool {
    M::record_of(id).is_some_and(|process| {
        alone::<M, _>(|| {
            !M::in_use(id, address, PAGE_SIZE)
                && M::with_tables(process, |tables| tables.unshare(address))
        })
    })
}

/// Gives the running program the page of stack at this address.
pub fn grow_stack<M: ProgramMemory>(address: u64) -> Stack {
    alone::<M, _>(|| {
        M::running().map_or(Stack::Refused, |process| {
            M::with_tables(process, |tables| extra_memory::grow_stack(tables, address))
        })
    })
}

#[cfg(test)]
mod tests;
