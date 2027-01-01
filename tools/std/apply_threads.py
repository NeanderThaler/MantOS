#!/usr/bin/env python3
"""Add MantOS thread support after the checked-in std patch is applied.

The support is deliberately separate from mantos.patch.  The patch remains the
input owned by the reproducible-build and runtime packages.
"""

import sys
from pathlib import Path


FUTEX = r'''use crate::sync::atomic::Ordering::Relaxed;
use crate::sync::atomic::Atomic;
use crate::time::Duration;

pub type Futex = Atomic<u32>;
pub type Primitive = u32;
pub type SmallFutex = Atomic<u32>;
pub type SmallPrimitive = u32;

pub fn futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool {
    let ticks = timeout.map_or(0, |duration| {
        if duration.is_zero() {
            return 0;
        }
        let ticks = (duration.as_nanos() + 9_999_999u128) / 10_000_000u128;
        if ticks == 0 {
            1
        } else if ticks > u32::MAX as u128 {
            u32::MAX
        } else {
            ticks as u32
        }
    });
    if timeout.is_some_and(|duration| duration.is_zero()) {
        return futex.load(Relaxed) != expected;
    }
    loop {
        if futex.load(Relaxed) != expected {
            return true;
        }
        let result = crate::sys::mantos::call3(
            129,
            futex as *const Atomic<u32> as usize,
            expected as usize,
            ticks as usize,
        );
        if result == 2 || result < 0 {
            return false;
        }
    }
}

pub fn futex_wake(futex: &Atomic<u32>) -> bool {
    crate::sys::mantos::call3(
        130,
        futex as *const Atomic<u32> as usize,
        1,
        0,
    ) > 0
}

pub fn futex_wake_all(futex: &Atomic<u32>) {
    let _ = crate::sys::mantos::call3(
        130,
        futex as *const Atomic<u32> as usize,
        u32::MAX as usize,
        0,
    );
}
'''


