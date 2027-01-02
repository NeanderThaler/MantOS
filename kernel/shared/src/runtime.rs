//! Starting, waiting for, ending and stopping processes on any target.
//!
//! A [`Target`] switches threads and manages memory. The functions here combine
//! that with the rules of the [`ProcessTable`], in the order in which it is safe.

use core::fmt::{self, Write};
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use crate::blocks::order_for;
use crate::console::Console;
use crate::files::FileSystem;
use crate::loader::DetailedLoadError;
use crate::messages::Messages;
use crate::net::stack::Stack;
use crate::program_memory::ProgramMemory;
use crate::process::{
    EndReason, Error, Process, ProcessTable, Processes, Streams, Wait, EXIT_INTERRUPT,
};
#[cfg(not(test))]
use crate::process::ANY_THREAD;
use crate::sched::{State, EVENT_KEY};
use crate::switching::Threads;
use crate::terminal::Terminals;

// Results of the system calls that start, wait for and stop processes.
pub const ERROR_INVALID: i32 = -1;
pub const ERROR_FULL: i32 = -2;
pub const ERROR_NO_MEMORY: i32 = -3;
pub const ERROR_NOT_FOUND: i32 = -4;
pub const ERROR_BUSY: i32 = -5;

/// A detailed program load or start failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DetailedStartError {
    Load(DetailedLoadError),
    Code(i32),
}

/// Packed launch text, read without requiring a contiguous kernel buffer.
pub trait TextSource {
    fn count(&self) -> u32;
    fn len(&self) -> usize;
    fn read(&self, offset: usize, output: &mut [u8]) -> bool;
}

impl<const N: usize> TextSource for [&str; N] {
    fn count(&self) -> u32 {
        <[&str] as TextSource>::count(self.as_slice())
    }

    fn len(&self) -> usize {
        <[&str] as TextSource>::len(self.as_slice())
    }

    fn read(&self, offset: usize, output: &mut [u8]) -> bool {
        <[&str] as TextSource>::read(self.as_slice(), offset, output)
    }
}

impl TextSource for [&str] {
    fn count(&self) -> u32 {
        u32::try_from(self.len()).unwrap_or(u32::MAX)
    }

    fn len(&self) -> usize {
        self.iter()
            .try_fold(0usize, |total, text| {
                total
                    .checked_add(text.len())
                    .and_then(|total| total.checked_add(1))
            })
            .unwrap_or(usize::MAX)
    }

    fn read(&self, offset: usize, output: &mut [u8]) -> bool {
        let Some(end) = offset.checked_add(output.len()) else {
            return false;
        };
        if end > <Self as TextSource>::len(self) {
            return false;
        }
        let mut current = 0usize;
        for text in self.iter() {
            let Some(string_end) = current.checked_add(text.len() + 1) else {
                return false;
            };
            let start = offset.max(current);
            let stop = end.min(string_end);
            for position in start..stop {
                let index = position - current;
                output[position - offset] = if index == text.len() {
                    0
                } else {
                    text.as_bytes()[index]
                };
            }
            current = string_end;
        }
        true
    }
}

pub struct SliceText<'a>(pub &'a [&'a str]);

impl TextSource for SliceText<'_> {
    fn count(&self) -> u32 {
        <[&str] as TextSource>::count(self.0)
    }

    fn len(&self) -> usize {
        <[&str] as TextSource>::len(self.0)
    }

    fn read(&self, offset: usize, output: &mut [u8]) -> bool {
        <[&str] as TextSource>::read(self.0, offset, output)
    }
}

/// The user-supplied starting context of one additional thread. Fields have the
/// target word width, so the same layout is four 64-bit or four 32-bit words.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ThreadStart {
    pub entry: usize,
    pub stack_top: usize,
    pub argument: usize,
    pub thread_pointer: usize,
}

/// A user range kept mapped for the duration of a kernel operation.
pub struct UserBuffer<T: Target> {
    pointer: *mut [u8],
    address: u64,
    length: usize,
    registered: bool,
    target: PhantomData<T>,
}

impl<T: Target> UserBuffer<T> {
    fn new(pointer: *mut [u8], address: u64, length: usize, registered: bool) -> Self {
        Self {
            pointer,
            address,
            length,
            registered,
            target: PhantomData,
        }
    }
}

impl<T: Target> Deref for UserBuffer<T> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        unsafe { &*self.pointer }
    }
}

impl<T: Target> DerefMut for UserBuffer<T> {
    fn deref_mut(&mut self) -> &mut [u8] {
        unsafe { &mut *self.pointer }
    }
}

impl<T: Target> Drop for UserBuffer<T> {
    fn drop(&mut self) {
        if self.registered {
            T::unregister_user_buffer(self.address, self.length);
        }
    }
}

/// What processes need from the processor and the drivers of a target.
pub trait Target: Threads + ProgramMemory {
    type Files: FileSystem;
    type Console: Console;

    /// Whether the target has a registered playback backend which can consume
    /// audio streams. Targets without one reject audio operations with
    /// `DeviceUnavailable`.
    fn audio_backend_available() -> bool {
        crate::audio::backend_available::<Self>()
    }

    /// Whether the target has a checked device-period path for service-owned
    /// streams. Targets without one reject service audio with
    /// `DeviceUnavailable` instead of leaving PCM queues undrained.
    fn service_audio_available() -> bool {
        false
    }

    /// Writes one kernel diagnostic line.
    fn log(text: &str);

    /// Used with interrupts disabled, and not kept across a switch.
    fn table() -> *mut ProcessTable;
    /// Loads a program. Returns the record of its memory and its first address,
    /// or one of the error codes above.
    fn load(path: &str) -> Result<(Process, u64), i32>;
    /// Loads a program with detailed errors. Existing targets keep their old
    /// loader and only translate its error code.
    fn load_detailed(path: &str) -> Result<(Process, u64), DetailedLoadError> {
        Self::load(path).map_err(DetailedLoadError::from)
    }
    /// Loads an ELF image retained in allocator-owned pages.
    fn load_memory(path: &str, first: u64, length: usize) -> Result<(Process, u64), i32>;
    fn write_process_context(process: &Process, address: u64, input: &[u8]) -> bool {
        let base = process.context_address;
        let Some(relative) = address.checked_sub(base) else {
            return false;
        };
        let Some(end) = relative.checked_add(input.len() as u64) else {
            return false;
        };
        if end > u64::from(process.context_pages) * crate::pages::PAGE_SIZE {
            return false;
        }
        let mut copied = 0;
        while copied < input.len() {
            let current = address + copied as u64;
            let Some(pointer) = Self::context_pointer(process, current) else {
                return false;
            };
            let offset = (current - base) as usize % crate::pages::PAGE_SIZE as usize;
            let count = (input.len() - copied).min(crate::pages::PAGE_SIZE as usize - offset);
            unsafe {
                core::ptr::copy_nonoverlapping(input.as_ptr().add(copied), pointer, count);
            }
            copied += count;
        }
        true
    }
    fn read_context(process: &Process, address: u64, output: &mut [u8]) -> bool {
        let base = process.context_address;
        let Some(relative) = address.checked_sub(base) else {
            return false;
        };
        let Some(end) = relative.checked_add(output.len() as u64) else {
            return false;
        };
        if end > u64::from(process.context_pages) * crate::pages::PAGE_SIZE {
            return false;
        }
        let mut copied = 0;
        while copied < output.len() {
            let current = address + copied as u64;
            let Some(pointer) = Self::context_pointer(process, current) else {
                return false;
            };
            let offset = (current - base) as usize % crate::pages::PAGE_SIZE as usize;
            let count = (output.len() - copied).min(crate::pages::PAGE_SIZE as usize - offset);
            unsafe {
                core::ptr::copy_nonoverlapping(pointer, output.as_mut_ptr().add(copied), count);
            }
            copied += count;
        }
        true
    }
    fn write_context(
        process: &mut Process,
        parent: Option<&Process>,
        arguments: &dyn TextSource,
        environment: &dyn TextSource,
        working_directory: Option<&str>,
        path: &str,
    ) -> Result<crate::process::Arguments, i32> {
        if arguments.len() > crate::process::ARGUMENT_BYTES
            || environment.len() > crate::process::ARGUMENT_BYTES
            || path.len() >= crate::process::EXECUTABLE_PATH_CAPACITY
            || working_directory
                .is_some_and(|path| path.len() >= crate::process::WORKING_DIRECTORY_CAPACITY)
        {
            return Err(ERROR_INVALID);
        }
        if !Self::map_context(
            process,
            crate::process::context_pages(arguments.len(), environment.len()),
        ) {
            return Err(ERROR_NO_MEMORY);
        }
        let process = &*process;
        let directory = process.context_address;
        let base = directory + crate::process::WORKING_DIRECTORY_CAPACITY as u64;
        let copy_source = |source: &dyn TextSource, destination: u64| -> Result<(), i32> {
            let mut offset = 0;
            while offset < source.len() {
                let count = (source.len() - offset).min(64);
                let mut bytes = [0; 64];
                if !source.read(offset, &mut bytes[..count])
                    || !Self::write_process_context(
                        process,
                        destination + offset as u64,
                        &bytes[..count],
                    )
                {
                    return Err(ERROR_NO_MEMORY);
                }
                offset += count;
            }
            Ok(())
        };
        copy_source(arguments, base)?;
        let environment_base = base + arguments.len() as u64;
        copy_source(environment, environment_base)?;
        let executable = environment_base + environment.len() as u64;
        if !Self::write_process_context(process, executable, path.as_bytes())
            || !Self::write_process_context(
                process,
                executable + path.len() as u64,
                b"\0",
            )
        {
            return Err(ERROR_NO_MEMORY);
        }
        let directory_length = if let Some(path) = working_directory {
            let length = path.len();
            let mut bytes = [0; crate::process::WORKING_DIRECTORY_CAPACITY];
            bytes[..length].copy_from_slice(path.as_bytes());
            if !Self::write_process_context(process, directory, &bytes[..length + 1]) {
                return Err(ERROR_NO_MEMORY);
            }
            length
        } else if let Some(parent) = parent {
            let source = parent.context_address;
            let length = (parent.arguments.directory_length as usize)
                .min(crate::process::WORKING_DIRECTORY_CAPACITY - 1);
            let mut copied = 0;
            while copied <= length {
                let count = (length + 1 - copied).min(64);
                let mut bytes = [0; 64];
                if !Self::read_context(parent, source + copied as u64, &mut bytes[..count])
                    || !Self::write_process_context(
                        process,
                        directory + copied as u64,
                        &bytes[..count],
                    )
                {
                    return Err(ERROR_INVALID);
                }
                copied += count;
            }
            length
        } else {
            if !Self::write_process_context(process, directory, b"/\0") {
                return Err(ERROR_NO_MEMORY);
            }
            1
        };
        Ok(crate::process::Arguments {
            address: base,
            count: arguments.count(),
            environment_address: environment_base,
            environment_count: environment.count(),
            directory_length: directory_length as u32,
        })
    }
    /// Releases everything a process holds except its memory.
    fn release_resources(id: u32);

