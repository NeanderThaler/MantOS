//! The process table: starting, waiting for, ending and stopping processes.
//!
//! The table only keeps records. The target loads programs, frees their memory
//! and blocks threads. It calls every method with interrupts disabled.
//!
//! A process that ends is recorded here a moment before its thread stops. Its
//! memory may be freed only after that, so methods that lead to freeing ask the
//! target with `stopped` whether the thread of a process has ended.

use core::cell::Cell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::pages::PAGE_SIZE;
use crate::sched::{State, FIRST_PROCESS_THREAD, MAX_PROCESSES};
use crate::table::Table;

/// Startup files use a small fixed array; launch text is bounded by bytes instead.
pub const MAX_ARGUMENTS: usize = 128;
pub const ARGUMENT_BYTES: usize = 64 * 1024;
pub const WORKING_DIRECTORY_CAPACITY: usize = 512;
pub const EXECUTABLE_PATH_CAPACITY: usize = 512;

/// Pages for the working directory, arguments, environment and executable path,
/// which follow each other without gaps.
pub fn context_pages(arguments: usize, environment: usize) -> u32 {
    (EXECUTABLE_PATH_CAPACITY + WORKING_DIRECTORY_CAPACITY + arguments + environment)
        .div_ceil(PAGE_SIZE as usize) as u32
}

/// Makes an executable path absolute and removes dot segments without allocating.
pub fn normalize_executable_path(
    path: &str,
    working_directory: &str,
    output: &mut [u8; EXECUTABLE_PATH_CAPACITY],
) -> Option<usize> {
    if path.is_empty() || (!path.starts_with('/') && !working_directory.starts_with('/')) {
        return None;
    }
    output[0] = b'/';
    let mut length = 1usize;
    let prefix = if path.starts_with('/') { "" } else { working_directory };
    for component in prefix.split('/').chain(path.split('/')) {
        match component {
            "" | "." => {}
            ".." => {
                while length > 1 && output[length - 1] != b'/' {
                    length -= 1;
                }
                if length > 1 {
                    length -= 1;
                }
            }
            component => {
                let separator = usize::from(length > 1);
                let end = length.checked_add(separator + component.len())?;
                if end >= output.len() {
                    return None;
                }
                if separator != 0 {
                    output[length] = b'/';
                    length += 1;
                }
                output[length..end].copy_from_slice(component.as_bytes());
                length = end;
            }
        }
    }
    Some(length)
}

/// Longest name of a process. Longer ones are cut off.
pub const NAME_CAPACITY: usize = 16;

/// Exit status of a process stopped by a CPU fault, on every architecture.
pub const EXIT_FAULT: i32 = 139;
/// Exit status of a process stopped with Ctrl+C.
pub const EXIT_INTERRUPT: i32 = 130;

/// Why a process ended. Call 126 returns the numbers.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    Exited = 1,
    Killed = 2,
    Fault = 3,
    Interrupt = 4,
}

/// The terminal of a process that outlived it by closing it itself.
pub const TERMINAL_CLOSED: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    NotFound,
    /// The caller itself, or a process that another thread already waits for.
    Busy,
}

#[derive(Clone, Copy)]
pub struct Process {
    pub id: u32,
    /// Zero for the first thread, otherwise the link of its program record.
    pub program: u32,
    pub state: State,
    /// Zero for a process started by the kernel.
    pub parent_id: u32,
    pub exit_status: i32,
    pub cpu_ticks: u64,
    /// Whether this program takes Ctrl+C through `SYS_INTERRUPTED`.
    pub interruptible: bool,
    /// Whether an unanswered Ctrl+C is waiting for the program.
    pub interrupted: bool,
    /// The startup command and its start time, or `None` for a user program.
    pub startup: Option<(&'static str, u64)>,
    /// The terminal used as console, or 0 for the text console.
    pub terminal: u64,
    /// Standard streams: 0 is the console, other values are pipe or file ends.
    pub input: u32,
    pub output: u32,
    pub error: u32,
    /// Nonzero for all programs in one pipeline.
    pub pipeline: u32,
    /// Whether it was told about a Ctrl+C, and so may end because of that.
    pub interrupt_seen: bool,
    /// It uses a driver that must not be left in the middle of an operation.
    pub busy: bool,
    /// Whether an additional thread has ever existed in this program.
    pub threaded: bool,
    /// The status and reason of its end, or with which it ends as soon as it is no
    /// longer busy.
    pub ending: Option<(i32, EndReason)>,
    /// Its page tables, as the target describes them.
    pub page_directory: u64,
    pub image_pages: u32,
    pub stack_pages: u32,
    pub page_table_pages: u32,
    pub stack_top: u64,
    pub context_address: u64,
    pub context_pages: u32,
    pub arguments: Arguments,
    /// Pages that it got after its start, and where to look for the next ones.
    pub extra_pages: u64,
    pub extra_next: u64,
    /// Pages owned by shared objects created by this process.
    pub shared_pages: u64,
    /// Opaque heads of this process's message handles, requests and services.
    pub message_handles: usize,
    pub message_requests: usize,
    pub message_services: usize,
    /// See [`Process::name`]. Unused bytes at the end are zero.
    pub name: [u8; NAME_CAPACITY],
}

impl Process {
    pub const EMPTY: Self = Self {
        id: 0,
        program: 0,
        state: State::Empty,
        parent_id: 0,
        exit_status: 0,
        cpu_ticks: 0,
        interruptible: false,
        interrupted: false,
        startup: None,
        terminal: 0,
        input: 0,
        output: 0,
        error: 0,
        pipeline: 0,
        interrupt_seen: false,
        busy: false,
        threaded: false,
        ending: None,
        page_directory: 0,
        image_pages: 0,
        stack_pages: 0,
        page_table_pages: 0,
        stack_top: 0,
        context_address: 0,
        context_pages: 0,
        arguments: Arguments::EMPTY,
        extra_pages: 0,
        extra_next: 0,
        shared_pages: 0,
        message_handles: 0,
        message_requests: 0,
        message_services: 0,
        name: [0; NAME_CAPACITY],
    };

    /// The file name of the program in small letters.
    pub fn name(&self) -> &[u8] {
        let length = self.name.iter().position(|byte| *byte == 0);
        &self.name[..length.unwrap_or(NAME_CAPACITY)]
    }