TLS = r'''use crate::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

pub type Key = usize;

const PAGE_SIZE: usize = 4096;
const WORD: usize = core::mem::size_of::<usize>();
const BLOCK_HEADER: usize = 2 * WORD;
const ACTIVE: usize = usize::MAX;
const FREE_SLOT: usize = usize::MAX;

/// A page-backed bump allocator for TLS metadata.  It uses syscalls directly,
/// so creating a TLS key never enters the global allocator or TLS itself.
#[repr(C)]
struct Block {
    next: AtomicUsize,
    used: usize,
}

/// The first word remains the thread pointer value expected by the kernel.
/// The other words point to this thread's blocks and value slots.
#[repr(C)]
struct TlsHeader {
    _self_pointer: AtomicUsize,
    blocks: AtomicUsize,
    slots: AtomicUsize,
}

#[repr(C)]
struct KeyEntry {
    key: usize,
    dtor: AtomicUsize,
    next_free: AtomicUsize,
    next: AtomicUsize,
}

#[repr(C)]
struct ValueSlot {
    key: usize,
    value: AtomicUsize,
    next: AtomicUsize,
}

static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);
static FREE_KEYS: AtomicUsize = AtomicUsize::new(0);
static KEY_ENTRIES: AtomicUsize = AtomicUsize::new(0);
static KEY_BLOCKS: AtomicUsize = AtomicUsize::new(0);
static KEY_LOCK: AtomicU32 = AtomicU32::new(0);
static MAIN_HEADER: TlsHeader = TlsHeader {
    _self_pointer: AtomicUsize::new(0),
    blocks: AtomicUsize::new(0),
    slots: AtomicUsize::new(0),
};

fn lock_keys() {
    while KEY_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

fn unlock_keys() {
    KEY_LOCK.store(0, Ordering::Release);
}

fn thread_pointer() -> usize {
    #[cfg(target_arch = "x86_64")]
    let pointer: usize;
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, qword ptr fs:[0]", out(reg) pointer, options(nomem, nostack));
    }
    #[cfg(target_arch = "arm")]
    let pointer: usize;
    #[cfg(target_arch = "arm")]
    unsafe {
        core::arch::asm!("mrc p15, 0, {}, c13, c0, 3", out(reg) pointer, options(nomem, nostack));
    }
    pointer
}

fn storage() -> *mut TlsHeader {
    let number = crate::sys::mantos::call1(131, 0) as i64;
    if number < 0x4000_0000 {
        return core::ptr::addr_of!(MAIN_HEADER) as *mut TlsHeader;
    }
    let pointer = thread_pointer();
    if pointer == 0 {
        core::ptr::addr_of!(MAIN_HEADER) as *mut TlsHeader
    } else {
        pointer as *mut TlsHeader
    }
}

fn find_entry(key: Key) -> *mut KeyEntry {
    let mut entry = KEY_ENTRIES.load(Ordering::Acquire);
    while entry != 0 {
        let pointer = entry as *mut KeyEntry;
        if unsafe { (*pointer).key } == key {
            return pointer;
        }
        entry = unsafe { (*pointer).next.load(Ordering::Acquire) };
    }
    rtabort!("invalid MantOS TLS key");
}

fn index(key: Key) -> Key {
    if key == 0 || key >= NEXT_KEY.load(Ordering::Acquire) {
        rtabort!("invalid MantOS TLS key");
    }
    let _ = find_entry(key);
    key
}

/// Allocates a word-aligned object from a page-backed block list.  The caller
/// serializes KEY_BLOCKS with KEY_LOCK; each thread serializes its own list.
fn alloc_words(blocks: &AtomicUsize, size: usize) -> *mut u8 {
    let Some(size) = size
        .checked_add(WORD - 1)
        .map(|size| size & !(WORD - 1))
    else {
        rtabort!("MantOS TLS allocation failed");
    };
    if size == 0 || size > PAGE_SIZE - BLOCK_HEADER {
        rtabort!("MantOS TLS allocation failed");
    }

    let mut block = blocks.load(Ordering::Acquire);
    while block != 0 {
        let pointer = block as *mut Block;
        let used = unsafe { (*pointer).used };
        if used <= PAGE_SIZE - size {
            unsafe { (*pointer).used = used + size };
            return (block + used) as *mut u8;
        }
        block = unsafe { (*pointer).next.load(Ordering::Acquire) };
    }

    let memory = crate::sys::mantos::call1(49, PAGE_SIZE);
    if memory <= 0 {
        rtabort!("MantOS TLS allocation failed");
    }
    let pointer = memory as usize as *mut Block;
    unsafe {
        (*pointer).next.store(blocks.load(Ordering::Relaxed), Ordering::Relaxed);
        (*pointer).used = BLOCK_HEADER + size;
    }
    blocks.store(pointer as usize, Ordering::Release);
    (memory as usize + BLOCK_HEADER) as *mut u8
}

fn new_key_entry(key: Key) -> *mut KeyEntry {
    let entry = alloc_words(&KEY_BLOCKS, core::mem::size_of::<KeyEntry>()) as *mut KeyEntry;
    unsafe {
        (*entry).key = key;
        (*entry).dtor.store(0, Ordering::Relaxed);
        (*entry).next_free.store(ACTIVE, Ordering::Relaxed);
        (*entry).next.store(KEY_ENTRIES.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    KEY_ENTRIES.store(entry as usize, Ordering::Release);
    entry
}

pub fn create(dtor: Option<unsafe extern "C" fn(*mut u8)>) -> Key {
    lock_keys();
    let key = if FREE_KEYS.load(Ordering::Relaxed) != 0 {
        let key = FREE_KEYS.load(Ordering::Relaxed);
        let entry = find_entry(key);
        let next = unsafe { (*entry).next_free.load(Ordering::Relaxed) };
        FREE_KEYS.store(next, Ordering::Relaxed);
        unsafe { (*entry).next_free.store(ACTIVE, Ordering::Relaxed) };
        key
    } else {
        let key = NEXT_KEY.load(Ordering::Relaxed);
        if key == 0 {
            rtabort!("invalid MantOS TLS key");
        }
        let Some(next) = key.checked_add(1) else {
            rtabort!("MantOS TLS keys exhausted");
        };
        let _ = new_key_entry(key);
        NEXT_KEY.store(next, Ordering::Release);
        key
    };
    let entry = find_entry(key);
    unsafe {
        (*entry).dtor.store(
            dtor.map_or(0, |function| function as usize),
            Ordering::Release,
        )
    };
    unlock_keys();
    key
}

fn slot_for(header: *mut TlsHeader, key: Key) -> *mut ValueSlot {
    let mut slot = unsafe { (*header).slots.load(Ordering::Acquire) };
    while slot != 0 {
        let pointer = slot as *mut ValueSlot;
        if unsafe { (*pointer).key } == key {
            return pointer;
        }
        slot = unsafe { (*pointer).next.load(Ordering::Acquire) };
    }
    core::ptr::null_mut()
}

fn free_slot(header: *mut TlsHeader) -> *mut ValueSlot {
    let mut slot = unsafe { (*header).slots.load(Ordering::Acquire) };
    while slot != 0 {
        let pointer = slot as *mut ValueSlot;
        if unsafe { (*pointer).key } == FREE_SLOT {
            return pointer;
        }
        slot = unsafe { (*pointer).next.load(Ordering::Acquire) };
    }
    core::ptr::null_mut()
}

fn set_value(header: *mut TlsHeader, key: Key, value: *mut u8) {
    let mut slot = slot_for(header, key);
    if slot.is_null() && !value.is_null() {
        slot = free_slot(header);
    }
    if !slot.is_null() {
        unsafe {
            (*slot).value.store(0, Ordering::Relaxed);
            (*slot).key = key;
            (*slot).value.store(value as usize, Ordering::Release);
        }
        return;
    }
    if value.is_null() {
        return;
    }

    let blocks = unsafe { &(*header).blocks };
    slot = alloc_words(blocks, core::mem::size_of::<ValueSlot>()) as *mut ValueSlot;
    unsafe {
        (*slot).key = key;
        (*slot).value.store(value as usize, Ordering::Release);
        (*slot).next.store((*header).slots.load(Ordering::Relaxed), Ordering::Relaxed);
        (*header).slots.store(slot as usize, Ordering::Release);
    }
}

pub unsafe fn destroy(key: Key) {
    let key = index(key);
    let header = storage();
    let slot = slot_for(header, key);
    if !slot.is_null() {
        unsafe {
            (*slot).value.store(0, Ordering::Release);
            (*slot).key = FREE_SLOT;
        }
    }

    lock_keys();
    let entry = find_entry(key);
    // LazyKey may lose a creation race. Only its value in this thread is
    // discarded; the winning key keeps its process-wide destructor entry.
    if unsafe { (*entry).next_free.load(Ordering::Acquire) } == ACTIVE {
        let head = FREE_KEYS.load(Ordering::Relaxed);
        unsafe { (*entry).next_free.store(head, Ordering::Relaxed) };
        FREE_KEYS.store(key, Ordering::Release);
    }
    unlock_keys();
}

pub unsafe fn set(key: Key, value: *mut u8) {
    let key = index(key);
    set_value(storage(), key, value);
}

pub unsafe fn get(key: Key) -> *mut u8 {
    let key = index(key);
    let slot = slot_for(storage(), key);
    if slot.is_null() {
        core::ptr::null_mut()
    } else {
        unsafe { (*slot).value.load(Ordering::Acquire) as *mut u8 }
    }
}

fn run_round(header: *mut TlsHeader) -> bool {
    let mut any = false;
    let mut slot = unsafe { (*header).slots.load(Ordering::Acquire) };
    while slot != 0 {
        let pointer = slot as *mut ValueSlot;
        let next = unsafe { (*pointer).next.load(Ordering::Acquire) };
        let value = unsafe { (*pointer).value.swap(0, Ordering::AcqRel) };
        if value != 0 {
            any = true;
            let key = unsafe { (*pointer).key };
            let entry = find_entry(key);
            let dtor = unsafe { (*entry).dtor.load(Ordering::Acquire) };
            if dtor != 0 {
                let dtor: unsafe extern "C" fn(*mut u8) =
                    unsafe { core::mem::transmute(dtor) };
                unsafe { dtor(value as *mut u8) };
            }
        }
        slot = next;
    }
    any
}

fn free_blocks(header: *mut TlsHeader) {
    let blocks = unsafe { (*header).blocks.swap(0, Ordering::AcqRel) };
    unsafe { (*header).slots.store(0, Ordering::Release) };
    let mut block = blocks;
    while block != 0 {
        let pointer = block as *mut Block;
        let next = unsafe { (*pointer).next.load(Ordering::Relaxed) };
        let _ = crate::sys::mantos::call2(50, block, PAGE_SIZE);
        block = next;
    }
}

/// Runs key destructors until no values remain, then performs Rust runtime
/// cleanup.  New slots and destructor rounds are discovered dynamically.
pub fn run() {
    let rounds = NEXT_KEY.load(Ordering::Acquire).saturating_add(2);
    for _ in 0..rounds {
        let header = storage();
        if !run_round(header) {
            crate::rt::thread_cleanup();
            free_blocks(header);
            return;
        }
    }
    rtabort!("MantOS TLS destructors did not finish");
}
'''


