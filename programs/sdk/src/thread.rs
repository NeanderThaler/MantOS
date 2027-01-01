//! Threads, a small mutex, and a futex-based event.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::target::{
    from_u32, from_usize, pointer as ptr, signed_result, syscall1, syscall3,
};

use crate::{
    SYS_FUTEX_WAIT, SYS_FUTEX_WAKE, SYS_THREAD_EXIT, SYS_THREAD_NUMBER, SYS_THREAD_START,
    SYS_THREAD_START_GROW,
};

const PAGE_SIZE: usize = 4096;
const THREAD_START_GROW_VERSION: usize = 1;

static THREADED: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct Start {
    entry: usize,
    stack_top: usize,
    argument: usize,
    thread_pointer: usize,
    stack_bytes: usize,
}

#[repr(C)]
struct LegacyStart {
    entry: usize,
    stack_top: usize,
    argument: usize,
    thread_pointer: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grow_and_legacy_records_keep_their_word_layouts() {
        assert_eq!(core::mem::size_of::<Start>(), 5 * core::mem::size_of::<usize>());
        assert_eq!(
            core::mem::size_of::<LegacyStart>(),
            4 * core::mem::size_of::<usize>()
        );
        let start = Start {
            entry: 1,
            stack_top: 2,
            argument: 3,
            thread_pointer: 4,
            stack_bytes: 2 * PAGE_SIZE | THREAD_START_GROW_VERSION,
        };
        assert_eq!(start.stack_bytes & 0xfff, THREAD_START_GROW_VERSION);
        assert_eq!(start.stack_bytes & !0xfff, 2 * PAGE_SIZE);
    }

    #[test]
    fn x86_start_uses_the_call_wrapper() {
        #[cfg(target_arch = "x86_64")]
        {
            assert_eq!(start_entry(), mantos_sdk_thread_entry as *const () as usize);
            assert_ne!(start_entry(), mantos_sdk_thread_entry_impl as *const () as usize);
        }
        #[cfg(not(target_arch = "x86_64"))]
        assert_eq!(start_entry(), thread_entry as *const () as usize);
    }
}

/// A running thread and the user stack belonging to it.
pub struct Thread {
    number: usize,
    stack: usize,
    stack_bytes: usize,
    join: usize,
}

impl Thread {
    pub fn number(&self) -> usize {
        self.number
    }

    /// Waits for the thread to leave and returns its user stack to the program.
    pub fn join(self) -> Result<(), i64> {
        loop {
            let join = self.join as *const u32;
            let expected = unsafe { core::ptr::read_volatile(join) };
            if expected == 0 {
                break;
            }
            let result = futex_wait(self.join, expected, 0);
            if result < 0 {
                return Err(result);
            }
        }
        let _ = current();
        let result = crate::memory_unmap(self.stack, self.stack_bytes);
        if result == 0 {
            Ok(())
        } else {
            Err(result)
        }
    }
}

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".text",
    ".global mantos_sdk_thread_entry",
    "mantos_sdk_thread_entry:",
    "call mantos_sdk_thread_entry_impl",
    "1: jmp 1b",
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    fn mantos_sdk_thread_entry();
}

#[no_mangle]
extern "C" fn mantos_sdk_thread_entry_impl(call: usize) {
    let call = call as *const usize;
    let function: extern "C" fn(usize) = unsafe { core::mem::transmute(call.read()) };
    let argument = unsafe { call.add(1).read() };
    let join = unsafe { call.add(2).read() };
    function(argument);
    exit_thread(join);
}

// iretq enters with a page-aligned RSP. The wrapper's call supplies the
// return address and the eight-byte offset required by the x86-64 ABI.
#[cfg(target_arch = "x86_64")]
fn start_entry() -> usize {
    mantos_sdk_thread_entry as *const () as usize
}

#[cfg(not(target_arch = "x86_64"))]
fn start_entry() -> usize {
    mantos_sdk_thread_entry_impl as *const () as usize
}

/// Starts a function on a bounded stack in this program's address space. The
/// guard page stays closed while the remaining stack pages grow on demand.
pub fn spawn(
    function: extern "C" fn(usize),
    argument: usize,
    stack_bytes: usize,
) -> Result<Thread, i64> {
    spawn_impl(function, argument, stack_bytes, true)
}

/// Starts with the original fixed mapping and four-word start record.
pub fn spawn_legacy(
    function: extern "C" fn(usize),
    argument: usize,
    stack_bytes: usize,
) -> Result<Thread, i64> {
    spawn_impl(function, argument, stack_bytes, false)
}