    /// Memory of the program, its stack and its page tables.
    pub fn memory_bytes(&self) -> u64 {
        let start = u64::from(self.image_pages)
            .saturating_add(u64::from(self.stack_pages))
            .saturating_add(u64::from(self.page_table_pages))
            .saturating_add(u64::from(self.context_pages));
        start
            .saturating_add(self.extra_pages)
            .saturating_add(self.shared_pages)
            .saturating_mul(PAGE_SIZE)
    }
}

fn name_of(path: &str) -> [u8; NAME_CAPACITY] {
    let file = path.rsplit('/').next().unwrap_or(path);
    let mut name = [0; NAME_CAPACITY];
    for (target, byte) in name.iter_mut().zip(file.bytes()) {
        *target = byte.to_ascii_lowercase();
    }
    name
}

#[derive(Clone, Copy)]
pub struct Streams {
    pub input: u32,
    pub output: u32,
    pub error: u32,
    pub pipeline: u32,
}

#[derive(Clone, Copy)]
pub struct Arguments {
    pub address: u64,
    pub count: u32,
    pub environment_address: u64,
    pub environment_count: u32,
    pub directory_length: u32,
}

impl Arguments {
    pub const EMPTY: Self = Self {
        address: 0,
        count: 0,
        environment_address: 0,
        environment_count: 0,
        directory_length: 0,
    };

    pub fn fit(arguments: &[&str]) -> bool {
        arguments.len() <= u32::MAX as usize
            && arguments.iter().try_fold(0usize, |total, argument| {
                total.checked_add(argument.len()).and_then(|total| total.checked_add(1))
            }).is_some_and(|total| total <= ARGUMENT_BYTES)
    }

    pub fn count(&self) -> usize {
        self.count as usize
    }

    /// The executable path follows the packed environment without another record field.
    pub fn executable_address<T: crate::runtime::Target>(
        &self,
        process: &Process,
    ) -> Option<u64> {
        let count = self.environment_count as usize;
        let mut address = self.environment_address;
        for index in 0..count {
            let (start, length) = self.bounds::<T>(
                process,
                self.environment_address,
                count,
                index,
            )?;
            address = start.checked_add(length as u64 + 1)?;
        }
        Some(address)
    }

    fn bounds<T: crate::runtime::Target>(
        &self,
        process: &Process,
        base: u64,
        count: usize,
        index: usize,
    ) -> Option<(u64, usize)> {
        if index >= count {
            return None;
        }
        let last = process.context_address + u64::from(process.context_pages) * PAGE_SIZE;
        let end = base.checked_add(ARGUMENT_BYTES as u64)?.min(last);
        let (mut address, mut start, mut before) = (base, base, 0);
        let mut bytes = [0; 64];
        while address < end {
            let count = (end - address).min(bytes.len() as u64) as usize;
            if !T::read_context(process, address, &mut bytes[..count]) {
                return None;
            }
            for (offset, _) in bytes[..count].iter().enumerate().filter(|(_, byte)| **byte == 0) {
                let zero = address + offset as u64;
                if before == index {
                    return Some((start, (zero - start) as usize));
                }
                before += 1;
                start = zero + 1;
            }
            address += count as u64;
        }
        None
    }

    pub fn length<T: crate::runtime::Target>(
        &self,
        process: &Process,
        base: u64,
        count: usize,
        index: usize,
    ) -> Option<usize> {
        self.bounds::<T>(process, base, count, index).map(|(_, length)| length)
    }

    pub fn copy<T: crate::runtime::Target>(
        &self,
        process: &Process,
        base: u64,
        count: usize,
        index: usize,
        user_address: u64,
        capacity: u64,
    ) -> Option<usize> {
        let (start, length) = self.bounds::<T>(process, base, count, index)?;
        if capacity <= length as u64 {
            return None;
        }
        let mut source = start;
        let mut destination = user_address;
        let mut remaining = length + 1;
        while remaining != 0 {
            let mut bytes = [0; 64];
            let count = remaining.min(bytes.len());
            if !T::read_context(process, source, &mut bytes[..count])
                || !T::copy_to_user(destination, &bytes[..count])
            {
                return None;
            }
            source += count as u64;
            destination += count as u64;
            remaining -= count;
        }
        Some(length)
    }

    pub fn get<T: crate::runtime::Target>(
        &self,
        process: &Process,
        index: usize,
        output: &mut [u8],
    ) -> Option<usize> {
        let (start, length) = self.bounds::<T>(process, self.address, self.count(), index)?;
        if output.len() <= length {
            return None;
        }
        let mut source = start;
        let mut copied = 0;
        while copied <= length {
            let count = (length + 1 - copied).min(64).min(output.len() - copied);
            if count == 0 || !T::read_context(process, source, &mut output[copied..copied + count]) {
                return None;
            }
            source += count as u64;
            copied += count;
        }
        Some(length)
    }
}

/// How a wait goes on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wait {
    /// This process has ended. Free it.
    Ended(usize),
    /// Block the calling thread, then ask again.
    Block,
}

/// A parent that never exists.
const NOBODY: u32 = u32::MAX;
const CHUNK: usize = 64;

/// No additional thread has ever existed. Once set, registration stays required.
pub static ANY_THREAD: AtomicBool = AtomicBool::new(false);

/// Memory for more processes. See [`ProcessTable::grow`].
pub type Processes = [Entry; CHUNK];
/// A little more would take twice the memory, because it comes in powers of two.
const _: () = assert!(size_of::<Processes>() <= 16 * 1024);

/// An entry of the table, or zero for none.
type Link = u32;

fn link(index: usize) -> Link {
    index as Link + 1
}

const _: () = assert!(size_of::<Entry>() <= 256);

pub struct Entry {
    process: Process,
    /// Futex address or an active user buffer.
    /// `u64::MAX` means that this thread has no registration.
    wait_address: u64,
    /// Active user-buffer length; zero means a futex wait.
    wait_length: u32,
    /// The thread that waits for the end of this process.
    waiter: Option<u32>,
    /// The process for whose end this one waits.
    waits_for: Link,
    /// Neighbors in the list of processes. Free entries use only `next`.
    next: Link,
    previous: Link,
}

/// All zero at the start, so that the table needs no space in the kernel image.
pub struct ProcessTable {
    entries: Table<Entry, CHUNK, { MAX_PROCESSES / CHUNK }>,
    /// All processes, sorted by ID.
    first: Link,
    last: Link,
    first_free: Link,
    /// Where the last search ended. The next one is often for a neighbor.
    cursor: Cell<Link>,
    count: usize,
    ended: usize,
    last_id: u32,
    /// Whether a process has ended since there were no orphans.
    check_orphans: bool,
    /// Number of additional thread records, for cheap cleanup checks.
    additional_threads: usize,
    /// Additional thread records whose process state is `Exited`.
    finished_threads: usize,
}