    /// All memory for processes and their records, and how much of it is in use.
    fn total_memory() -> u64;
    fn used_memory() -> u64;
    fn now() -> u64 {
        Self::cpu_stats().0
    }

    /// Microseconds since the kernel started, without moving backwards.
    fn clock_us() -> u64 {
        crate::time::scale(Self::now(), 10_000, 1)
    }

    /// Seconds since 1970-01-01 UTC, if a clock source is known.
    fn date() -> Option<u64> {
        Self::network(|stack| stack.date())
    }

    /// Lets an operation use the network, with interrupts disabled. Afterwards the
    /// target sends the queued frames and passes on events.
    fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R;

    /// Used with interrupts disabled, and not kept across a switch.
    fn terminals() -> *mut Terminals;
    fn messages() -> *mut Messages;

    /// Allocates one zeroable physical page and its kernel address.
    fn allocate_page() -> Option<u64>;
    fn page_pointer(page: u64) -> Option<*mut u8>;
    fn free_page(page: u64);
    fn zero_page(page: u64) -> bool;
    /// Lets pending interrupts and thread switches happen between memory steps.
    fn pause();
    /// Lets an operation use the files without a thread switch. The caller's
    /// interrupt state is preserved. Returns `None` if there are none.
    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R>;

    /// Lets a path use files, sleeping if that filesystem needs its driver.
    fn files_at<R>(path: &str, operation: impl FnOnce(&mut dyn FileSystem) -> R) -> Option<R> {
        let _ = path;
        Self::files_with_interrupts(|files| operation(files))
    }

    #[cfg(test)]
    fn observe_file_operation() {}

    /// Like [`files`](Self::files), but enables interrupts for this operation.
    /// The switch before `files` takes its hold is harmless: no file access has
    /// started, and the next thread cannot still own the filesystem guard.
    fn files_with_interrupts<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        let saved = Self::interrupt_save();
        Self::enable_interrupts();
        let result = Self::files(operation);
        let _ = Self::interrupt_save();
        Self::interrupt_restore(saved);
        result
    }

    /// A registered user range, unregistered again when the guard is dropped.
    fn user_buffer(address: u64, length: usize, write: bool) -> Option<UserBuffer<Self>> {
        if length == 0 {
            return Self::user_memory(address, 0, write)
                .map(|pointer| UserBuffer::new(pointer, address, 0, false));
        }
        if length > u32::MAX as usize {
            return None;
        }
        Self::hold();
        let pointer = Self::user_memory(address, length, write);
        let registration = pointer.map(|_| Self::register_user_buffer(address, length));
        Self::release();
        match registration {
            Some(Some(true)) => Some(UserBuffer::new(pointer.unwrap(), address, length, true)),
            Some(None) => Some(UserBuffer::new(pointer.unwrap(), address, length, false)),
            _ => None,
        }
    }

    /// `None` means no registration is needed, `Some(true)` means registered,
    /// and `Some(false)` means that the range could not be registered.
    fn register_user_buffer(address: u64, length: usize) -> Option<bool> {
        #[cfg(not(test))]
        if !ANY_THREAD.load(core::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let Some(program) = Self::current_process() else {
            return None;
        };
        let current = Self::current_thread_process();
        locked::<Self, _>(|table| {
            if !table.get(program).threaded {
                return None;
            }
            let valid = current < table.len()
                && table.get(current).id != 0
                && table.program_index(current) == program;
            let reserved = valid
                && crate::messages::shared_range_busy::<Self>(table.get(program), address, length);
            Some(valid && !reserved && table.register_user_range(current, address, length))
        })
    }

    fn unregister_user_buffer(address: u64, length: usize) {
        let current = Self::current_thread_process();
        locked::<Self, _>(|table| {
            if current < table.len() && table.get(current).id != 0 {
                table.unregister_user_range(current, address, length);
            }
        });
    }

    /// Whether another thread of this program has a registered range overlapping
    /// the range that is about to be unmapped.
    fn user_range_busy(id: u32, address: u64, length: u64) -> bool {
        locked::<Self, _>(|table| {
            table
                .find(id)
                .is_some_and(|program| table.user_range_busy(program, address, length))
        })
    }

    /// Whether the running process may write all of this memory.
    fn writable(address: u64, length: usize) -> bool {
        Self::user_memory(address, length, true).is_some()
    }

    /// Copies from the running process, or returns `false` if it may not read it.
    fn copy_from_user(address: u64, output: &mut [u8]) -> bool {
        Self::hold();
        let input = Self::user_memory(address, output.len(), false);
        let result = input
            .map(|input| output.copy_from_slice(unsafe { &*input }))
            .is_some();
        Self::release();
        result
    }

    /// Copies to the running process, or returns `false` if it may not write it.
    fn copy_to_user(address: u64, input: &[u8]) -> bool {
        Self::hold();
        let output = Self::user_memory(address, input.len(), true);
        let result = output
            .map(|output| unsafe { (*output).copy_from_slice(input) })
            .is_some();
        Self::release();
        result
    }
}

#[derive(Clone, Copy)]
struct StackWarning {
    name: [u8; crate::process::NAME_CAPACITY],
    used: usize,
    threads: usize,
}

fn record_stack_warning<T: Target>(
    warning: &mut Option<StackWarning>,
    name: [u8; crate::process::NAME_CAPACITY],
    used: usize,
) {
    if used <= T::STACK_SIZE / 4 * 3 {
        return;
    }
    if let Some(current) = warning {
        current.threads += 1;
        if used > current.used {
            current.name = name;
            current.used = used;
        }
    } else {
        *warning = Some(StackWarning {
            name,
            used,
            threads: 1,
        });
    }
}

fn report_stack_warning<T: Target>(warning: Option<StackWarning>) {
    let Some(warning) = warning else { return };
    let length = warning
        .name
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(warning.name.len());
    let name = core::str::from_utf8(&warning.name[..length]).unwrap_or("?");
    if warning.threads == 1 {
        let _ = writeln!(
            KernelLog::<T>(core::marker::PhantomData),
            "kernel stack nearly full: {} of {} bytes used by {name}",
            warning.used,
            T::STACK_SIZE
        );
    } else {
        let _ = writeln!(
            KernelLog::<T>(core::marker::PhantomData),
            "kernel stack nearly full: {} of {} bytes used by {name} ({} threads)",
            warning.used,
            T::STACK_SIZE,
            warning.threads
        );
    }
}

/// Releases records and kernel stacks of additional threads that have already
/// left. The calling thread is never in this set.
pub(crate) fn reap_finished_threads<T: Target>() {
    let warning = locked::<T, _>(|table| {
        let mut warning = None;
        if table.finished_threads() == 0 {
            return warning;
        }
        let length = table.len();
        for thread in 0..length {
            if table.is_thread(thread)
                && table.get(thread).state == State::Exited
                && T::process_state(thread) == State::Exited
            {
                let name = table.get(thread).name;
                let used = T::release_thread(thread);
                table.remove_thread(thread);
                record_stack_warning::<T>(&mut warning, name, used);
            }
        }
        warning
    });
    report_stack_warning::<T>(warning);
}

/// Runs one operation on the table with interrupts disabled.
pub fn locked<T: Target, R>(operation: impl FnOnce(&mut ProcessTable) -> R) -> R {
    let saved = T::interrupt_save();
    let result = operation(unsafe { &mut *T::table() });
    T::interrupt_restore(saved);
    result
}

pub fn user_range_busy<T: Target>(id: u32, address: u64, length: u64) -> bool {
    T::user_range_busy(id, address, length)
}

fn code(error: Error) -> i32 {
    match error {
        Error::NotFound => ERROR_NOT_FOUND,
        Error::Busy => ERROR_BUSY,
    }
}

/// The state of a program across all of its threads.
pub fn program_state<T: Target>(program: usize) -> State {
    locked::<T, _>(|table| {
        let mut state = State::Exited;
        for thread in 0..table.len() {
            if table.get(thread).id == 0 || table.program_index(thread) != program {
                continue;
            }
            match T::process_state(thread) {
                State::Running => return State::Running,
                State::Ready => state = State::Ready,
                State::Blocked if state == State::Exited => state = State::Blocked,
                _ => {}
            }
        }
        state
    })
}

/// Whether every thread of a program has ended, so its address space is unused.
fn stopped<T: Target>(program: usize) -> bool {
    locked::<T, _>(|table| {
        table.program_stopped(program, |thread| T::process_state(thread) == State::Exited)
    })
}

/// Frees an ended program and all of its thread records and stacks.
fn reap<T: Target>(index: usize) -> Option<Process> {
    let saved = T::interrupt_save();
    if !stopped::<T>(index) {
        T::interrupt_restore(saved);
        return None;
    }
    let length = locked::<T, _>(|table| {
        if table.additional_threads() == 0 {
            0
        } else {
            table.len()
        }
    });
    let mut warning = None;
    for thread in 0..length {
        let additional = locked::<T, _>(|table| {
            thread != index && table.is_thread(thread) && table.program_index(thread) == index
        });
        if additional {
            let process = locked::<T, _>(|table| table.remove_thread(thread));
            let used = T::release_thread(thread);
            record_stack_warning::<T>(&mut warning, process.name, used);
        }
    }
    let (process, _) = locked::<T, _>(|table| table.remove(index));
    let used = T::release_thread(index);
    T::free_memory(&process);
    T::interrupt_restore(saved);
    // Too late for a stack that overflowed, but in time for the next change.
    if used > T::STACK_SIZE / 4 * 3 {
        let length = process
            .name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(process.name.len());
        let name = core::str::from_utf8(&process.name[..length]).unwrap_or("?");
        let _ = writeln!(
            KernelLog::<T>(core::marker::PhantomData),
            "kernel stack nearly full: {used} of {} bytes used by {name}",
            T::STACK_SIZE
        );
    }
    report_stack_warning::<T>(warning);
    Some(process)
}

/// Makes sure that the table has a free place.
pub(crate) fn make_place<T: Target>() -> Result<(), i32> {
    if locked::<T, _>(|table| table.free_index()).is_some() {
        return Ok(());
    }
    let order = order_for(size_of::<Processes>());
    let block = T::allocate_block(order).ok_or(ERROR_NO_MEMORY)?;
    if locked::<T, _>(|table| table.grow(unsafe { &mut *block.cast() })) {
        Ok(())
    } else {
        T::free_block(block, order);
        Err(ERROR_FULL)
    }
}