fn spawn_impl(
    function: extern "C" fn(usize),
    argument: usize,
    stack_bytes: usize,
    grow: bool,
) -> Result<Thread, i64> {
    mark_threaded();
    let Some(stack_bytes) = stack_bytes
        .max(PAGE_SIZE)
        .checked_next_multiple_of(PAGE_SIZE)
    else {
        return Err(-1);
    };
    let mapping_bytes = if grow {
        stack_bytes.checked_add(2 * PAGE_SIZE)
    } else {
        stack_bytes.checked_add(PAGE_SIZE)
    };
    let Some(mapping_bytes) = mapping_bytes else {
        return Err(-1);
    };
    let initial_bytes = if grow { 3 * PAGE_SIZE } else { mapping_bytes };
    let mapping = crate::memory_map(initial_bytes);
    if mapping <= 0 {
        return Err(mapping);
    }
    let mapping = mapping as usize;
    let (guard, stack, call) = if grow {
        (mapping + PAGE_SIZE, mapping + 2 * PAGE_SIZE, mapping)
    } else {
        (mapping, mapping + PAGE_SIZE, mapping + PAGE_SIZE)
    };
    let result = crate::memory_guard(guard);
    if result < 0 {
        let _ = crate::memory_unmap(mapping, initial_bytes);
        return Err(result);
    }
    let tls = call + 3 * core::mem::size_of::<usize>();
    let join = call + 4 * core::mem::size_of::<usize>();
    unsafe {
        (call as *mut usize).write(function as usize);
        (call as *mut usize).add(1).write(argument);
        (call as *mut usize).add(2).write(join);
        (tls as *mut usize).write(tls);
        (join as *mut u32).write(1);
    }
    let number = if grow {
        let start = Start {
            entry: start_entry(),
            stack_top: stack + stack_bytes,
            argument: call,
            thread_pointer: tls,
            stack_bytes: stack_bytes | THREAD_START_GROW_VERSION,
        };
        signed_result(syscall1(SYS_THREAD_START_GROW, ptr(&start)))
    } else {
        let start = LegacyStart {
            entry: start_entry(),
            stack_top: stack + stack_bytes,
            argument: call,
            thread_pointer: tls,
        };
        signed_result(syscall1(SYS_THREAD_START, ptr(&start)))
    };
    if number < 0 {
        let _ = crate::memory_unmap(mapping, initial_bytes);
        return Err(number);
    }
    Ok(Thread {
        number: number as usize,
        stack: mapping,
        stack_bytes: mapping_bytes,
        join,
    })
}

/// Ends the calling thread. The address is a 32-bit join word, or zero.
pub fn exit_thread(address: usize) -> ! {
    syscall1(SYS_THREAD_EXIT, from_usize(address));
    loop {
        core::hint::spin_loop();
    }
}

pub fn current() -> usize {
    signed_result(syscall1(SYS_THREAD_NUMBER, 0)) as usize
}

/// The PC reads the pointer through `fs:0`; ARM reads TPIDRURO directly.
pub fn pointer() -> usize {
    #[cfg(target_arch = "x86_64")]
    let pointer: usize = if current() < 0x4000_0000 {
        0
    } else {
        let pointer: usize;
        unsafe {
            core::arch::asm!("mov {}, qword ptr fs:[0]", out(reg) pointer, options(nomem, nostack));
        }
        pointer
    };
    #[cfg(target_arch = "arm")]
    let pointer: usize;
    #[cfg(target_arch = "arm")]
    unsafe {
        core::arch::asm!("mrc p15, 0, {}, c13, c0, 3", out(reg) pointer, options(nomem, nostack));
    }
    pointer
}

fn futex_wait(address: usize, expected: u32, ticks: u32) -> i64 {
    signed_result(syscall3(
        SYS_FUTEX_WAIT,
        from_usize(address),
        from_u32(expected),
        from_u32(ticks),
    ))
}

fn futex_wake(address: usize, count: u32) -> u32 {
    signed_result(syscall3(
        SYS_FUTEX_WAKE,
        from_usize(address),
        from_u32(count),
        0,
    )) as u32
}

/// A spinlock that sleeps in the futex queue instead of burning CPU.
pub struct Mutex<T> {
    state: AtomicU32,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self {
            state: AtomicU32::new(0),
            value: UnsafeCell::new(value),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        loop {
            if self
                .state
                .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                break;
            }
            let expected = self.state.load(Ordering::Acquire);
            if expected == 1 {
                let _ = self.state.compare_exchange(1, 2, Ordering::Acquire, Ordering::Relaxed);
            }
            if self.state.load(Ordering::Acquire) == 2 {
                let _ = futex_wait(&self.state as *const AtomicU32 as usize, 2, 0);
            }
        }
        MutexGuard { mutex: self }
    }
}

pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        unsafe { &*self.mutex.value.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.mutex.value.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        if self.mutex.state.swap(0, Ordering::AcqRel) == 2 {
            futex_wake(&self.mutex.state as *const AtomicU32 as usize, u32::MAX);
        }
    }
}

/// A resettable event whose waiters sleep on a futex.
pub struct Event {
    state: AtomicU32,
}

impl Event {
    pub const fn new() -> Self {
        Self {
            state: AtomicU32::new(0),
        }
    }

    pub fn wait(&self) {
        loop {
            let expected = self.state.load(Ordering::Acquire);
            if expected != 0 {
                return;
            }
            let _ = futex_wait(&self.state as *const AtomicU32 as usize, expected, 0);
        }
    }

    pub fn set(&self) {
        self.state.store(1, Ordering::Release);
        futex_wake(&self.state as *const AtomicU32 as usize, u32::MAX);
    }

    pub fn reset(&self) {
        self.state.store(0, Ordering::Release);
    }

    pub fn is_set(&self) -> bool {
        self.state.load(Ordering::Acquire) != 0
    }
}

impl Default for Event {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn mark_threaded() {
    THREADED.store(true, Ordering::Release);
}

#[cfg(all(feature = "alloc", not(test), target_os = "none"))]
pub(crate) fn threaded() -> bool {
    THREADED.load(Ordering::Acquire)
}