impl ProcessTable {
    pub const fn new() -> Self {
        Self {
            entries: Table::new(),
            first: 0,
            last: 0,
            first_free: 0,
            cursor: Cell::new(0),
            count: 0,
            ended: 0,
            last_id: 0,
            check_orphans: false,
            additional_threads: 0,
            finished_threads: 0,
        }
    }

    /// Adds free entries. Returns `false` if there can be no more.
    pub fn grow(&mut self, memory: &'static mut MaybeUninit<Processes>) -> bool {
        let start = self.entries.len();
        let places = memory.as_mut_ptr().cast::<Entry>();
        for index in 0..CHUNK {
            let next = if index + 1 < CHUNK { link(start + index + 1) } else { self.first_free };
            let entry = Entry {
                process: Process::EMPTY,
                wait_address: u64::MAX,
                wait_length: 0,
                waiter: None,
                waits_for: 0,
                next,
                previous: 0,
            };
            unsafe { places.add(index).write(entry) };
        }
        let grown = self.entries.grow(unsafe { memory.assume_init_mut() }).is_ok();
        if grown {
            self.first_free = link(start);
        }
        grown
    }

    pub fn get(&self, index: usize) -> &Process {
        &self.entries[index].process
    }

    /// The record of a process. It stays at its place until the process is removed.
    pub fn record(&mut self, index: usize) -> *mut Process {
        &mut self.entries[index].process
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn additional_threads(&self) -> usize {
        self.additional_threads
    }

    pub fn finished_threads(&self) -> usize {
        self.finished_threads
    }

    pub fn mark_thread_exited(&mut self, index: usize) {
        let entry = &mut self.entries[index];
        if entry.process.state != State::Exited {
            entry.process.state = State::Exited;
            if entry.process.program != 0 {
                self.finished_threads += 1;
            }
        }
    }

    /// Additional-thread records do not use their copied context fields for
    /// program arguments. The high bit marks a demand-grown stack there while
    /// the wait fields remain available for futexes and user buffers.
    const THREAD_STACK_MARKER: u32 = 0x8000_0000;

    pub fn set_thread_stack(&mut self, index: usize, bottom: u64, top: u64) {
        assert!(self.is_thread(index));
        let entry = &mut self.entries[index];
        let pages = (top - bottom) / crate::pages::PAGE_SIZE;
        assert!(pages > 0 && pages < Self::THREAD_STACK_MARKER as u64);
        entry.process.context_address = bottom;
        entry.process.context_pages = Self::THREAD_STACK_MARKER | pages as u32;
        entry.process.stack_top = top;
    }

    pub fn thread_stack_bounds(&self, index: usize) -> (u64, u64) {
        let entry = &self.entries[index];
        if !self.is_thread(index)
            || entry.process.context_pages & Self::THREAD_STACK_MARKER == 0
        {
            return (0, 0);
        }
        (entry.process.context_address, entry.process.stack_top)
    }

    pub fn clear_thread_stack(&mut self, index: usize) {
        let entry = &mut self.entries[index];
        if entry.process.context_pages & Self::THREAD_STACK_MARKER != 0 {
            entry.process.context_address = 0;
            entry.process.context_pages = 0;
            entry.process.stack_top = 0;
        }
    }

    /// The first record of the program that owns `index`.
    pub fn program_index(&self, index: usize) -> usize {
        if self.entries[index].process.program == 0 {
            index
        } else {
            self.entries[index].process.program as usize - 1
        }
    }

    pub fn is_thread(&self, index: usize) -> bool {
        self.entries[index].process.program != 0
    }

    /// Finds an additional thread by the number returned from `THREAD_START`.
    pub fn find_thread(&self, number: u32) -> Option<usize> {
        (0..self.entries.len()).find(|&index| {
            self.is_thread(index) && self.entries[index].process.id == number
        })
    }

    /// Adds a thread record without putting it in the program list.
    pub fn add_thread(&mut self, program: usize) -> (usize, u32) {
        let index = self.free_index().expect("a free place");
        let mut process = *self.get(program);
        process.threaded = true;
        self.entries[program].process.threaded = true;
        ANY_THREAD.store(true, Ordering::Release);
        process.id = 0x4000_0000 + index as u32;
        process.program = link(program);
        process.state = State::Ready;
        process.parent_id = 0;
        process.cpu_ticks = 0;
        process.busy = false;
        process.ending = None;
        process.startup = None;
        process.message_handles = 0;
        process.message_requests = 0;
        process.message_services = 0;
        let next_free = self.entries[index].next;
        self.entries[index] = Entry {
            process,
            wait_address: u64::MAX,
            wait_length: 0,
            waiter: None,
            waits_for: 0,
            next: 0,
            previous: 0,
        };
        self.first_free = next_free;
        self.additional_threads += 1;
        (index, process.id)
    }

    /// Removes an additional thread record. Its program record stays in place.
    pub fn remove_thread(&mut self, index: usize) -> Process {
        assert!(self.is_thread(index));
        self.clear_thread_stack(index);
        self.stop_waiting(index);
        let first_free = self.first_free;
        let process = core::mem::replace(&mut self.entries[index].process, Process::EMPTY);
        if process.state == State::Exited {
            self.finished_threads -= 1;
        }
        self.entries[index].wait_address = u64::MAX;
        self.entries[index].wait_length = 0;
        self.entries[index].waiter = None;
        self.entries[index].waits_for = 0;
        self.entries[index].next = first_free;
        self.entries[index].previous = 0;
        self.first_free = link(index);
        self.additional_threads -= 1;
        process
    }

    pub fn set_futex(&mut self, index: usize, address: u64) {
        let entry = &mut self.entries[index];
        entry.wait_address = address;
        entry.wait_length = 0;
    }

    pub fn clear_futex(&mut self, index: usize) {
        let entry = &mut self.entries[index];
        if entry.wait_length == 0 {
            entry.wait_address = u64::MAX;
        }
    }

    pub fn register_user_range(&mut self, index: usize, address: u64, length: usize) -> bool {
        let Ok(length) = u32::try_from(length) else { return false };
        let entry = &mut self.entries[index];
        if length == 0 || entry.wait_address != u64::MAX {
            return false;
        }
        entry.wait_address = address;
        entry.wait_length = length;
        true
    }

    pub fn unregister_user_range(&mut self, index: usize, address: u64, length: usize) {
        let entry = &mut self.entries[index];
        if entry.wait_address == address && entry.wait_length as usize == length {
            entry.wait_address = u64::MAX;
            entry.wait_length = 0;
        }
    }

    pub fn user_range_busy(&self, program: usize, address: u64, length: u64) -> bool {
        let Some(end) = address.checked_add(length) else { return true };
        (0..self.entries.len()).any(|index| {
            let entry = &self.entries[index];
            if entry.process.id == 0 || self.program_index(index) != program {
                return false;
            }
            let (stack_bottom, stack_top) = self.thread_stack_bounds(index);
            if stack_top != 0 && address < stack_top && stack_bottom < end {
                return true;
            }
            if entry.wait_length == 0 {
                return false;
            }
            let start = entry.wait_address;
            let end_of_wait = start.saturating_add(u64::from(entry.wait_length));
            start < end && address < end_of_wait
        })
    }

    pub fn futex_waiting(&self, index: usize, address: u64) -> bool {
        self.entries[index].process.id != 0
            && self.entries[index].wait_length == 0
            && self.entries[index].wait_address == address
    }

    /// Wakes only waiters of this program and address.
    pub fn wake_futex(
        &mut self,
        program: usize,
        address: u64,
        mut wake: impl FnMut(usize),
    ) -> u32 {
        let mut count = 0;
        for index in 0..self.entries.len() {
            if self.entries[index].process.id != 0
                && self.program_index(index) == program
                && self.entries[index].wait_length == 0
                && self.entries[index].wait_address == address
            {
                self.entries[index].wait_address = u64::MAX;
                self.entries[index].wait_length = 0;
                wake(FIRST_PROCESS_THREAD + index);
                count += 1;
            }
        }
        count
    }

    /// Wakes every thread belonging to a program.
    pub fn wake_threads(&self, program: usize, mut wake: impl FnMut(usize)) {
        for index in 0..self.entries.len() {
            if self.entries[index].process.id != 0 && self.program_index(index) == program {
                wake(FIRST_PROCESS_THREAD + index);
            }
        }
    }

    /// Whether every thread of a program has stopped.
    pub fn program_stopped(&self, program: usize, stopped: impl Fn(usize) -> bool) -> bool {
        if self.additional_threads == 0 {
            return self.entries[program].process.id != 0 && stopped(program);
        }
        let mut found = false;
        for index in 0..self.entries.len() {
            if self.entries[index].process.id != 0 && self.program_index(index) == program {
                found = true;
                if !stopped(index) {
                    return false;
                }
            }
        }
        found
    }

    /// Whether at least one thread of a program is still running.
    pub fn has_running_thread(&self, program: usize, running: impl Fn(usize) -> bool) -> bool {
        if self.additional_threads == 0 {
            return self.entries[program].process.id != 0 && running(program);
        }
        (0..self.entries.len()).any(|index| {
            self.entries[index].process.id != 0
                && self.program_index(index) == program
                && running(index)
        })
    }

    pub fn arguments(&self, index: usize) -> Option<&Arguments> {
        Some(&self.entries[index].process.arguments)
    }

    /// All processes, also those that have ended but were not removed yet.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The processes that have not ended.
    pub fn running(&self) -> usize {
        self.count - self.ended
    }

    /// The table places of all processes, sorted by ID.
    pub fn used(&self) -> impl Iterator<Item = usize> + '_ {
        let place = |link: Link| (link != 0).then(|| link as usize - 1);
        core::iter::successors(place(self.first), move |&index| place(self.entries[index].next))
    }