THREAD = r'''use crate::ffi::CStr;
use crate::io;
use crate::num::NonZero;
use crate::thread::ThreadInit;
use crate::time::{Duration, Instant};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const PAGE_SIZE: usize = 4096;
const SYS_THREAD_START_GROW: usize = 141;
const THREAD_START_GROW_VERSION: usize = 1;
pub const DEFAULT_MIN_STACK_SIZE: usize = 64 * 1024;

#[repr(C)]
struct Start {
    entry: usize,
    stack_top: usize,
    argument: usize,
    thread_pointer: usize,
    stack_bytes: usize,
}

#[repr(C)]
struct Call {
    init: *mut ThreadInit,
    join: usize,
    tls: usize,
}

/// Keep this three-word header in sync with the dynamic TLS implementation.
fn initialize_tls(tls: usize) {
    unsafe {
        (tls as *mut usize).write(tls);
        (tls as *mut usize).add(1).write(0);
        (tls as *mut usize).add(2).write(0);
    }
}

pub struct Thread {
    number: usize,
    mapping: usize,
    mapping_bytes: usize,
    join: usize,
}

const MAX_DETACHED: usize = 256;
static DETACHED_MAPPING: [AtomicUsize; MAX_DETACHED] =
    [const { AtomicUsize::new(0) }; MAX_DETACHED];
static DETACHED_BYTES: [AtomicUsize; MAX_DETACHED] =
    [const { AtomicUsize::new(0) }; MAX_DETACHED];
static DETACHED_JOIN: [AtomicUsize; MAX_DETACHED] =
    [const { AtomicUsize::new(0) }; MAX_DETACHED];
static DETACHED_HEAD: AtomicUsize = AtomicUsize::new(0);
static DETACHED_TAIL: AtomicUsize = AtomicUsize::new(0);
static QUEUE_LOCK: AtomicU32 = AtomicU32::new(0);
static REAPER_STATE: AtomicU32 = AtomicU32::new(0);
static REAPER_STARTED: AtomicU32 = AtomicU32::new(0);

fn lock_queue() {
    while QUEUE_LOCK
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

fn unlock_queue() {
    QUEUE_LOCK.store(0, Ordering::Release);
}

fn wait_and_unmap(mapping: usize, mapping_bytes: usize, join: usize) {
    loop {
        let expected = unsafe { core::ptr::read_volatile(join as *const u32) };
        if expected == 0 {
            break;
        }
        let result = crate::sys::mantos::call3(129, join, expected as usize, 0);
        if result < 0 {
            break;
        }
    }
    let _ = crate::sys::mantos::call2(50, mapping, mapping_bytes);
}

fn enqueue_detached(mapping: usize, mapping_bytes: usize, join: usize) {
    start_reaper();
    while REAPER_STARTED.load(Ordering::Acquire) == 1 {
        yield_now();
    }
    if REAPER_STARTED.load(Ordering::Acquire) != 2 {
        wait_and_unmap(mapping, mapping_bytes, join);
        return;
    }
    loop {
        lock_queue();
        let head = DETACHED_HEAD.load(Ordering::Relaxed);
        let tail = DETACHED_TAIL.load(Ordering::Relaxed);
        if tail - head < MAX_DETACHED {
            let slot = tail % MAX_DETACHED;
            DETACHED_MAPPING[slot].store(mapping, Ordering::Relaxed);
            DETACHED_BYTES[slot].store(mapping_bytes, Ordering::Relaxed);
            DETACHED_JOIN[slot].store(join, Ordering::Relaxed);
            DETACHED_TAIL.store(tail + 1, Ordering::Release);
            unlock_queue();
            REAPER_STATE.store(1, Ordering::Release);
            let _ = crate::sys::mantos::call3(
                130,
                &REAPER_STATE as *const AtomicU32 as usize,
                1,
                0,
            );
            return;
        }
        unlock_queue();
        yield_now();
    }
}

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".text",
    ".global mantos_std_thread_entry",
    "mantos_std_thread_entry:",
    "call mantos_std_thread_entry_impl",
    "1: jmp 1b",
    ".global mantos_std_reaper_entry",
    "mantos_std_reaper_entry:",
    "call mantos_std_reaper_entry_impl",
    "2: jmp 2b",
);

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn mantos_std_thread_entry();
    fn mantos_std_reaper_entry();
}

// iretq enters with a page-aligned RSP. Each wrapper's call supplies a valid
// return address and the eight-byte offset required by the x86-64 ABI.
#[cfg(target_arch = "x86_64")]
fn thread_start_entry() -> usize {
    mantos_std_thread_entry as *const () as usize
}

#[cfg(not(target_arch = "x86_64"))]
fn thread_start_entry() -> usize {
    mantos_std_thread_entry_impl as *const () as usize
}

#[cfg(target_arch = "x86_64")]
fn reaper_start_entry() -> usize {
    mantos_std_reaper_entry as *const () as usize
}

#[cfg(not(target_arch = "x86_64"))]
fn reaper_start_entry() -> usize {
    mantos_std_reaper_entry_impl as *const () as usize
}

#[unsafe(no_mangle)]
extern "C" fn mantos_std_reaper_entry_impl(_: usize) {
    loop {
        while REAPER_STATE.load(Ordering::Acquire) == 0
            && DETACHED_HEAD.load(Ordering::Acquire) == DETACHED_TAIL.load(Ordering::Acquire)
        {
            let _ = crate::sys::mantos::call3(
                129,
                &REAPER_STATE as *const AtomicU32 as usize,
                0,
                0,
            );
        }
        REAPER_STATE.store(0, Ordering::Release);
        lock_queue();
        let head = DETACHED_HEAD.load(Ordering::Relaxed);
        let tail = DETACHED_TAIL.load(Ordering::Relaxed);
        if head == tail {
            unlock_queue();
            continue;
        }
        let slot = head % MAX_DETACHED;
        let mapping = DETACHED_MAPPING[slot].load(Ordering::Relaxed);
        let mapping_bytes = DETACHED_BYTES[slot].load(Ordering::Relaxed);
        let join = DETACHED_JOIN[slot].load(Ordering::Relaxed);
        DETACHED_HEAD.store(head + 1, Ordering::Release);
        unlock_queue();
        wait_and_unmap(mapping, mapping_bytes, join);
    }
}

fn start_reaper() {
    if REAPER_STARTED
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let stack_bytes = 2 * PAGE_SIZE;
    let mapping = crate::sys::mantos::call1(49, 3 * PAGE_SIZE);
    if mapping <= 0 {
        REAPER_STARTED.store(0, Ordering::Release);
        return;
    }
    let mapping = mapping as usize;
    if crate::sys::mantos::call1(137, mapping + PAGE_SIZE) < 0 {
        let _ = crate::sys::mantos::call2(50, mapping, 3 * PAGE_SIZE);
        REAPER_STARTED.store(0, Ordering::Release);
        return;
    }
    let stack = mapping + 2 * PAGE_SIZE;
    let tls = mapping + 3 * core::mem::size_of::<usize>();
    initialize_tls(tls);
    let start = Start {
        entry: reaper_start_entry(),
        stack_top: stack + stack_bytes,
        argument: 0,
        thread_pointer: tls,
        stack_bytes: stack_bytes | THREAD_START_GROW_VERSION,
    };
    if crate::sys::mantos::call1(SYS_THREAD_START_GROW, &start as *const Start as usize) < 0 {
        let _ = crate::sys::mantos::call2(50, mapping, 3 * PAGE_SIZE);
        REAPER_STARTED.store(0, Ordering::Release);
        return;
    }
    REAPER_STARTED.store(2, Ordering::Release);
}

impl Thread {
    // unsafe: see thread::Builder::spawn_unchecked for safety requirements
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread> {
        let stack_bytes = stack
            .max(DEFAULT_MIN_STACK_SIZE)
            .checked_next_multiple_of(PAGE_SIZE)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mapping_bytes = stack_bytes
            .checked_add(2 * PAGE_SIZE)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mapping = crate::sys::mantos::call1(49, 3 * PAGE_SIZE);
        if mapping <= 0 {
            return Err(io::Error::from(io::ErrorKind::Other));
        }
        let mapping = mapping as usize;
        if crate::sys::mantos::call1(137, mapping + PAGE_SIZE) < 0 {
            let _ = crate::sys::mantos::call2(50, mapping, 3 * PAGE_SIZE);
            return Err(io::Error::from(io::ErrorKind::Other));
        }
        let stack = mapping + 2 * PAGE_SIZE;
        let join = mapping + 3 * core::mem::size_of::<usize>();
        let tls = mapping + 4 * core::mem::size_of::<usize>();
        let call = mapping as *mut Call;
        unsafe {
            call.write(Call {
                init: Box::into_raw(init),
                join,
                tls,
            });
            initialize_tls(tls);
            (join as *mut u32).write(1);
        }
        let start = Start {
            entry: thread_start_entry(),
            stack_top: stack + stack_bytes,
            argument: call as usize,
            thread_pointer: tls,
            stack_bytes: stack_bytes | THREAD_START_GROW_VERSION,
        };
        let number = crate::sys::mantos::call1(
            SYS_THREAD_START_GROW,
            &start as *const Start as usize,
        );
        if number < 0 {
            unsafe {
                drop(Box::from_raw((*call).init));
            }
            let _ = crate::sys::mantos::call2(50, mapping, 3 * PAGE_SIZE);
            return Err(io::Error::from(io::ErrorKind::Other));
        }
        Ok(Thread {
            number: number as usize,
            mapping,
            mapping_bytes,
            join,
        })
    }

    pub fn join(self) {
        let this = core::mem::ManuallyDrop::new(self);
        loop {
            let expected = unsafe { core::ptr::read_volatile(this.join as *const u32) };
            if expected == 0 {
                break;
            }
            let result = crate::sys::mantos::call3(129, this.join, expected as usize, 0);
            assert!(result >= 0, "MantOS thread join failed");
        }
        let _ = this.number;
        let result = crate::sys::mantos::call2(50, this.mapping, this.mapping_bytes);
        assert_eq!(result, 0, "MantOS thread stack cleanup failed");
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        enqueue_detached(self.mapping, self.mapping_bytes, self.join);
    }
}

#[unsafe(no_mangle)]
extern "C" fn mantos_std_thread_entry_impl(address: usize) {
    let call = address as *const Call;
    let init = unsafe { Box::from_raw((*call).init) };
    let join = unsafe { (*call).join };
    let rust_start = init.init();
    rust_start();
    crate::sys::thread_local::run_tls();
    exit_thread(join);
}

fn exit_thread(address: usize) -> ! {
    let _ = crate::sys::mantos::call1(128, address);
    loop {
        core::hint::spin_loop();
    }
}

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    Ok(unsafe { NonZero::new_unchecked(1) })
}

pub fn current_os_id() -> Option<u64> {
    Some(crate::sys::mantos::call1(131, 0) as u64)
}

pub fn set_name(_name: &CStr) {}

pub fn sleep(duration: Duration) {
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= duration {
            return;
        }
        let remaining = duration - elapsed;
        let nanos = remaining.as_nanos();
        let ticks = (nanos + 9_999_999u128) / 10_000_000u128;
        let ticks = if ticks == 0 { 1u128 } else { ticks };
        let ticks = if ticks > u32::MAX as u128 { u32::MAX as u128 } else { ticks };
        let _ = crate::sys::mantos::call1(53, ticks as usize);
    }
}

pub fn yield_now() {
    let _ = crate::sys::mantos::call1(16, 0);
}
'''


