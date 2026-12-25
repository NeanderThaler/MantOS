//! Threads, a small mutex, and a futex-based event.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::target::{
    from_u32, from_usize, pointer as ptr, signed_result, syscall1, syscall3,
};

use crate::{
    SYS_FUTEX_WAIT, SYS_FUTEX_WAKE, SYS_THREAD_EXIT, SYS_THREAD_NUMBER, SYS_THREAD_START,
};

const PAGE_SIZE: usize = 4096;

static THREADED: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct Start {
    entry: usize,
    stack_top: usize,
    argument: usize,
    thread_pointer: usize,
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

extern "C" fn thread_entry(call: usize) {
    let call = call as *const usize;
    let function: extern "C" fn(usize) = unsafe { core::mem::transmute(call.read()) };
    let argument = unsafe { call.add(1).read() };
    let join = unsafe { call.add(2).read() };
    function(argument);
    exit_thread(join);
}

/// Starts a function on a new stack in this program's address space. One page
/// below the stack is closed, so a thread that needs more ends the program.
pub fn spawn(
    function: extern "C" fn(usize),
    argument: usize,
    stack_bytes: usize,
) -> Result<Thread, i64> {
    mark_threaded();
    let Some(stack_bytes) = stack_bytes
        .max(PAGE_SIZE)
        .checked_next_multiple_of(PAGE_SIZE)
    else {
        return Err(-1);
    };
    let Some(mapping_bytes) = stack_bytes.checked_add(PAGE_SIZE) else {
        return Err(-1);
    };
    let mapping = crate::memory_map(mapping_bytes);
    if mapping <= 0 {
        return Err(mapping);
    }
    let mapping = mapping as usize;
    let stack = mapping + PAGE_SIZE;
    let result = crate::memory_guard(mapping);
    if result < 0 {
        let _ = crate::memory_unmap(mapping, mapping_bytes);
        return Err(result);
    }
    let call = stack;
    let tls = stack + 3 * core::mem::size_of::<usize>();
    let join = stack + 4 * core::mem::size_of::<usize>();
    unsafe {
        (call as *mut usize).write(function as usize);
        (call as *mut usize).add(1).write(argument);
        (call as *mut usize).add(2).write(join);
        (tls as *mut usize).write(tls);
        (join as *mut u32).write(1);
    }
    let start = Start {
        entry: thread_entry as *const () as usize,
        stack_top: stack + stack_bytes,
        argument: call,
        thread_pointer: tls,
    };
    let number = signed_result(syscall1(SYS_THREAD_START, ptr(&start)));
    if number < 0 {
        crate::memory_unmap(mapping, mapping_bytes);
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