    fn entry(&mut self, link: Link) -> &mut Entry {
        &mut self.entries[link as usize - 1]
    }

    fn id(&self, link: Link) -> u32 {
        self.entries[link as usize - 1].process.id
    }

    fn behind(&self, link: Link) -> Link {
        match link {
            0 => self.first,
            link => self.entries[link as usize - 1].next,
        }
    }

    /// The last process with an ID up to this one.
    fn seek(&self, id: u32) -> Link {
        let mut place = match self.cursor.get() {
            0 => self.last,
            cursor => cursor,
        };
        while place != 0 && self.id(place) > id {
            place = self.entries[place as usize - 1].previous;
        }
        loop {
            let next = self.behind(place);
            if next == 0 || self.id(next) > id {
                break;
            }
            place = next;
        }
        self.cursor.set(place);
        place
    }

    pub fn find(&self, id: u32) -> Option<usize> {
        let place = self.seek(id);
        (place != 0 && self.id(place) == id).then(|| place as usize - 1)
    }

    /// The table place of the next process ID after `after`.
    pub fn next_after(&self, after: u32) -> Option<usize> {
        let next = self.behind(self.seek(after));
        (next != 0).then(|| next as usize - 1)
    }

    pub fn free_index(&self) -> Option<usize> {
        (self.first_free != 0).then(|| self.first_free as usize - 1)
    }

    fn connect(&mut self, previous: Link, next: Link) {
        match previous {
            0 => self.first = next,
            previous => self.entry(previous).next = next,
        }
        match next {
            0 => self.last = previous,
            next => self.entry(next).previous = previous,
        }
    }

    /// Records a loaded program in the [free place](Self::free_index) and returns
    /// its new ID. It uses the terminal of the process that started it.
    pub fn add(
        &mut self,
        memory: Process,
        path: &str,
        arguments: Option<Arguments>,
        parent: Option<usize>,
    ) -> (usize, u32) {
        self.add_inner(memory, path, arguments, parent, None)
    }

    pub fn add_with_streams(
        &mut self,
        memory: Process,
        path: &str,
        arguments: Option<Arguments>,
        parent: Option<usize>,
        streams: Streams,
    ) -> (usize, u32) {
        self.add_inner(memory, path, arguments, parent, Some(streams))
    }