/// Loads a program and starts it. Returns its process ID.
pub fn start<T: Target>(path: &str, arguments: &[&str]) -> Result<u32, i32> {
    start_inner::<T>(path, &SliceText(arguments), None, false, None)
}

/// Loads and starts a program without hiding detailed load failures.
pub fn start_detailed<T: Target>(
    path: &str,
    arguments: &[&str],
) -> Result<u32, DetailedStartError> {
    let arguments = SliceText(arguments);
    if arguments.len() > crate::process::ARGUMENT_BYTES {
        return Err(DetailedStartError::Code(ERROR_INVALID));
    }
    load_and_start_with::<T, u32, DetailedStartError>(
        false,
        || T::load_detailed(path).map_err(DetailedStartError::Load),
        |program| {
            start_held::<T>(path, program, &arguments, false, None, &[], None)
                .map(|(id, _)| id)
                .map_err(DetailedStartError::Code)
        },
    )
}

/// Starts a kernel-owned program, not a child of the calling process.
pub fn start_detached<T: Target>(path: &str, arguments: &[&str]) -> Result<u32, i32> {
    start_inner::<T>(path, &SliceText(arguments), None, true, None)
}

/// Starts a saved fallback without accessing the file system.
pub fn start_memory<T: Target>(
    path: &str,
    first: u64,
    length: usize,
    arguments: &[&str],
) -> Result<u32, i32> {
    start_inner::<T>(
        path,
        &SliceText(arguments),
        Some((first, length)),
        true,
        None,
    )
}

pub fn start_with_streams<T: Target>(
    path: &str,
    arguments: &dyn TextSource,
    streams: Streams,
) -> Result<(u32, u32), i32> {
    load_and_start::<T, _>(path, None, false, |program| {
        let (id, index) =
            start_held::<T>(path, program, arguments, false, Some(streams), &[], None)?;
        Ok((id, locked::<T, _>(|table| table.get(index).pipeline)))
    })
}

pub fn start_with_streams_context<T: Target>(
    path: &str,
    arguments: &dyn TextSource,
    environment: &dyn TextSource,
    streams: Streams,
    working_directory: Option<&str>,
) -> Result<(u32, u32), i32> {
    if arguments.len() > crate::process::ARGUMENT_BYTES
        || environment.len() > crate::process::ARGUMENT_BYTES
    {
        return Err(ERROR_INVALID);
    }
    if let Some(directory) = working_directory {
        if !T::files_at(directory, |files| files.is_directory(directory)).unwrap_or(false) {
            return Err(ERROR_NOT_FOUND);
        }
    }
    load_and_start::<T, _>(path, None, false, |program| {
        let (id, index) = start_held::<T>(
            path,
            program,
            arguments,
            false,
            Some(streams),
            environment,
            working_directory,
        )?;
        Ok((id, locked::<T, _>(|table| table.get(index).pipeline)))
    })
}

pub fn start_packed<T: Target>(path: &str, arguments: &dyn TextSource) -> Result<u32, i32> {
    start_inner::<T>(path, arguments, None, false, None)
}

fn start_inner<T: Target>(
    path: &str,
    arguments: &dyn TextSource,
    saved: Option<(u64, usize)>,
    detached: bool,
    streams: Option<Streams>,
) -> Result<u32, i32> {
    if arguments.len() > crate::process::ARGUMENT_BYTES {
        return Err(ERROR_INVALID);
    }
    load_and_start::<T, _>(path, saved, detached, |program| {
        start_held::<T>(path, program, arguments, detached, streams, &[], None).map(|(id, _)| id)
    })
}

pub fn start_context<T: Target>(
    path: &str,
    arguments: &dyn TextSource,
    environment: &dyn TextSource,
) -> Result<u32, i32> {
    if arguments.len() > crate::process::ARGUMENT_BYTES
        || environment.len() > crate::process::ARGUMENT_BYTES
    {
        return Err(ERROR_INVALID);
    }
    load_and_start::<T, _>(path, None, false, |program| {
        start_held::<T>(path, program, arguments, false, None, environment, None).map(|(id, _)| id)
    })
}

/// Loads a program, and lets `start` add it to the table without a thread switch.
///
/// Loading a large program takes seconds. If a program asks for it, the others run between
/// the pages, and a kill of the caller waits for [`finish_busy`]. The kernel's own threads
/// may have locked something or enabled interrupts, so nothing else runs for them.
fn load_and_start<T: Target, R>(
    path: &str,
    saved: Option<(u64, usize)>,
    detached: bool,
    start: impl FnOnce((Process, u64)) -> Result<R, i32>,
) -> Result<R, i32> {
    load_and_start_with::<T, R, i32>(
        detached,
        move || match saved {
            Some((first, length)) => T::load_memory(path, first, length),
            None => T::load(path),
        },
        start,
    )
}

fn load_and_start_with<T: Target, R, E>(
    detached: bool,
    load: impl FnOnce() -> Result<(Process, u64), E>,
    start: impl FnOnce((Process, u64)) -> Result<R, E>,
) -> Result<R, E> {
    let alone = detached || T::current_process().is_none();
    if alone {
        T::hold();
    } else {
        set_busy::<T>();
    }
    while let Some(orphan) = locked::<T, _>(|table| table.orphan()) {
        if reap::<T>(orphan).is_none() {
            break;
        }
    }
    let program = load();
    if !alone {
        // No other start may choose the same place before this one has filled it.
        T::hold();
    }
    let result = program.and_then(start);
    T::release();
    result
}

#[inline(never)]
fn start_held<T: Target>(
    path: &str,
    (mut memory, entry): (Process, u64),
    arguments: &dyn TextSource,
    detached: bool,
    streams: Option<Streams>,
    environment: &dyn TextSource,
    working_directory: Option<&str>,
) -> Result<(u32, usize), i32> {
    make_place::<T>().inspect_err(|_| T::free_memory(&memory))?;
    let parent_record = (!detached)
        .then(T::current_process)
        .flatten()
        .map(|index| locked::<T, _>(|table| *table.get(index)));
    // The filesystem loader treats a launch path without a leading slash as root-relative.
    let mut executable = [0; crate::process::EXECUTABLE_PATH_CAPACITY];
    let executable_length = crate::process::normalize_executable_path(path, "/", &mut executable)
        .ok_or(ERROR_INVALID)?;
    let launch_path = core::str::from_utf8(&executable[..executable_length])
        .map_err(|_| ERROR_INVALID)?;
    let arguments = T::write_context(
        &mut memory,
        parent_record.as_ref(),
        arguments,
        environment,
        working_directory,
        launch_path,
    );
    let arguments = arguments.inspect_err(|_| T::free_memory(&memory))?;
    let arguments = Some(arguments);
    // Kernel thread IDs are numbered separately and must not be mistaken for PIDs.
    let parent = (!detached).then(T::current_process).flatten();
    let (index, id) = locked::<T, _>(|table| match streams {
        Some(streams) => table.add_with_streams(memory, path, arguments, parent, streams),
        None => table.add(memory, path, arguments, parent),
    });
    if streams.is_some() {
        if let Err(error) = crate::io::attach_process::<T>(index, id, streams.unwrap()) {
            locked::<T, _>(|table| table.remove(index));
            T::free_memory(&memory);
            return Err(error);
        }
    }
    if !T::start_thread(index, id, &memory, entry) {
        if streams.is_some() {
            crate::io::release_process::<T>(id);
        }
        locked::<T, _>(|table| table.remove(index));
        T::free_memory(&memory);
        return Err(ERROR_NO_MEMORY);
    }
    if streams.is_none() {
        crate::io::retain_process::<T>(id);
    }
    Ok((id, index))
}

/// Starts a program from the startup list and records its command and start time.
pub fn start_startup<T: Target>(
    command: &'static str,
    path: &str,
    arguments: &[&str],
) -> Result<u32, i32> {
    load_and_start::<T, _>(path, None, true, |program| {
        let (id, index) =
            start_held::<T>(path, program, &SliceText(arguments), true, None, &[], None)?;
        locked::<T, _>(|table| table.startup(index, command, T::now()));
        Ok(id)
    })
}

struct KernelLog<T>(core::marker::PhantomData<T>);

impl<T: Target> Write for KernelLog<T> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        T::log(text);
        Ok(())
    }
}

fn report_startup_exit<T: Target>(index: usize, status: i32) {
    let startup = locked::<T, _>(|table| table.get(index).startup);
    let Some((command, started)) = startup else {
        return;
    };
    let elapsed = T::now().wrapping_sub(started);
    if elapsed < 1000 {
        let _ = write!(
            KernelLog::<T>(core::marker::PhantomData),
            "{}: {} ended after {}.{:01} s with status {}\n",
            crate::settings::STARTUP,
            command,
            elapsed / 100,
            (elapsed % 100) / 10,
            status
        );
    }
}

/// Ends the running process, or the running kernel thread.
pub fn exit<T: Target>(status: i32) -> ! {
    let observed = status == EXIT_INTERRUPT
        && T::current_process()
            .is_some_and(|index| locked::<T, _>(|table| table.get(index).interrupt_seen));
    exit_with_reason::<T>(
        status,
        if observed {
            EndReason::Interrupt
        } else {
            EndReason::Exited
        },
    )
}

fn request_end<T: Target>(index: usize, status: i32, reason: EndReason) {
    locked::<T, _>(|table| {
        if table.additional_threads() == 0 {
            unsafe {
                (*table.record(index))
                    .ending
                    .get_or_insert((status, reason))
            };
        } else {
            for thread in 0..table.len() {
                if table.get(thread).id != 0 && table.program_index(thread) == index {
                    unsafe {
                        (*table.record(thread))
                            .ending
                            .get_or_insert((status, reason));
                    }
                }
            }
        }
        table.put_off_end(index, status, reason, true);
    });
}

fn other_busy<T: Target>(index: usize, current: usize) -> bool {
    locked::<T, _>(|table| {
        table.has_running_thread(index, |thread| {
            thread != current && table.get(thread).busy && T::process_state(thread) != State::Exited
        })
    })
}

