//! Fake page tables, without entries, for the tests of the shared code.

extern crate std;

use super::{Area, PageTables};
use crate::pages::PAGE_SIZE;
use crate::process::Process;
use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::vec::Vec;

/// Start of the range for extra memory.
pub const START: u64 = 0x1000_0000;
/// The lowest page of the stack, which stays closed, and seven pages above it.
pub const STACK: u64 = 0x70_0000;
const STACK_END: u64 = STACK + 8 * PAGE_SIZE;

pub struct Fake {
    /// Pages of the program itself, and whether it can write them.
    pub mapped: BTreeMap<u64, bool>,
    pub shared: BTreeSet<u64>,
    pub reserved: BTreeSet<u64>,
    pub guarded: BTreeSet<u64>,
    pub foreign: BTreeSet<u64>,
    /// How many pages of the program fit in memory.
    pub limit: Option<usize>,
    pub unmaps: Vec<u64>,
    /// Mapped and counted pages at each pause.
    pub pauses: Vec<(usize, u64)>,
    pub process: *mut Process,
}

impl Fake {
    pub fn new() -> Self {
        Self {
            mapped: BTreeMap::new(),
            shared: BTreeSet::new(),
            reserved: BTreeSet::new(),
            guarded: BTreeSet::new(),
            foreign: BTreeSet::new(),
            limit: None,
            unmaps: Vec::new(),
            pauses: Vec::new(),
            process: Box::leak(Box::new(Process::EMPTY)),
        }
    }

    pub fn counted(&self) -> u64 {
        unsafe { (*self.process).extra_pages }
    }
}

fn page(address: u64) -> u64 {
    address & !(PAGE_SIZE - 1)
}

impl PageTables for Fake {
    fn record(&mut self) -> *mut Process {
        self.process
    }

    fn area(&mut self) -> Area {
        let next = unsafe { (*self.process).extra_next };
        Area { start: START, end: START + 16 * PAGE_SIZE, next, memory: 16 * PAGE_SIZE }
    }

    fn is_free(&mut self, address: u64) -> bool {
        let page = page(address);
        !self.mapped.contains_key(&page)
            && !self.shared.contains(&page)
            && !self.reserved.contains(&page)
            && !self.foreign.contains(&page)
    }

    fn is_mapped(&mut self, address: u64) -> bool {
        self.mapped.contains_key(&page(address)) || self.shared.contains(&page(address))
    }

    fn map(&mut self, address: u64, writable: bool, _executable: bool) -> bool {
        let page = page(address);
        if self.limit.is_some_and(|limit| self.mapped.len() >= limit)
            || (!self.is_free(address) && !self.reserved.contains(&page))
        {
            return false;
        }
        self.reserved.remove(&page);
        self.mapped.insert(page, writable);
        true
    }

    fn unmap(&mut self, address: u64) -> bool {
        if self.mapped.remove(&page(address)).is_none() {
            return false;
        }
        self.guarded.remove(&page(address));
        self.unmaps.push(page(address));
        true
    }

    fn share(&mut self, address: u64, _page: u64, _writable: bool) -> bool {
        self.is_free(address) && self.shared.insert(page(address))
    }

    fn unshare(&mut self, address: u64) -> bool {
        self.shared.remove(&page(address))
    }

    fn guard(&mut self, address: u64) -> bool {
        if !self.mapped.contains_key(&page(address)) {
            return false;
        }
        self.guarded.insert(page(address));
        true
    }

    fn is_guarded(&mut self, address: u64) -> bool {
        self.guarded.contains(&page(address))
    }

    fn is_shared(&mut self, address: u64) -> bool {
        self.shared.contains(&page(address))
    }

    fn reserve(&mut self, address: u64) -> bool {
        self.is_free(address) && self.reserved.insert(page(address))
    }

    fn unreserve(&mut self, address: u64) -> bool {
        self.reserved.remove(&page(address))
    }

    fn is_reserved(&mut self, address: u64) -> bool {
        self.reserved.contains(&page(address))
    }

    fn may_access(&mut self, address: u64, write: bool) -> bool {
        !self.is_guarded(address)
            && self.mapped.get(&page(address)).is_some_and(|&writable| writable || !write)
    }

    fn is_stack(&mut self, address: u64) -> bool {
        (STACK + PAGE_SIZE..STACK_END).contains(&address)
    }

    fn has_stack_page(&mut self, address: u64) -> bool {
        self.mapped.contains_key(&page(address))
    }

    fn pause(&mut self) {
        self.pauses.push((self.mapped.len(), self.counted()));
    }
}