    fn add_inner(
        &mut self,
        memory: Process,
        path: &str,
        arguments: Option<Arguments>,
        parent: Option<usize>,
        streams: Option<Streams>,
    ) -> (usize, u32) {
        let index = self.free_index().expect("a free place");
        let mut id = self.last_id;
        loop {
            id = id.checked_add(1).unwrap_or(1);
            // Only after four billion processes, a number may still be in use.
            if self.find(id).is_none() {
                break;
            }
        }
        self.last_id = id;
        let parent = parent.map_or(Process::EMPTY, |parent| *self.get(parent));
        let (input, output, error, pipeline) = streams.map_or(
            (parent.input, parent.output, parent.error, parent.pipeline),
            |streams| (streams.input, streams.output, streams.error, streams.pipeline),
        );
        let previous = self.seek(id);
        let (this, next) = (link(index), self.behind(previous));
        let entry = &mut self.entries[index];
        let next_free = entry.next;
        *entry = Entry {
            process: Process {
                id,
                program: 0,
                state: State::Ready,
                parent_id: parent.id,
                terminal: parent.terminal,
                input,
                output,
                error,
                pipeline,
                exit_status: 0,
                cpu_ticks: 0,
                interruptible: false,
                interrupted: false,
                startup: None,
                interrupt_seen: false,
                arguments: arguments.unwrap_or(Arguments::EMPTY),
                name: name_of(path),
                ..memory
            },
            wait_address: u64::MAX,
            wait_length: 0,
            waiter: None,
            waits_for: 0,
            next,
            previous,
        };
        self.first_free = next_free;
        self.connect(previous, this);
        self.connect(this, next);
        self.count += 1;
        (index, id)
    }

    /// Forgets a process. Returns its record and arguments, so that their memory
    /// can be freed.
    pub fn remove(&mut self, index: usize) -> (Process, Option<Arguments>) {
        self.stop_waiting(index);
        let first_free = self.first_free;
        let entry = &mut self.entries[index];
        let (previous, next) = (entry.previous, entry.next);
        let process = core::mem::replace(&mut entry.process, Process::EMPTY);
        let arguments = Some(process.arguments);
        (entry.waiter, entry.next, entry.previous) = (None, first_free, 0);
        self.first_free = link(index);
        self.connect(previous, next);
        if self.cursor.get() == link(index) {
            self.cursor.set(previous);
        }
        self.count -= 1;
        self.ended -= usize::from(process.state == State::Exited);
        (process, arguments)
    }

    /// A process that has ended and that nothing will wait for, because its
    /// parent is gone. A process cannot free its own stack while it ends, so the
    /// target frees orphans when it starts the next one. Processes started by
    /// the kernel shell are kept for it.
    pub fn orphan(&mut self) -> Option<usize> {
        if !self.check_orphans {
            return None;
        }
        let orphan = self.used().find(|&index| {
            let entry = &self.entries[index];
            entry.process.state == State::Exited
                && (entry.process.parent_id != 0 || entry.process.startup.is_some())
                && entry.waiter.is_none()
                && self
                    .find(entry.process.parent_id)
                    .is_none_or(|parent| self.get(parent).state == State::Exited)
        });
        self.check_orphans = orphan.is_some();
        orphan
    }

    /// Puts off the end of a process that is busy. Returns `false` if it is not.
    pub fn put_off_end(
        &mut self,
        index: usize,
        status: i32,
        reason: EndReason,
        preserve_parent: bool,
    ) -> bool {
        let busy = if self.additional_threads == 0 {
            self.entries[index].process.busy
        } else {
            (0..self.entries.len()).any(|thread| {
                let entry = &self.entries[thread];
                entry.process.id != 0
                    && self.program_index(thread) == index
                    && entry.process.busy
            })
        };
        let entry = &mut self.entries[index];
        entry.process.ending.get_or_insert((status, reason));
        if busy && !preserve_parent && entry.waiter.is_none() {
            // A killed busy program without a waiter is freed like an orphan.
            entry.process.parent_id = NOBODY;
        }
        busy
    }

    /// Records the end of a process. Returns the thread to wake up, if one waits.
    /// Stop the thread of the process before any other can run: a waiter that
    /// finds it still running blocks again, and nothing would wake it.
    pub fn end(&mut self, index: usize, status: i32) -> Option<usize> {
        self.end_with_reason(index, status, EndReason::Exited)
    }

    pub fn end_with_reason(
        &mut self,
        index: usize,
        status: i32,
        reason: EndReason,
    ) -> Option<usize> {
        let program = self.program_index(index);
        self.ended += usize::from(self.entries[program].process.state != State::Exited);
        self.check_orphans = true;
        if self.additional_threads == 0 {
            self.mark_thread_exited(program);
            let process = &mut self.entries[program].process;
            process.exit_status = status;
            process.ending = Some((status, reason));
        } else {
            for index in 0..self.entries.len() {
                if self.entries[index].process.id != 0 && self.program_index(index) == program {
                    self.mark_thread_exited(index);
                    let process = &mut self.entries[index].process;
                    process.exit_status = status;
                    process.ending = Some((status, reason));
                }
            }
        }
        let waiter = self.entries[program].waiter.take().map(|thread| thread as usize);
        if self.additional_threads == 0 {
            self.stop_waiting(program);
        } else {
            for index in 0..self.entries.len() {
                if self.entries[index].process.id != 0 && self.program_index(index) == program {
                    self.stop_waiting(index);
                }
            }
        }
        if let Some(waiting) = waiter.and_then(process_of) {
            self.entries[waiting].waits_for = 0;
        }
        waiter
    }

    fn block_on(&mut self, index: usize, thread: usize) -> Result<Wait, Error> {
        if self.entries[index].waiter.is_some() {
            return Err(Error::Busy);
        }
        self.entries[index].waiter = Some(thread as u32);
        if let Some(waiting) = process_of(thread) {
            self.entries[waiting].waits_for = link(index);
        }
        Ok(Wait::Block)
    }

    fn stop_waiting(&mut self, index: usize) {
        let waits_for = core::mem::take(&mut self.entries[index].waits_for);
        if waits_for != 0 {
            self.entry(waits_for).waiter = None;
            self.check_orphans = true;
        }
    }

    /// Lets a thread wait for one process. `current` is the process it runs.
    pub fn wait(
        &mut self,
        id: u32,
        thread: usize,
        current: Option<usize>,
        stopped: impl Fn(usize) -> bool,
    ) -> Result<Wait, Error> {
        let index = self.find(id).ok_or(Error::NotFound)?;
        if current == Some(index) {
            return Err(Error::Busy);
        }
        if stopped(index) {
            return Ok(Wait::Ended(index));
        }
        self.block_on(index, thread)
    }