/// Like [`exit`], for an end that the program did not choose itself.
pub fn exit_with_reason<T: Target>(status: i32, reason: EndReason) -> ! {
    let _ = T::interrupt_save();
    let Some(index) = T::current_process() else {
        T::exit_thread()
    };
    let current = T::current_thread_process();
    let length = locked::<T, _>(|table| {
        if table.additional_threads() == 0 {
            0
        } else {
            table.len()
        }
    });
    let deferred = other_busy::<T>(index, current);
    request_end::<T>(index, status, reason);
    for thread in 0..length {
        let other = locked::<T, _>(|table| {
            thread != current && table.get(thread).id != 0 && table.program_index(thread) == index
        });
        if other {
            let busy = locked::<T, _>(|table| table.get(thread).busy);
            if busy && deferred {
                locked::<T, _>(|table| unsafe {
                    (*table.record(thread))
                        .ending
                        .get_or_insert((status, reason));
                });
            } else {
                T::stop_thread(thread);
            }
        }
    }
    if deferred {
        if locked::<T, _>(|table| table.is_thread(current)) {
            locked::<T, _>(|table| table.mark_thread_exited(current));
        }
        T::exit_thread()
    }

    // The parent is woken only here, after every other thread has stopped. The
    // current thread stops immediately afterwards with interrupts disabled.
    let already_ended = locked::<T, _>(|table| table.get(index).state == State::Exited);
    if !already_ended {
        let id = T::current_id();
        crate::io::release_process::<T>(id);
        crate::audio::release_process::<T>(id);
        crate::messages::release_process::<T>(id);
        T::release_resources(id);
        report_startup_exit::<T>(index, status);
        if let Some(waiter) = locked::<T, _>(|table| table.end_with_reason(index, status, reason)) {
            T::wake(waiter);
        }
    }
    T::exit_thread()
}

fn wait_for<T: Target>(id: u32, early_interrupt: bool) -> Result<Process, i32> {
    loop {
        let saved = T::interrupt_save();
        let thread = T::current_thread();
        let result = match locked::<T, _>(|table| {
            table.wait(id, thread, T::current_process(), stopped::<T>)
        }) {
            Ok(Wait::Block) => {
                // Now it is the waiter, so the program leaves its status behind.
                let ended = early_interrupt
                    && crate::terminal_calls::take_interrupt::<T>()
                    && interrupt::<T>(id)
                    && !is_running::<T>(id);
                if !ended {
                    T::block_current();
                }
                None
            }
            Ok(Wait::Ended(index)) => reap::<T>(index).map(Ok),
            Err(error) => Some(Err(code(error))),
        };
        T::interrupt_restore(saved);
        if let Some(result) = result {
            return result;
        }
    }
}

/// Waits for the end of a process and returns its status.
pub fn wait<T: Target>(id: u32) -> Result<i32, i32> {
    wait_for::<T>(id, false).map(|process| process.exit_status)
}

/// Like [`wait`], and tells why it ended. A Ctrl+C from the time before the call counts.
pub fn wait_status<T: Target>(id: u32) -> Result<(EndReason, i32), i32> {
    wait_for::<T>(id, true).map(|process| {
        let (status, reason) = process
            .ending
            .unwrap_or((process.exit_status, EndReason::Exited));
        (reason, status)
    })
}

/// Lets the running program finish a driver operation: until [`finish_busy`], a kill
/// or Ctrl+C is only noted. The operation must end by itself in bounded time.
pub fn set_busy<T: Target>() {
    if T::current_process().is_some() {
        let index = T::current_thread_process();
        locked::<T, _>(|table| unsafe { (*table.record(index)).busy = true });
    }
}

/// Ends the running program now if it was killed since [`set_busy`].
pub fn finish_busy<T: Target>() {
    if T::current_process().is_none() {
        return;
    }
    let index = T::current_thread_process();
    let ending = locked::<T, _>(|table| {
        let process = unsafe { &mut *table.record(index) };
        process.busy = false;
        process.ending.take()
    });
    if let Some((status, reason)) = ending {
        exit_with_reason::<T>(status, reason);
    }
}

pub fn kill<T: Target>(id: u32) -> Result<(), i32> {
    if let Some(group) = pipeline_of::<T>(id) {
        while let Some(next) = next_in_pipeline::<T>(group) {
            kill_with_status::<T>(next, -1)?;
        }
        return Ok(());
    }
    kill_with_status::<T>(id, -1)
}

fn kill_with_status<T: Target>(id: u32, status: i32) -> Result<(), i32> {
    kill_with_reason::<T>(id, status, EndReason::Killed)
}

fn kill_with_reason<T: Target>(id: u32, status: i32, reason: EndReason) -> Result<(), i32> {
    let saved = T::interrupt_save();
    let result = locked::<T, _>(|table| table.prepare_kill(id, T::current_process(), stopped::<T>));
    if let Ok(index) = result {
        let length = locked::<T, _>(|table| table.len());
        let busy = locked::<T, _>(|table| {
            (0..length).any(|thread| {
                table.get(thread).id != 0
                    && table.program_index(thread) == index
                    && table.get(thread).busy
            })
        });
        if busy {
            for thread in 0..length {
                let member = locked::<T, _>(|table| {
                    table.get(thread).id != 0 && table.program_index(thread) == index
                });
                if !member {
                    continue;
                }
                let is_busy = locked::<T, _>(|table| table.get(thread).busy);
                if is_busy {
                    locked::<T, _>(|table| unsafe {
                        (*table.record(thread))
                            .ending
                            .get_or_insert((status, reason));
                    });
                } else {
                    T::stop_thread(thread);
                }
            }
            locked::<T, _>(|table| table.put_off_end(index, status, reason, false));
            T::interrupt_restore(saved);
            return Ok(());
        }
        crate::io::release_process::<T>(id);
        crate::audio::release_process::<T>(id);
        crate::messages::release_process::<T>(id);
        T::release_resources(id);
        for thread in 0..length {
            let member = locked::<T, _>(|table| {
                table.get(thread).id != 0 && table.program_index(thread) == index
            });
            if member {
                T::stop_thread(thread);
            }
        }
        report_startup_exit::<T>(index, status);
        match locked::<T, _>(|table| table.end_with_reason(index, status, reason)) {
            Some(waiter) => T::wake(waiter),
            None => {
                let _ = reap::<T>(index);
            }
        }
    }
    T::interrupt_restore(saved);
    result.map(|_| ()).map_err(code)
}

/// Returns the terminal of the running process, or 0 if it uses the text console.
pub fn current_terminal<T: Target>() -> u64 {
    locked::<T, _>(|table| T::current_process().map_or(0, |index| table.get(index).terminal))
}

pub fn current_output<T: Target>() -> (u32, u64) {
    locked::<T, _>(|table| {
        T::current_process().map_or((0, 0), |index| {
            let process = table.get(index);
            (process.output, process.terminal)
        })
    })
}