def replace_once(text, old, new, label):
    if text.count(old) != 1:
        raise RuntimeError(f"expected one {label} in {label}")
    return text.replace(old, new, 1)


def apply(library):
    library = Path(library)
    marker = library / ".mantos-threads-support"
    if marker.exists():
        return

    sync_files = (
        "mutex/mod.rs",
        "condvar/mod.rs",
        "once/mod.rs",
        "rwlock/mod.rs",
        "thread_parking/mod.rs",
    )
    for relative in sync_files:
        path = library / "std/src/sys/sync" / relative
        text = path.read_text(encoding="utf-8")
        text = replace_once(
            text,
            "cfg_select! {\n    any(\n",
            "cfg_select! {\n    any(\n        target_os = \"mantos\",\n",
            relative,
        )
        path.write_text(text, encoding="utf-8")

    path = library / "std/src/sys/sync/futex/mod.rs"
    text = path.read_text(encoding="utf-8")
    text = replace_once(
        text,
        "cfg_select! {\n    any(\n",
        "cfg_select! {\n    target_os = \"mantos\" => {\n        mod mantos;\n        pub use mantos::*;\n    }\n    any(\n",
        "futex selector",
    )
    path.write_text(text, encoding="utf-8")

    path = library / "std/src/sys/thread_local/mod.rs"
    text = path.read_text(encoding="utf-8")
    if text.count('        target_os = "mantos",\n') != 2:
        raise RuntimeError("unexpected MantOS TLS selectors")
    text = text.replace('        target_os = "mantos",\n', "")
    if "cfg_select! {" not in text:
        raise RuntimeError("TLS selector is missing")
    text = text.replace(
        "cfg_select! {",
        "pub(crate) use key::run_tls;\n\ncfg_select! {",
        1,
    )
    text = replace_once(
        text,
        "        _ => {}\n    }\n}\n\n/// Run a callback",
        "        target_os = \"mantos\" => {\n            mod racy;\n            mod mantos;\n            pub(crate) use mantos::run as run_tls;\n            pub(super) use racy::LazyKey;\n            pub(super) use mantos::{Key, get, set};\n            use mantos::{create, destroy};\n        }\n        _ => {}\n    }\n}\n\n/// Run a callback",
        "TLS key selector",
    )
    path.write_text(text, encoding="utf-8")

    files = {
        "std/src/sys/sync/futex/mantos.rs": FUTEX,
        "std/src/sys/thread_local/key/mantos.rs": TLS,
        "std/src/sys/thread/mantos.rs": THREAD,
    }
    for relative, content in files.items():
        path = library / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    path = library / "std/src/sys/mantos.rs"
    text = path.read_text(encoding="utf-8")
    text = replace_once(
        text,
        "pub fn exit(status: i32) -> ! {\n",
        "pub fn exit(status: i32) -> ! {\n    crate::sys::thread_local::run_tls();\n",
        "MantOS exit cleanup",
    )
    path.write_text(text, encoding="utf-8")
    marker.write_text("applied after tools/std/mantos.patch\n", encoding="utf-8")


def main():
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} LIBRARY", file=sys.stderr)
        return 2
    try:
        apply(sys.argv[1])
    except (OSError, RuntimeError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