    /// Finds a process that can be stopped from outside. A process that waits
    /// for another no longer does so afterwards.
    pub fn prepare_kill(
        &mut self,
        id: u32,
        current: Option<usize>,
        stopped: impl Fn(usize) -> bool,
    ) -> Result<usize, Error> {
        let index = self.find(id).ok_or(Error::NotFound)?;
        if current == Some(index) {
            return Err(Error::Busy);
        }
        if stopped(index) {
            return Err(Error::NotFound);
        }
        if self.additional_threads == 0 {
            self.stop_waiting(index);
        } else {
            for thread in 0..self.entries.len() {
                if self.entries[thread].process.id != 0 && self.program_index(thread) == index {
                    self.stop_waiting(thread);
                }
            }
        }
        Ok(index)
    }

    /// The ID of the innermost program in the foreground of a shell: the shell
    /// waits for one, this perhaps for another, and so on. With `before`, only
    /// programs outside of that one count.
    pub fn foreground(&self, shell: u32, before: Option<u32>) -> Option<u32> {
        let shell = self.find(shell)?;
        let mut innermost = None;
        let mut place = self.entries[shell].waits_for;
        // Processes may wait for each other, so this must end at some point.
        for _ in 0..self.count {
            if place == 0 || place == link(shell) || Some(self.id(place)) == before {
                break;
            }
            innermost = Some(self.id(place));
            place = self.entries[place as usize - 1].waits_for;
        }
        innermost
    }

    pub fn attach(&mut self, index: usize, terminal: u64) {
        self.entries[index].process.terminal = terminal;
    }

    pub fn take_interrupted(&mut self, index: usize) -> bool {
        let process = &mut self.entries[index].process;
        if !process.interruptible {
            process.interruptible = true;
            false
        } else {
            let interrupted = core::mem::take(&mut process.interrupted);
            process.interrupt_seen |= interrupted;
            interrupted
        }
    }

    /// Returns whether Ctrl+C was already marked, or `None` if the program does
    /// not take interrupts itself.
    pub fn interrupt(&mut self, index: usize) -> Option<bool> {
        let process = &mut self.entries[index].process;
        if !process.interruptible {
            return None;
        }
        Some(core::mem::replace(&mut process.interrupted, true))
    }

    pub fn startup(&mut self, index: usize, command: &'static str, started: u64) {
        self.entries[index].process.startup = Some((command, started));
    }

    /// Detaches the next process after `after` from a closed terminal. Returns its
    /// ID, and whether it must end now. The running process cannot be ended here;
    /// it is marked instead.
    pub fn detach_next(
        &mut self,
        after: u32,
        terminal: u64,
        current: Option<usize>,
    ) -> Option<(u32, bool)> {
        let mut place = self.behind(self.seek(after));
        while place != 0 {
            let process = &mut self.entry(place).process;
            if process.terminal == terminal {
                let ends = current != Some(place as usize - 1);
                process.terminal = if ends { 0 } else { TERMINAL_CLOSED };
                return Some((process.id, ends));
            }
            place = self.behind(place);
        }
        None
    }

    pub fn account_tick(&mut self, index: usize) {
        let index = self.program_index(index);
        let ticks = &mut self.entries[index].process.cpu_ticks;
        *ticks = ticks.saturating_add(1);
    }
}

fn process_of(thread: usize) -> Option<usize> {
    thread.checked_sub(FIRST_PROCESS_THREAD)
}