/// Ends the processes that use a closed terminal. They could no longer be seen
/// or reached. The caller cannot end itself here; it is marked instead, and
/// the kill syscall ends it.
pub fn end_terminal<T: Target>(terminal: u64) {
    let saved = T::interrupt_save();
    let current = T::current_process();
    let mut last = 0;
    while let Some((id, ends)) = locked::<T, _>(|table| table.detach_next(last, terminal, current))
    {
        if ends {
            let _ = kill::<T>(id);
        }
        last = id;
    }
    T::interrupt_restore(saved);
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum InterruptResult {
    Ended,
    Marked,
    Missing,
}

fn interrupt_one<T: Target>(id: u32) -> InterruptResult {
    let action = locked::<T, _>(|table| {
        let index = table.find(id)?;
        Some((index, table.interrupt(index)))
    });
    let Some((index, action)) = action else {
        return InterruptResult::Missing;
    };
    match action {
        Some(false) => {
            locked::<T, _>(|table| table.wake_threads(index, |thread| T::wake(thread)));
            T::notify(EVENT_KEY);
            InterruptResult::Marked
        }
        Some(true) | None => {
            if kill_with_reason::<T>(id, EXIT_INTERRUPT, EndReason::Interrupt).is_ok() {
                InterruptResult::Ended
            } else {
                InterruptResult::Missing
            }
        }
    }
}

fn pipeline_of<T: Target>(id: u32) -> Option<u32> {
    locked::<T, _>(|table| {
        table
            .find(id)
            .and_then(|index| (table.get(index).pipeline != 0).then_some(table.get(index).pipeline))
    })
}

/// A program of a pipeline that has not ended and does not end soon anyway.
fn next_in_pipeline<T: Target>(group: u32) -> Option<u32> {
    let current = T::current_process();
    locked::<T, _>(|table| {
        table
            .used()
            .find(|&index| {
                let process = table.get(index);
                Some(index) != current
                    && process.pipeline == group
                    && process.state != State::Exited
                    && process.ending.is_none()
            })
            .map(|index| table.get(index).id)
    })
}

fn interrupt_pipeline<T: Target>(group: u32) -> InterruptResult {
    let mut ended = false;
    while let Some(id) = next_in_pipeline::<T>(group) {
        if kill_with_reason::<T>(id, EXIT_INTERRUPT, EndReason::Interrupt).is_ok() {
            ended = true;
        } else {
            break;
        }
    }
    if ended {
        InterruptResult::Ended
    } else {
        InterruptResult::Missing
    }
}

/// Handles the foreground chain from its innermost program outwards. A program
/// that takes Ctrl+C itself stops the chain, leaving its waiting parent alive.
fn interrupt_chain<T: Target>(shell: u32, target: Option<u32>) -> InterruptResult {
    if let Some(group) = target.and_then(pipeline_of::<T>) {
        return interrupt_pipeline::<T>(group);
    }
    let saved = T::interrupt_save();
    let mut spared = None;
    let mut result = InterruptResult::Missing;
    while let Some(id) = locked::<T, _>(|table| table.foreground(shell, spared)) {
        if let Some(group) = pipeline_of::<T>(id) {
            T::interrupt_restore(saved);
            return interrupt_pipeline::<T>(group);
        }
        result = interrupt_one::<T>(id);
        match result {
            // One that is still busy stays in the chain for a moment.
            InterruptResult::Ended => {
                if is_running::<T>(id) {
                    spared = Some(id);
                }
            }
            InterruptResult::Marked => {
                T::interrupt_restore(saved);
                return result;
            }
            InterruptResult::Missing => {
                if spared.replace(id).is_some() {
                    break;
                }
            }
        }
    }
    if let Some(id) = target {
        result = interrupt_one::<T>(id);
    }
    T::interrupt_restore(saved);
    result
}

/// Handles the program in the foreground of a shell and its descendants.
/// Returns `false` if there is none.
pub fn interrupt_foreground<T: Target>(shell: u32) -> bool {
    interrupt_chain::<T>(shell, None) != InterruptResult::Missing
}

/// Handles a program and those it waits for. Returns `true` only if the program
/// itself ended; a first Ctrl+C merely marks it and the caller keeps waiting.
pub fn interrupt<T: Target>(id: u32) -> bool {
    interrupt_chain::<T>(id, Some(id)) == InterruptResult::Ended
}

pub fn is_running<T: Target>(id: u32) -> bool {
    locked::<T, _>(|table| table.find(id).is_some_and(|index| !stopped::<T>(index)))
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    use super::*;
    use crate::files::{RamEntry, RamFileSystem};
    use crate::sched::FIRST_PROCESS_THREAD;
    use crate::switching::Hardware;
    use std::boxed::Box;
    use std::cell::RefCell;
    use std::string::String;
    use std::vec::Vec;

    std::thread_local! {
        static NOTIFIED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    }

    /// Takes the kinds of events which were told to the threads.
    pub(crate) fn notifications() -> Vec<u32> {
        NOTIFIED.with(|notified| core::mem::take(&mut *notified.borrow_mut()))
    }

    static FALLBACK_IMAGE: [u8; 5000] = [b'f'; 5000];

    static TEST_ROOT: [RamEntry<'static>; 3] = [
        RamEntry::file("hello.txt", crate::files::EXAMPLE_HELLO),
        RamEntry::directory("docs", crate::files::EXAMPLE_DOCS),
        RamEntry::directory(
            "MantOS",
            &[
                RamEntry::directory(
                    "conf",
                    &[
                        RamEntry::file("modules.yml", b"modules:\n  - test-module\n"),
                        RamEntry::file("startup.yml", b"programs:\n  - /bin/good 7\n"),
                    ],
                ),
                RamEntry::directory(
                    "kernel",
                    &[
                        RamEntry::directory(
                            "current",
                            &[RamEntry::file("test-module", b"current")],
                        ),
                        RamEntry::directory(
                            "fallback",
                            &[RamEntry::file("test-module", &FALLBACK_IMAGE)],
                        ),
                    ],
                ),
            ],
        ),
    ];

    /// A target without real threads: each test plays them itself.
    pub(crate) struct Machine {
        table: ProcessTable,
        states: Vec<State>,
        current: Option<usize>,
        current_id: u32,
        ticks: u64,
        messages: Messages,
        startable: bool,
        audio_backend_available: bool,
        service_audio_available: bool,
        /// Blocks in use, and how many more there are.
        blocks: usize,
        available: usize,
        map_fails: bool,
        map_fails_at: Option<u64>,
        pause_kills: bool,
        kill_on_wait: bool,
        /// On the next wait, note whether this range is in use, then drain the pipe.
        probe_range_on_wait: Option<(u32, u64, u32)>,
        probed_range_busy: Option<bool>,
        /// Another thread kills this process while a program is loaded.
        load_kills: Option<u32>,
        module_files: bool,
        interrupts_disabled: bool,
        file_interrupts_enabled: bool,
        futex_wake_on_wait: Option<u64>,
        /// Changes the value on the second wait, without waking the waiter.
        futex_change_on_wait: Option<(u64, u32, usize)>,
        futex_wake_on_read: Option<u64>,
        freed: Vec<u64>,
        woken: Vec<usize>,
        /// Memory of the running process, from address zero.
        memory: Vec<u8>,
        context: Vec<u8>,
        printed: String,
        stack_used: usize,
    }

    std::thread_local! {
        static MACHINE: RefCell<Machine> = const { RefCell::new(Machine {
            table: ProcessTable::new(),
            states: Vec::new(),
            current: None,
            current_id: 7,
            ticks: 0,
            messages: Messages::new(),
            startable: true,
            audio_backend_available: true,
            service_audio_available: true,
            blocks: 0,
            available: usize::MAX,
            map_fails: false,
            map_fails_at: None,
            pause_kills: false,
            kill_on_wait: false,
            probe_range_on_wait: None,
            probed_range_busy: None,
            load_kills: None,
            module_files: false,
            interrupts_disabled: false,
            file_interrupts_enabled: false,
            futex_wake_on_wait: None,
            futex_change_on_wait: None,
            futex_wake_on_read: None,
            freed: Vec::new(),
            woken: Vec::new(),
            memory: Vec::new(),
            context: Vec::new(),
            printed: String::new(),
            stack_used: 0,
        }) };
    }

    fn machine<R>(operation: impl FnOnce(&mut Machine) -> R) -> R {
        MACHINE.with(|machine| operation(&mut machine.borrow_mut()))
    }

    pub(crate) fn set_running(process: Option<usize>, memory: &[u8]) {
        machine(|machine| {
            machine.current = process;
            machine.current_id = 7;
            machine.memory = memory.to_vec();
        });
    }

    pub(crate) fn set_current_id(id: u32) {
        machine(|machine| machine.current_id = id);
    }

    pub(crate) fn reset_messages() {
        machine(|machine| machine.messages = Messages::new());
    }

    pub(crate) fn set_ticks(ticks: u64) {
        machine(|machine| machine.ticks = ticks);
    }

    pub(crate) fn wake_futex_on_wait(address: u64) {
        machine(|machine| machine.futex_wake_on_wait = Some(address));
    }

    pub(crate) fn change_futex_on_wait(address: u64, value: u32) {
        machine(|machine| machine.futex_change_on_wait = Some((address, value, 2)));
    }

    pub(crate) fn wake_futex_on_read(address: u64) {
        machine(|machine| machine.futex_wake_on_read = Some(address));
    }

    pub(crate) fn set_available(available: usize) {
        machine(|machine| machine.available = available);
    }

    pub(crate) fn process_count() -> usize {
        machine(|machine| machine.table.count())
    }

    pub(crate) fn set_module_files(value: bool) {
        machine(|machine| machine.module_files = value);
    }

    pub(crate) fn file_interrupts_enabled() -> bool {
        machine(|machine| machine.file_interrupts_enabled)
    }

    pub(crate) fn interrupts_disabled() -> bool {
        machine(|machine| machine.interrupts_disabled)
    }

    pub(crate) fn reset_processes() {
        let ids = locked::<Machine, _>(|table| {
            table
                .used()
                .map(|index| table.get(index).id)
                .collect::<Vec<_>>()
        });
        for id in ids {
            let _ = kill::<Machine>(id);
            let _ = wait::<Machine>(id);
        }
        machine(|machine| {
            machine.messages = Messages::new();
            machine.futex_wake_on_wait = None;
            machine.futex_change_on_wait = None;
            machine.futex_wake_on_read = None;
        });
    }

    pub(crate) fn block_count() -> usize {
        machine(|machine| machine.blocks)
    }

    pub(crate) fn set_startable(value: bool) {
        machine(|machine| machine.startable = value);
    }

    pub(crate) fn set_audio_backend_available(value: bool) {
        machine(|machine| machine.audio_backend_available = value);
    }

    pub(crate) fn set_service_audio_available(value: bool) {
        machine(|machine| machine.service_audio_available = value);
    }

    pub(crate) fn crash_process(id: u32) {
        crate::audio::release_process::<Machine>(id);
        crate::messages::release_process::<Machine>(id);
        machine(|machine| {
            if let Some(index) = machine.table.find(id) {
                machine
                    .table
                    .end_with_reason(index, crate::process::EXIT_FAULT, EndReason::Fault);
                let length = machine.states.len().max(index + 1);
                machine.states.resize(length, State::Empty);
                machine.states[index] = State::Exited;
            }
        });
    }

    pub(crate) fn fail_map(value: bool) {
        machine(|machine| machine.map_fails = value);
    }

    pub(crate) fn fail_map_at(address: Option<u64>) {
        machine(|machine| machine.map_fails_at = address);
    }

    pub(crate) fn kill_on_pause(value: bool) {
        machine(|machine| machine.pause_kills = value);
    }

    pub(crate) fn probe_range_on_wait(id: u32, address: u64, pipe: u32) {
        machine(|machine| {
            machine.probe_range_on_wait = Some((id, address, pipe));
            machine.probed_range_busy = None;
        });
    }

    pub(crate) fn probed_range_busy() -> Option<bool> {
        machine(|machine| machine.probed_range_busy)
    }

    pub(crate) fn kill_on_wait(value: bool) {
        machine(|machine| machine.kill_on_wait = value);
    }

    pub(crate) fn with_messages<R>(operation: impl FnOnce(&mut Messages) -> R) -> R {
        let messages = machine(|machine| &mut machine.messages as *mut Messages);
        operation(unsafe { &mut *messages })
    }

    pub(crate) fn message_blocks() -> usize {
        machine(|machine| machine.blocks)
    }

    pub(crate) fn user_memory() -> Vec<u8> {
        machine(|machine| machine.memory.clone())
    }

    /// Takes the text on the screen.
    pub(crate) fn printed() -> String {
        machine(|machine| core::mem::take(&mut machine.printed))
    }

    impl Console for Machine {
        fn write_byte(byte: u8) {
            Self::write_character(byte.into());
        }
        fn write_text(text: &str) {
            machine(|machine| machine.printed.push_str(text));
        }
        fn write_character(character: char) {
            machine(|machine| machine.printed.push(character));
        }
        fn write_screen(text: &str) {
            Self::write_text(text);
        }
        fn read_key() -> Option<u8> {
            None
        }
        fn clear() {}
        fn set_cursor(_: usize, _: usize) -> bool {
            true
        }
    }

    fn block_layout(order: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(4096 << order, 4096 << order).unwrap()
    }

    impl Hardware for Machine {
        fn interrupt_save() -> usize {
            machine(|machine| {
                let saved = usize::from(machine.interrupts_disabled);
                machine.interrupts_disabled = true;
                saved
            })
        }
        fn interrupt_restore(saved: usize) {
            machine(|machine| machine.interrupts_disabled = saved != 0);
        }
        fn enable_interrupts() {
            machine(|machine| machine.interrupts_disabled = false);
        }
        fn allocate_block(order: usize) -> Option<*mut u8> {
            machine(|machine| {
                machine.available = machine.available.checked_sub(1)?;
                machine.blocks += 1;
                Some(unsafe { std::alloc::alloc(block_layout(order)) })
            })
        }
        fn free_block(block: *mut u8, order: usize) {
            machine(|machine| machine.blocks -= 1);
            unsafe { std::alloc::dealloc(block, block_layout(order)) };
        }
    }

    impl Threads for Machine {
        const STACK_SIZE: usize = 32768;
        fn current_thread() -> usize {
            0
        }
        fn current_thread_process() -> usize {
            machine(|machine| machine.current.unwrap_or(0))
        }
        fn current_thread_number() -> u32 {
            machine(|machine| machine.current_id)
        }
        fn current_process() -> Option<usize> {
            machine(|machine| {
                machine
                    .current
                    .filter(|index| {
                        *index < machine.table.len() && machine.table.get(*index).id != 0
                    })
                    .map(|index| machine.table.program_index(index))
            })
        }
        fn current_id() -> u32 {
            machine(|machine| machine.current_id)
        }
        fn process_state(process: usize) -> State {
            machine(|machine| machine.states.get(process).copied().unwrap_or(State::Empty))
        }
        fn yield_now() {}
        fn hold() {}
        fn release() {}
        fn clear_hold() {}
        /// The other threads run, and process 0 ends meanwhile.
        fn block_current() {
            let waiter = locked::<Self, _>(|table| table.end(0, 42));
            machine(|machine| {
                machine.states[0] = State::Exited;
                machine.woken.extend(waiter);
            });
        }
        fn wake(thread: usize) {
            machine(|machine| machine.woken.push(thread));
        }
        fn wait_event(ticks: u32) -> bool {
            machine(|machine| machine.ticks = machine.ticks.saturating_add(u64::from(ticks)));
            ticks == 1
        }
        fn wait_event_kind(ticks: u32, _mask: u32) -> bool {
            let change = machine(|machine| {
                let action = machine.futex_change_on_wait.as_mut()?;
                if action.2 == 1 {
                    Some((action.0, action.1))
                } else {
                    action.2 -= 1;
                    None
                }
            });
            if let Some((address, value)) = change {
                machine(|machine| {
                    machine.futex_change_on_wait = None;
                    let start = address as usize;
                    machine.memory[start..start + 4].copy_from_slice(&value.to_le_bytes());
                });
            }
            let wake = machine(|machine| machine.futex_wake_on_wait.take());
            if let Some(address) = wake {
                crate::thread::futex_wake::<Self>(address, u32::MAX);
            }
            let probe = machine(|machine| machine.probe_range_on_wait.take());
            if let Some((id, address, pipe)) = probe {
                let busy = user_range_busy::<Self>(id, address, 1);
                machine(|machine| machine.probed_range_busy = Some(busy));
                let mut output = [0; 64];
                crate::io::read_handle::<Self>(pipe, &mut output, false);
            }
            let kill = machine(|machine| core::mem::take(&mut machine.kill_on_wait));
            if kill {
                let (index, id) = machine(|machine| (machine.current, machine.current_id));
                machine(|machine| machine.current = None);
                let _ = crate::runtime::kill::<Machine>(id);
                machine(|machine| machine.current = index);
            }
            Self::wait_event(ticks)
        }
        fn notify(kind: u32) {
            NOTIFIED.with(|notified| notified.borrow_mut().push(kind));
        }
        fn return_event(_mask: u32) {}
        fn cpu_stats() -> (u64, u64) {
            (100, 25)
        }
        fn start_thread(process: usize, _: u32, _: &Process, _: u64) -> bool {
            machine(|machine| {
                if machine.startable {
                    let length = machine.states.len().max(process + 1);
                    machine.states.resize(length, State::Empty);
                    machine.states[process] = State::Ready;
                }
                machine.startable
            })
        }
        fn start_additional_thread(
            thread: usize,
            _: usize,
            _: u32,
            _: &Process,
            _: ThreadStart,
        ) -> bool {
            machine(|machine| {
                if machine.startable {
                    let length = machine.states.len().max(thread + 1);
                    machine.states.resize(length, State::Empty);
                    machine.states[thread] = State::Ready;
                }
                machine.startable
            })
        }
        fn stop_thread(process: usize) {
            machine(|machine| {
                let length = machine.states.len().max(process + 1);
                machine.states.resize(length, State::Empty);
                machine.states[process] = State::Exited;
            });
        }
        fn release_thread(process: usize) -> usize {
            machine(|machine| {
                assert_eq!(
                    machine.states[process],
                    State::Exited,
                    "still uses its stack"
                );
                machine.states[process] = State::Empty;
                machine.stack_used
            })
        }
        fn exit_thread() -> ! {
            panic!("thread ended")
        }
    }

    /// The machine has no page tables: its pages for arguments are one buffer.
    impl ProgramMemory for Machine {
        type Tables = crate::extra_memory::fake::Fake;

        fn with_tables<R>(_: *mut Process, _: impl FnOnce(&mut Self::Tables) -> R) -> R {
            unimplemented!("the machine has no page tables")
        }
        fn loaded_page(_: &Process, _: u64) -> Option<*mut u8> {
            unimplemented!("the machine has no page tables")
        }
        fn map_context(process: &mut Process, pages: u32) -> bool {
            process.context_pages = pages;
            true
        }
        fn context_pointer(process: &Process, address: u64) -> Option<*mut u8> {
            machine(|machine| {
                let offset = (address - process.context_address) as usize;
                if offset >= machine.context.len() {
                    machine.context.resize((offset / 4096 + 1) * 4096, 0);
                }
                Some(unsafe { machine.context.as_mut_ptr().add(offset) })
            })
        }
        fn free_memory(process: &Process) {
            machine(|machine| machine.freed.push(process.page_directory));
        }
        fn shared_range(_: u32, _: usize) -> Option<u64> {
            Some(0x1000_0000)
        }
        fn map_shared_page(_: u32, address: u64, _: *mut u8, _: bool) -> bool {
            !machine(|machine| {
                machine.map_fails || machine.map_fails_at == Some(address)
            })
        }
        fn unmap_shared_page(_: u32, _: u64) -> bool {
            true
        }
        fn user_memory(address: u64, length: usize, _: bool) -> Option<*mut [u8]> {
            let (pointer, wake) = machine(|machine| {
                let Ok(start) = usize::try_from(address) else { return (None, None) };
                let Some(end) = start.checked_add(length) else { return (None, None) };
                let Some(memory) = machine.memory.get_mut(start..end) else {
                    return (None, None);
                };
                let pointer = Some(memory as *mut [u8]);
                (pointer, machine.futex_wake_on_read.take())
            });
            if let Some(address) = wake {
                crate::thread::futex_wake::<Self>(address, u32::MAX);
            }
            pointer
        }
    }

    impl Target for Machine {
        type Files = RamFileSystem<'static>;
        type Console = Self;

        fn audio_backend_available() -> bool {
            machine(|machine| machine.audio_backend_available)
                || crate::audio::backend_available::<Self>()
        }

        fn service_audio_available() -> bool {
            machine(|machine| machine.service_audio_available)
        }

        fn log(text: &str) {
            machine(|machine| machine.printed.push_str(text));
        }
        fn now() -> u64 {
            machine(|machine| machine.ticks)
        }
        fn table() -> *mut ProcessTable {
            machine(|machine| &mut machine.table as *mut ProcessTable)
        }
        fn load(path: &str) -> Result<(Process, u64), i32> {
            if let Some(id) = machine(|machine| machine.load_kills.take()) {
                let current = machine(|machine| machine.current.take());
                assert_eq!(kill::<Self>(id), Ok(()));
                machine(|machine| machine.current = current);
            }
            if path != "/bin/good"
                && path != "bin/good"
                && !path.starts_with("/MantOS/kernel/current/")
            {
                return Err(ERROR_NOT_FOUND);
            }
            let pages = Process {
                image_pages: 3,
                stack_pages: 2,
                context_address: 0x1000,
                ..Process::EMPTY
            };
            Ok((
                Process {
                    page_directory: 0x7000,
                    ..pages
                },
                0x400000,
            ))
        }
        fn load_memory(path: &str, _: u64, _: usize) -> Result<(Process, u64), i32> {
            if !path.starts_with("/MantOS/kernel/fallback/") {
                return Err(ERROR_NOT_FOUND);
            }
            let pages = Process {
                image_pages: 3,
                stack_pages: 2,
                context_address: 0x1000,
                ..Process::EMPTY
            };
            Ok((
                Process {
                    page_directory: 0x7000,
                    ..pages
                },
                0x400000,
            ))
        }
        fn release_resources(_: u32) {}
        fn total_memory() -> u64 {
            1 << 24
        }
        fn used_memory() -> u64 {
            locked::<Self, _>(|table| {
                table
                    .used()
                    .map(|index| table.get(index).memory_bytes())
                    .sum()
            })
        }
        /// The only machine on its network: it receives what it sends.
        fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
            std::thread_local! {
                static STACK: RefCell<Box<Stack>> =
                    RefCell::new(Box::new(Stack::new()));
            }
            STACK.with(|stack| {
                let stack = &mut *stack.borrow_mut();
                stack.prepare(|| None, || Self::now(), || Self::clock_us());
                let result = operation(stack);
                while let Some(frame) = stack.frame_to_send().map(<[u8]>::to_vec) {
                    stack.frame_sent();
                    stack.receive_frame(&frame);
                }
                result
            })
        }
        fn messages() -> *mut Messages {
            machine(|machine| &mut machine.messages as *mut Messages)
        }
        fn allocate_page() -> Option<u64> {
            Self::allocate_block(0).map(|page| page as u64)
        }
        fn page_pointer(page: u64) -> Option<*mut u8> {
            Some(page as *mut u8)
        }
        fn free_page(page: u64) {
            Self::free_block(page as *mut u8, 0);
        }
        fn zero_page(page: u64) -> bool {
            unsafe { core::ptr::write_bytes(page as *mut u8, 0, 4096) };
            true
        }
        fn pause() {
            let kill = machine(|machine| core::mem::take(&mut machine.pause_kills));
            if kill {
                let id = machine(|machine| machine.current_id);
                crate::messages::release_process::<Self>(id);
            }
        }
        fn terminals() -> *mut Terminals {
            std::thread_local! {
                static TERMINALS: *mut Terminals = Box::into_raw(Box::new(Terminals::new()));
            }
            TERMINALS.with(|terminals| *terminals)
        }
        #[cfg(test)]
        fn observe_file_operation() {
            machine(|machine| machine.file_interrupts_enabled = !machine.interrupts_disabled);
        }
        fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            if machine(|machine| machine.module_files) {
                Some(operation(&mut RamFileSystem::new(&TEST_ROOT)))
            } else {
                Some(operation(&mut crate::files::example_image()))
            }
        }
    }

    #[test]
    fn detailed_start_separates_load_and_start_errors() {
        reset_processes();
        set_startable(true);
        assert_eq!(
            start_detailed::<Machine>("/bin/bad", &[]),
            Err(DetailedStartError::Load(DetailedLoadError::NotFound))
        );
        let too_long = "a".repeat(crate::process::ARGUMENT_BYTES);
        assert_eq!(
            start_detailed::<Machine>("/bin/bad", &[too_long.as_str()]),
            Err(DetailedStartError::Code(ERROR_INVALID))
        );
        set_startable(false);
        assert_eq!(
            start_detailed::<Machine>("/bin/good", &[]),
            Err(DetailedStartError::Code(ERROR_NO_MEMORY))
        );
        set_startable(true);
        reset_processes();
    }

    #[test]
    fn a_failed_start_leaves_nothing_behind() {
        assert_eq!(start::<Machine>("/bin/bad", &[]), Err(ERROR_NOT_FOUND));
        let too_long = "a".repeat(crate::process::ARGUMENT_BYTES);
        assert_eq!(
            start::<Machine>("/bin/good", &[too_long.as_str()]),
            Err(ERROR_INVALID)
        );
        machine(|machine| machine.startable = false);
        assert_eq!(start::<Machine>("/bin/good", &["a"]), Err(ERROR_NO_MEMORY));
        machine(|machine| {
            assert_eq!(
                (&machine.freed[..], machine.table.count()),
                (&[0x7000][..], 0)
            );
            assert_eq!(machine.blocks, 1, "only the table keeps its memory");
            (machine.startable, machine.available) = (false, 0);
        });
        assert_eq!(start::<Machine>("/bin/good", &["a"]), Err(ERROR_NO_MEMORY));
        machine(|machine| assert_eq!(machine.freed.len(), 2));
        machine(|machine| machine.startable = true);
        assert!(start::<Machine>("/bin/good", &[]).is_ok());
    }

    #[test]
    fn long_arguments_and_the_environment_follow_each_other() {
        let long = "a".repeat(5000);
        let arguments = [long.as_str(), "", "last"];
        let environment = ["HOME=/", long.as_str()];
        let id = start_context::<Machine>(
            "/bin/good",
            &SliceText(&arguments),
            &SliceText(&environment),
        )
        .unwrap();
        locked::<Machine, _>(|table| {
            let index = table.find(id).unwrap();
            let stored = *table.arguments(index).unwrap();
            let process = table.get(index);
            assert_eq!(process.context_pages, 3);
            let mut executable = [0; crate::process::EXECUTABLE_PATH_CAPACITY];
            let path_length = b"/bin/good".len();
            let executable_address = stored.executable_address::<Machine>(process).unwrap();
            assert!(Machine::read_context(
                process,
                executable_address,
                &mut executable[..=path_length]
            ));
            assert_eq!(&executable[..path_length], b"/bin/good");
            assert_eq!(executable[path_length], 0);
            let mut output = std::vec![0; 6000];
            for (index, text) in arguments.iter().enumerate() {
                let length = stored.get::<Machine>(process, index, &mut output);
                assert_eq!(length, Some(text.len()));
                assert_eq!(output[..=text.len()], [text.as_bytes(), b"\0"].concat());
            }
            assert_eq!(stored.get::<Machine>(process, 3, &mut output), None);
            let of_environment =
                |index| stored.length::<Machine>(process, stored.environment_address, 2, index);
            assert_eq!([0, 1, 2].map(of_environment), [Some(6), Some(5000), None]);
        });
    }

    #[test]
    fn root_relative_launch_paths_are_retained_as_absolute_paths() {
        let id = start::<Machine>("bin/good", &[]).unwrap();
        locked::<Machine, _>(|table| {
            let index = table.find(id).unwrap();
            let stored = *table.arguments(index).unwrap();
            let process = table.get(index);
            let address = stored.executable_address::<Machine>(process).unwrap();
            let mut output = [0; crate::process::EXECUTABLE_PATH_CAPACITY];
            assert!(Machine::read_context(process, address, &mut output));
            let length = output.iter().position(|byte| *byte == 0).unwrap();
            assert_eq!(&output[..length], b"/bin/good");
        });
    }

    #[test]
    fn hundreds_of_programs_run_at_once_and_free_everything() {
        let ids: Vec<_> = (0..500)
            .map(|_| start::<Machine>("/bin/good", &["x"]).unwrap())
            .collect();
        assert!(ids.iter().all(|&id| is_running::<Machine>(id)));
        locked::<Machine, _>(|table| assert_eq!((table.count(), table.running()), (500, 500)));
        for id in ids {
            assert_eq!(kill::<Machine>(id), Ok(()));
        }
        machine(|machine| {
            assert_eq!((machine.table.count(), machine.freed.len()), (0, 500));
            assert_eq!(
                machine.blocks,
                500usize.div_ceil(64),
                "only the table keeps its memory"
            );
        });
        machine(|machine| {
            machine.available = 0;
            machine.startable = false;
        });
        assert_eq!(start::<Machine>("/bin/good", &["x"]), Err(ERROR_NO_MEMORY));
        machine(|machine| machine.startable = true);
        assert!(
            start::<Machine>("/bin/good", &[]).is_ok(),
            "a free place needs no memory"
        );
    }

    #[test]
    fn waiting_blocks_until_the_end_and_frees_the_process() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert!(is_running::<Machine>(id));
        assert_eq!(wait::<Machine>(id), Ok(42));
        assert_eq!(wait::<Machine>(id), Err(ERROR_NOT_FOUND));
        machine(|machine| {
            assert_eq!(
                (&machine.woken[..], &machine.freed[..]),
                (&[0][..], &[0x7000][..])
            );
        });
    }

    fn running_index(id: u32) -> usize {
        locked::<Machine, _>(|table| table.find(id).unwrap())
    }

    fn end_without_waiter(id: u32, status: i32, reason: EndReason) {
        let index = running_index(id);
        locked::<Machine, _>(|table| table.end_with_reason(index, status, reason));
        machine(|machine| machine.states[index] = State::Exited);
    }

    fn call_wait_status(id: u32) -> (u64, u32, i32) {
        set_running(None, &[0; 8]);
        let result = crate::syscall::dispatch::<Machine>(
            crate::syscall::SYS_WAIT_STATUS,
            u64::from(id),
            0,
            0,
        );
        let memory = machine(|machine| machine.memory.clone());
        let exited = u32::from_le_bytes(memory[..4].try_into().unwrap());
        let status = i32::from_le_bytes(memory[4..8].try_into().unwrap());
        (result, exited, status)
    }

    #[test]
    fn wait_status_separates_every_reason_from_signed_status() {
        for (reason, status) in [
            (EndReason::Exited, 0),
            (EndReason::Killed, 0),
            (EndReason::Fault, 0),
            (EndReason::Interrupt, 0),
            (EndReason::Exited, -4),
            (EndReason::Exited, -1),
            (EndReason::Exited, 130),
            (EndReason::Exited, i32::MIN),
        ] {
            let id = start::<Machine>("/bin/good", &[]).unwrap();
            end_without_waiter(id, status, reason);
            assert_eq!(call_wait_status(id), (0, reason as u32, status));
        }
    }

    #[test]
    fn wait_status_finds_an_ended_program_even_without_a_waiter() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        end_without_waiter(id, -4, EndReason::Exited);
        assert_eq!(call_wait_status(id), (0, EndReason::Exited as u32, -4));
        assert_eq!(call_wait_status(id).0 as i64, -4);
    }

    #[test]
    fn observed_ctrl_c_and_an_ordinary_130_have_different_reasons() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert_eq!(register_interrupt(id), 0);
        set_running(None, b"");
        assert!(!interrupt::<Machine>(id));
        let index = running_index(id);
        set_running(Some(index), b"");
        assert_eq!(
            crate::syscall::dispatch::<Machine>(crate::syscall::SYS_INTERRUPTED, 0, 0, 0),
            1
        );
        assert!(std::panic::catch_unwind(|| exit::<Machine>(130)).is_err());
        machine(|machine| machine.states[index] = State::Exited);
        set_running(None, b"");
        assert_eq!(call_wait_status(id), (0, EndReason::Interrupt as u32, 130));

        let ordinary = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(ordinary);
        set_running(Some(index), b"");
        assert!(std::panic::catch_unwind(|| exit::<Machine>(130)).is_err());
        machine(|machine| machine.states[index] = State::Exited);
        set_running(None, b"");
        assert_eq!(
            call_wait_status(ordinary),
            (0, EndReason::Exited as u32, 130)
        );
    }

    #[test]
    fn wait_status_rejects_a_bad_output_without_reaping() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        end_without_waiter(id, 0, EndReason::Exited);
        set_running(None, &[0; 8]);
        let result = crate::syscall::dispatch::<Machine>(
            crate::syscall::SYS_WAIT_STATUS,
            u64::from(id),
            8,
            0,
        );
        assert_eq!(result, u64::MAX - 1);
        assert!(locked::<Machine, _>(|table| table.find(id).is_some()));
        assert_eq!(call_wait_status(id), (0, EndReason::Exited as u32, 0));
    }

    #[test]
    fn wait_status_reports_a_child_reaped_without_a_waiter() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        set_running(None, b"");
        assert_eq!(kill::<Machine>(id), Ok(()));
        assert_eq!(call_wait_status(id).0 as i64, ERROR_NOT_FOUND as i64);
    }

    fn register_interrupt(id: u32) -> u64 {
        let index = running_index(id);
        set_running(Some(index), b"");
        set_current_id(id);
        crate::syscall::dispatch::<Machine>(crate::syscall::SYS_INTERRUPTED, 0, 0, 0)
    }

    #[test]
    fn ctrl_c_marks_once_and_a_second_press_ends() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert_eq!(register_interrupt(id), 0);
        assert!(!interrupt::<Machine>(id));
        assert!(is_running::<Machine>(id));
        set_running(None, b"");
        assert!(interrupt::<Machine>(id));
        assert!(!is_running::<Machine>(id));
    }

    #[test]
    fn interrupted_call_takes_the_mark_and_normal_program_still_ends() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert_eq!(register_interrupt(id), 0);
        assert!(!interrupt::<Machine>(id));
        assert_eq!(
            crate::syscall::dispatch::<Machine>(crate::syscall::SYS_INTERRUPTED, 0, 0, 0),
            1
        );
        assert_eq!(
            crate::syscall::dispatch::<Machine>(crate::syscall::SYS_INTERRUPTED, 0, 0, 0),
            0
        );
        set_running(None, b"");
        assert!(!interrupt::<Machine>(id));
        assert!(interrupt::<Machine>(id));

        let normal = start::<Machine>("/bin/good", &[]).unwrap();
        assert!(interrupt::<Machine>(normal));
        assert!(!is_running::<Machine>(normal));
    }

    #[test]
    fn kill_still_ends_a_program_that_takes_ctrl_c() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert_eq!(register_interrupt(id), 0);
        assert!(!interrupt::<Machine>(id));
        set_running(None, b"");
        assert_eq!(kill::<Machine>(id), Ok(()));
        assert!(!is_running::<Machine>(id));
    }

    #[test]
    fn a_mark_wakes_a_waiting_thread() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(id);
        assert_eq!(register_interrupt(id), 0);
        machine(|machine| machine.states[index] = State::Blocked);
        set_running(None, b"");
        assert!(!interrupt::<Machine>(id));
        machine(|machine| assert!(machine.woken.contains(&(FIRST_PROCESS_THREAD + index))));
        assert!(is_running::<Machine>(id));
    }

    #[test]
    fn startup_exit_is_reported_only_within_ten_seconds() {
        set_ticks(0);
        let early = start_startup::<Machine>("/bin/good 7", "/bin/good", &[]).unwrap();
        set_ticks(30);
        assert_eq!(kill_with_status::<Machine>(early, 1), Ok(()));
        assert_eq!(
            printed(),
            "/MantOS/conf/startup.yml: /bin/good 7 ended after 0.3 s with status 1\n"
        );
        machine(|machine| assert_eq!(machine.table.count(), 0));

        let late = start_startup::<Machine>("/bin/good 8", "/bin/good", &[]).unwrap();
        set_ticks(1030);
        assert_eq!(kill_with_status::<Machine>(late, 1), Ok(()));
        assert_eq!(printed(), "");
    }

    #[test]
    fn a_startup_command_survives_reading_other_settings() {
        set_ticks(0);
        set_running(None, b"");
        set_module_files(true);
        let mut log = String::new();
        let mut started = 0;
        // SAFETY: Only this test uses the startup list.
        unsafe {
            crate::settings::start_programs::<Machine>("programs:\n", &mut log, &mut |_, id| {
                started = id;
            });
            let other = crate::settings::load::<Machine, _>(
                "/MantOS/conf/modules.yml",
                &mut log,
                |_| Ok(()),
            );
            assert_eq!(other, Some(()));
        }
        assert_eq!(kill_with_status::<Machine>(started, 1), Ok(()));
        assert_eq!(
            printed(),
            "/MantOS/conf/startup.yml: /bin/good 7 ended after 0.0 s with status 1\n"
        );
    }

    #[test]
    fn a_startup_fault_is_reported_and_reaped_after_exit() {
        let id = start_startup::<Machine>("/bin/good", "/bin/good", &[]).unwrap();
        let index = running_index(id);
        set_running(Some(index), b"");
        set_current_id(id);
        let result = std::panic::catch_unwind(|| exit::<Machine>(crate::process::EXIT_FAULT));
        assert!(result.is_err());
        assert_eq!(
            printed(),
            "/MantOS/conf/startup.yml: /bin/good ended after 0.0 s with status 139\n"
        );
        machine(|machine| machine.states[index] = State::Exited);
        set_running(None, b"");
        let next = start::<Machine>("/bin/good", &[]).unwrap();
        assert_ne!(next, id);
        machine(|machine| {
            assert_eq!(machine.table.count(), 1);
            assert_eq!(machine.freed, [0x7000]);
        });
    }

    fn wait_chain(shell: u32, parent: u32, child: u32) {
        let shell_index = running_index(shell);
        let parent_index = running_index(parent);
        locked::<Machine, _>(|table| {
            table
                .wait(
                    child,
                    FIRST_PROCESS_THREAD + parent_index,
                    Some(parent_index),
                    |_| false,
                )
                .unwrap();
            table
                .wait(
                    parent,
                    FIRST_PROCESS_THREAD + shell_index,
                    Some(shell_index),
                    |_| false,
                )
                .unwrap();
        });
    }

    #[test]
    fn interrupt_ends_target_after_its_normal_child() {
        let shell = start::<Machine>("/bin/good", &[]).unwrap();
        let parent = start::<Machine>("/bin/good", &[]).unwrap();
        let child = start::<Machine>("/bin/good", &[]).unwrap();
        wait_chain(shell, parent, child);
        set_running(Some(running_index(shell)), b"");
        assert!(interrupt::<Machine>(parent));
        assert!(!is_running::<Machine>(parent));
        assert!(!is_running::<Machine>(child));
    }

    #[test]
    fn interrupt_marks_registered_parent_after_its_normal_child() {
        let shell = start::<Machine>("/bin/good", &[]).unwrap();
        let parent = start::<Machine>("/bin/good", &[]).unwrap();
        let child = start::<Machine>("/bin/good", &[]).unwrap();
        wait_chain(shell, parent, child);
        assert_eq!(register_interrupt(parent), 0);
        set_running(Some(running_index(shell)), b"");
        assert!(!interrupt::<Machine>(parent));
        assert!(is_running::<Machine>(parent));
        assert!(!is_running::<Machine>(child));
    }

    #[test]
    fn finished_additional_threads_report_their_stack_warning_once() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(id);
        let (thread, _) = locked::<Machine, _>(|table| table.add_thread(index));
        machine(|machine| {
            let length = machine.states.len().max(thread + 1);
            machine.states.resize(length, State::Empty);
            machine.states[thread] = State::Exited;
            machine.stack_used = 24 * 1024 + 1;
        });
        locked::<Machine, _>(|table| table.mark_thread_exited(thread));
        reap_finished_threads::<Machine>();
        let output = printed();
        assert_eq!(output.matches("kernel stack nearly full").count(), 1);
        assert!(output.contains("24577 of 32768 bytes used by good"));
        assert_eq!(locked::<Machine, _>(|table| table.additional_threads()), 0);
        reap_finished_threads::<Machine>();
        assert_eq!(printed(), "");
    }

    #[test]
    fn additional_threads_at_or_below_the_warning_threshold_are_not_reported() {
        assert_eq!(<Machine as Threads>::STACK_SIZE, 32 * 1024);
        for used in [24 * 1024 - 1, 24 * 1024] {
            let id = start::<Machine>("/bin/good", &[]).unwrap();
            let index = running_index(id);
            let (thread, _) = locked::<Machine, _>(|table| table.add_thread(index));
            machine(|machine| {
                let length = machine.states.len().max(thread + 1);
                machine.states.resize(length, State::Empty);
                machine.states[thread] = State::Exited;
                machine.stack_used = used;
            });
            locked::<Machine, _>(|table| table.mark_thread_exited(thread));
            reap_finished_threads::<Machine>();
            assert_eq!(printed(), "");
            assert_eq!(locked::<Machine, _>(|table| table.additional_threads()), 0);
        }
    }

    #[test]
    fn reap_reports_additional_threads_before_freeing_the_program() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(id);
        let threads = locked::<Machine, _>(|table| {
            let (first, _) = table.add_thread(index);
            let (second, _) = table.add_thread(index);
            [first, second]
        });
        machine(|machine| {
            let length = machine.states.len().max(threads[1] + 1);
            machine.states.resize(length, State::Empty);
            for thread in [index, threads[0], threads[1]] {
                machine.states[thread] = State::Exited;
            }
            machine.stack_used = <Machine as Threads>::STACK_SIZE / 4 * 3 + 1;
        });
        locked::<Machine, _>(|table| {
            table.end(index, 0);
        });
        assert!(reap::<Machine>(index).is_some());
        let output = printed();
        assert_eq!(output.matches("kernel stack nearly full").count(), 2);
        assert!(output.contains("(2 threads)"));
        assert_eq!(locked::<Machine, _>(|table| table.count()), 0);
    }

    #[test]
    fn reap_refuses_a_program_whose_thread_is_still_active() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(id);
        let freed = machine(|machine| machine.freed.len());
        locked::<Machine, _>(|table| {
            table.end(index, 0);
        });
        assert!(reap::<Machine>(index).is_none());
        machine(|machine| {
            assert_eq!(machine.table.count(), 1);
            assert_eq!(machine.freed.len(), freed);
            machine.states[index] = State::Exited;
        });
        assert!(reap::<Machine>(index).is_some());
        machine(|machine| assert_eq!(machine.table.count(), 0));
    }

    #[test]
    fn a_busy_program_ends_only_after_its_operation() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(id);
        machine(|machine| machine.current = Some(index));
        set_busy::<Machine>();
        machine(|machine| machine.current = None);
        assert_eq!(kill_with_status::<Machine>(id, 7), Ok(()));
        assert_eq!(kill::<Machine>(id), Ok(()), "a second one changes nothing");
        assert!(is_running::<Machine>(id));
        machine(|machine| {
            assert_eq!(
                machine.table.get(index).ending,
                Some((7, EndReason::Killed))
            );
            assert!(machine.freed.is_empty());
        });
        machine(|machine| machine.current = Some(index));
        let ended = std::panic::catch_unwind(finish_busy::<Machine>);
        assert!(ended.is_err(), "the thread stops here");
        machine(|machine| {
            machine.current = None;
            machine.states[index] = State::Exited;
            assert_eq!(machine.table.get(index).exit_status, 7);
            assert_eq!(machine.table.orphan(), Some(index), "nobody asks for it");
        });
        reap::<Machine>(index);
        machine(|machine| assert_eq!(machine.table.count(), 0));
    }

    #[test]
    fn a_program_killed_while_it_starts_another_one_gives_everything_back() {
        use crate::syscall::{dispatch, SYS_RUN};
        let parent = start::<Machine>("/bin/good", &[]).unwrap();
        let index = running_index(parent);
        let blocks = machine(|machine| machine.blocks);
        set_running(Some(index), b"/bin/good\0");
        machine(|machine| machine.load_kills = Some(parent));
        let ended = std::panic::catch_unwind(|| dispatch::<Machine>(SYS_RUN, 0, 0, 0));
        assert!(ended.is_err(), "the thread stops at the end of the call");
        machine(|machine| {
            machine.current = None;
            machine.states[index] = State::Exited;
            assert_eq!(machine.table.get(index).exit_status, -1);
            assert_eq!(machine.table.count(), 2, "the other one has started");
            assert_eq!(
                machine.blocks, blocks,
                "the copied path and arguments are freed"
            );
        });
    }

    #[test]
    fn a_pipeline_with_a_busy_program_can_be_killed() {
        let ids = [0; 2].map(|_| start::<Machine>("/bin/good", &[]).unwrap());
        for id in ids {
            let index = running_index(id);
            locked::<Machine, _>(|table| unsafe { (*table.record(index)).pipeline = ids[0] });
        }
        let busy = running_index(ids[0]);
        locked::<Machine, _>(|table| unsafe { (*table.record(busy)).busy = true });
        assert_eq!(kill::<Machine>(ids[0]), Ok(()));
        assert!(is_running::<Machine>(ids[0]) && !is_running::<Machine>(ids[1]));
        assert!(interrupt_pipeline::<Machine>(ids[0]) == InterruptResult::Missing);
        machine(|machine| machine.states[busy] = State::Exited);
        locked::<Machine, _>(|table| table.end_with_reason(busy, -1, EndReason::Killed));
        reap::<Machine>(busy);
    }

    #[test]
    fn a_killed_process_is_freed_at_once_unless_something_waits_for_it() {
        let id = start::<Machine>("/bin/good", &[]).unwrap();
        assert_eq!(kill::<Machine>(id), Ok(()));
        assert_eq!(kill::<Machine>(id), Err(ERROR_NOT_FOUND));
        machine(|machine| assert_eq!(machine.freed, [0x7000]));

        let id = start::<Machine>("/bin/good", &[]).unwrap();
        locked::<Machine, _>(|table| table.wait(id, 1, None, |_| false)).unwrap();
        assert_eq!(kill::<Machine>(id), Ok(()));
        machine(|machine| {
            assert_eq!(machine.freed, [0x7000], "the waiter frees it");
            assert_eq!(machine.woken, [1]);
        });
    }
}