impl Default for ProcessTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    const KERNEL_THREAD: usize = 0;

    fn grown() -> ProcessTable {
        let mut table = ProcessTable::new();
        assert!(table.grow(Box::leak(Box::new(MaybeUninit::uninit()))));
        table
    }

    fn thread(index: usize) -> usize {
        FIRST_PROCESS_THREAD + index
    }

    /// Adds a process and returns its index and ID.
    fn add(table: &mut ProcessTable, parent: Option<usize>) -> (usize, u32) {
        table.add(Process::EMPTY, "/bin/Test", None, parent)
    }

    #[test]
    fn processes_get_new_ids_and_inherit_the_terminal() {
        let mut table = grown();
        assert_eq!(table.count(), 0);
        let (shell, shell_id) = add(&mut table, None);
        table.attach(shell, 3);
        let (child, child_id) = add(&mut table, Some(shell));
        assert_eq!((shell_id, child_id), (1, 2));
        assert_eq!(table.get(child).parent_id, shell_id);
        assert_eq!(table.get(child).terminal, 3);
        assert_eq!(table.get(child).name(), b"test");
        assert_eq!(table.find(child_id), Some(child));

        table.remove(shell);
        assert_eq!(table.find(shell_id), None);
        assert_eq!(table.free_index(), Some(shell));
        table.last_id = u32::MAX;
        assert_eq!(add(&mut table, None).1, 1);
    }

    #[test]
    fn a_wait_ends_only_after_the_thread_has_stopped() {
        let mut table = grown();
        let (index, id) = add(&mut table, None);
        let running = |_| false;
        assert_eq!(table.wait(id, KERNEL_THREAD, None, running), Ok(Wait::Block));
        // Only one thread can wait, and no process can wait for itself.
        assert_eq!(table.wait(id, 1, None, running), Err(Error::Busy));
        assert_eq!(table.wait(id, thread(index), Some(index), running), Err(Error::Busy));

        assert_eq!(table.end(index, 7), Some(KERNEL_THREAD));
        // Its thread still runs on the stack that would be freed.
        assert_eq!(table.wait(id, KERNEL_THREAD, None, running), Ok(Wait::Block));
        assert_eq!(table.wait(id, KERNEL_THREAD, None, |_| true), Ok(Wait::Ended(index)));
        assert_eq!(table.remove(index).0.exit_status, 7);
        assert_eq!(table.wait(id, KERNEL_THREAD, None, |_| true), Err(Error::NotFound));
    }

    #[test]
    fn a_stopped_waiter_does_not_block_others() {
        let mut table = grown();
        let (parent, parent_id) = add(&mut table, None);
        let (child, child_id) = add(&mut table, Some(parent));
        let running = |_| false;
        table.wait(child_id, thread(parent), Some(parent), running).unwrap();
        assert_eq!(table.prepare_kill(parent_id, Some(parent), running), Err(Error::Busy));
        assert_eq!(table.prepare_kill(parent_id, None, |_| true), Err(Error::NotFound));
        assert_eq!(table.prepare_kill(parent_id, None, running), Ok(parent));
        assert_eq!(table.wait(child_id, KERNEL_THREAD, None, running), Ok(Wait::Block));
        assert_eq!(table.end(child, 0), Some(KERNEL_THREAD));
    }

    #[test]
    fn follows_the_foreground_from_a_shell() {
        let mut table = grown();
        let ids: [u32; 4] = core::array::from_fn(|_| add(&mut table, None).1);
        let shell = ids[2];
        let running = |_| false;
        assert_eq!(table.foreground(shell, None), None);
        // The shell in 2 waits for 3, which waits for 0. A kernel thread waits for 1.
        for (waiting, waits_for) in [(2, 3), (3, 0)] {
            table.wait(ids[waits_for], thread(waiting), Some(waiting), running).unwrap();
        }
        table.wait(ids[1], KERNEL_THREAD, None, running).unwrap();
        assert_eq!(table.foreground(shell, None), Some(ids[0]));
        assert_eq!(table.foreground(shell, Some(ids[0])), Some(ids[3]));
        assert_eq!(table.foreground(shell, Some(ids[3])), None);
        // Processes that wait for each other must not cause an endless loop.
        table.wait(shell, thread(0), Some(0), running).unwrap();
        assert_eq!(table.foreground(shell, None), Some(ids[0]));
        assert_eq!(table.end(0, 0), Some(thread(3)));
        assert_eq!(table.foreground(shell, None), Some(ids[3]));
    }

    #[test]
    fn a_normal_end_stays_until_its_explicit_wait() {
        let mut table = grown();
        let (program, id) = add(&mut table, None);
        assert!(!table.put_off_end(program, 0, EndReason::Exited, true));
        table.end(program, 0);
        assert_eq!(table.orphan(), None);
        assert_eq!(table.wait(id, KERNEL_THREAD, None, |_| true), Ok(Wait::Ended(program)));
    }

    #[test]
    fn exited_processes_are_orphans_only_without_a_running_parent() {
        let mut table = grown();
        let (parent, _) = add(&mut table, None);
        let (child, child_id) = add(&mut table, Some(parent));
        let (other, _) = add(&mut table, None);
        table.end(child, 0);
        table.end(other, 0);
        assert_eq!(table.orphan(), None);
        table.end(parent, 0);
        assert_eq!(table.orphan(), Some(child));
        table.remove(parent);
        assert_eq!(table.orphan(), Some(child));
        table.wait(child_id, KERNEL_THREAD, None, |_| false).unwrap();
        assert_eq!(table.orphan(), None);
    }

    #[test]
    fn closing_a_terminal_ends_its_programs_but_marks_the_caller() {
        let mut table = grown();
        let (caller, caller_id) = add(&mut table, None);
        let (program, program_id) = add(&mut table, None);
        let (other, _) = add(&mut table, None);
        for (index, terminal) in [(caller, 1), (program, 1), (other, 2)] {
            table.attach(index, terminal);
        }
        assert_eq!(table.detach_next(0, 1, Some(caller)), Some((caller_id, false)));
        assert_eq!(table.detach_next(caller_id, 1, Some(caller)), Some((program_id, true)));
        assert_eq!(table.detach_next(program_id, 1, Some(caller)), None);
        let terminals = [caller, program, other].map(|index| table.get(index).terminal);
        assert_eq!(terminals, [TERMINAL_CLOSED, 0, 2]);
    }

    #[test]
    fn processes_stay_sorted_while_the_table_grows_and_places_are_reused() {
        let mut table = ProcessTable::new();
        assert_eq!((table.free_index(), table.find(1), table.next_after(0)), (None, None, None));
        let mut expected = Vec::new();
        let mut most = 0;
        let mut random = 77u32;
        for _ in 0..4 * CHUNK {
            if table.free_index().is_none() {
                assert!(table.grow(Box::leak(Box::new(MaybeUninit::uninit()))));
            }
            expected.push(add(&mut table, None).1);
            most = most.max(expected.len());
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if random >> 16 & 3 == 0 {
                let id = expected.remove((random >> 18) as usize % expected.len());
                table.remove(table.find(id).unwrap());
                assert_eq!(table.find(id), None);
            }
            let ids: Vec<_> = table.used().map(|index| table.get(index).id).collect();
            assert_eq!((&ids, ids.len()), (&expected, table.count()));
        }
        let next = |after| table.next_after(after).map(|index| table.get(index).id);
        for after in (0..=*expected.last().unwrap()).rev() {
            assert_eq!(next(after), expected.iter().copied().find(|&id| id > after));
        }
        assert_eq!(table.entries.len(), most.next_multiple_of(CHUNK), "free places are used first");
        // The numbers start again, but not with one that is in use.
        table.last_id = u32::MAX;
        let id = add(&mut table, None).1;
        assert!(!expected.contains(&id) && expected.iter().all(|&other| other > id || other < id));
        assert_eq!(table.used().filter(|&index| table.get(index).id == id).count(), 1);
        assert!(table.used().map(|index| table.get(index).id).is_sorted());
    }

    #[test]
    fn a_new_table_is_all_zero_and_can_hold_every_process() {
        let mut table = Box::new(ProcessTable::new());
        let size = size_of_val(&*table);
        let bytes = unsafe { core::slice::from_raw_parts((&raw const *table).cast::<u8>(), size) };
        assert!(bytes.iter().all(|byte| *byte == 0));
        for _ in 0..MAX_PROCESSES / CHUNK {
            assert!(table.grow(Box::leak(Box::new(MaybeUninit::uninit()))));
        }
        assert!(!table.grow(Box::leak(Box::new(MaybeUninit::uninit()))));
    }

    #[test]
    fn names_come_from_the_path_and_are_cut_off() {
        let name = |path| Process { name: name_of(path), ..Process::EMPTY };
        assert_eq!(name("/bin/DESKTOP").name(), b"desktop");
        assert_eq!(name("a-very-long-program-name").name(), b"a-very-long-prog");
        assert_eq!(name("/").name(), b"");
    }

    #[test]
    fn a_program_gets_only_the_pages_that_its_arguments_need() {
        assert_eq!(context_pages(0, 0), 1);
        assert_eq!(context_pages(4096 - 512, 0), 2);
        assert_eq!(context_pages(4096 - 512, 1), 2);
        assert_eq!(context_pages(ARGUMENT_BYTES, ARGUMENT_BYTES), 33);
    }

    #[test]
    fn executable_paths_are_absolute_and_normalized_at_launch() {
        let normalize = |path, directory| {
            let mut output = [0; EXECUTABLE_PATH_CAPACITY];
            let length = normalize_executable_path(path, directory, &mut output).unwrap();
            std::string::String::from(std::str::from_utf8(&output[..length]).unwrap())
        };
        assert_eq!(normalize("program", "/bin"), "/bin/program");
        assert_eq!(normalize("../bin/./program", "/tmp/work"), "/tmp/bin/program");
        assert_eq!(normalize("/bin/../program", "/tmp"), "/program");
        assert_eq!(normalize("../../program", "/"), "/program");
        let mut output = [0; EXECUTABLE_PATH_CAPACITY];
        assert!(normalize_executable_path("program", "relative", &mut output).is_none());
        assert!(normalize_executable_path(&"a".repeat(512), "/", &mut output).is_none());
    }

    #[test]
    fn additional_threads_are_not_programs_and_have_addressed_waiters() {
        let mut table = grown();
        let (program, pid) = add(&mut table, None);
        let (thread, number) = table.add_thread(program);
        assert_eq!(table.count(), 1);
        assert_eq!(table.used().collect::<Vec<_>>(), [program]);
        assert!(table.is_thread(thread));
        assert_eq!(table.program_index(thread), program);
        assert_eq!(table.find_thread(number), Some(thread));
        assert_ne!(number, pid);
        table.set_futex(thread, 0x2000);
        let mut woken = Vec::new();
        assert_eq!(table.wake_futex(program, 0x2000, |slot| woken.push(slot)), 1);
        assert_eq!(woken, [FIRST_PROCESS_THREAD + thread]);
        assert_eq!(table.wake_futex(program, 0x2000, |_| unreachable!()), 0);
        table.remove_thread(thread);
        assert_eq!(table.free_index(), Some(thread));
    }

    #[test]
    fn two_threads_can_wait_for_different_children() {
        let mut table = grown();
        let (program, _) = add(&mut table, None);
        let (first_child, first_id) = add(&mut table, Some(program));
        let (second_child, second_id) = add(&mut table, Some(program));
        let (first, _) = table.add_thread(program);
        let (second, _) = table.add_thread(program);
        let running = |_| false;
        assert_eq!(
            table.wait(first_id, FIRST_PROCESS_THREAD + first, Some(program), running),
            Ok(Wait::Block)
        );
        assert_eq!(
            table.wait(second_id, FIRST_PROCESS_THREAD + second, Some(program), running),
            Ok(Wait::Block)
        );
        assert_eq!(table.end(first_child, 0), Some(FIRST_PROCESS_THREAD + first));
        assert_eq!(table.end(second_child, 0), Some(FIRST_PROCESS_THREAD + second));
        assert_eq!(table.get(first_child).state, State::Exited);
        assert_eq!(table.get(second_child).state, State::Exited);
        table.remove_thread(first);
        table.remove_thread(second);
        table.remove(first_child);
        table.remove(second_child);
        table.remove(program);
    }

    #[test]
    fn user_ranges_and_finished_threads_are_tracked_per_thread() {
        let mut table = grown();
        let (program, _) = add(&mut table, None);
        let (first, _) = table.add_thread(program);
        let (second, _) = table.add_thread(program);
        assert!(table.register_user_range(first, 0x1000, 0x1000));
        assert!(!table.register_user_range(first, 0x3000, 0x1000));
        assert!(table.user_range_busy(program, 0x1800, 0x1000));
        assert!(!table.user_range_busy(program, 0x2000, 0x1000));
        table.set_futex(second, 0x1800);
        assert!(!table.futex_waiting(first, 0x1800));
        assert!(table.futex_waiting(second, 0x1800));
        table.unregister_user_range(first, 0x1000, 0x1000);
        assert!(!table.user_range_busy(program, 0x1800, 0x1000));
        table.mark_thread_exited(second);
        assert_eq!(table.finished_threads(), 1);
        table.remove_thread(second);
        assert_eq!(table.finished_threads(), 0);
        table.remove_thread(first);
    }

    #[test]
    fn a_live_thread_stack_blocks_cleanup_until_it_is_cleared() {
        let mut table = grown();
        let (program, _) = add(&mut table, None);
        let (thread, _) = table.add_thread(program);
        table.set_thread_stack(thread, 0x5000, 0x9000);
        table.set_futex(thread, 0x1800);
        assert!(table.futex_waiting(thread, 0x1800));
        assert_eq!(table.thread_stack_bounds(thread), (0x5000, 0x9000));
        assert!(table.user_range_busy(program, 0x4000, 0x2000));
        assert!(table.user_range_busy(program, 0x8000, 0x1000));
        assert!(!table.user_range_busy(program, 0x9000, 0x1000));
        table.clear_futex(thread);
        assert!(!table.futex_waiting(thread, 0x1800));
        assert!(table.register_user_range(thread, 0xa000, 0x1000));
        table.clear_thread_stack(thread);
        assert!(!table.user_range_busy(program, 0x4000, 0x2000));
        assert!(table.user_range_busy(program, 0xa000, 0x1000));
        table.unregister_user_range(thread, 0xa000, 0x1000);
        table.remove_thread(thread);
    }

    #[test]
    fn removing_a_thread_clears_only_its_own_wait() {
        let mut table = grown();
        let (program, _) = add(&mut table, None);
        let (other, other_id) = add(&mut table, None);
        let (waiting, _) = table.add_thread(program);
        table.wait(other_id, thread(waiting), Some(program), |_| false).unwrap();
        assert_eq!(table.entries[waiting].waits_for, link(other));
        table.remove_thread(waiting);
        assert!(table.entries[other].waiter.is_none());
    }

    #[test]
    fn ending_a_program_ends_every_thread_record() {
        let mut table = grown();
        let (program, _) = add(&mut table, None);
        let (thread, _) = table.add_thread(program);
        table.end_with_reason(program, 7, EndReason::Fault);
        assert_eq!(table.get(program).state, State::Exited);
        assert_eq!(table.get(thread).state, State::Exited);
        assert_eq!(table.get(thread).exit_status, 7);
        assert_eq!(table.count(), 1);
        table.remove_thread(thread);
        table.remove(program);
        assert_eq!(table.count(), 0);
    }

    #[test]
    fn arguments_have_a_byte_limit_not_a_small_count_limit() {
        assert!(Arguments::fit(&["a"; MAX_ARGUMENTS + 1]));
        let longest = "a".repeat(ARGUMENT_BYTES - 1);
        assert!(Arguments::fit(&[longest.as_str()]));
        let too_long = "a".repeat(ARGUMENT_BYTES);
        assert!(!Arguments::fit(&[too_long.as_str()]));
        let many = std::vec![""; ARGUMENT_BYTES];
        assert!(Arguments::fit(&many));
        let too_many = std::vec![""; ARGUMENT_BYTES + 1];
        assert!(!Arguments::fit(&too_many));
    }
}