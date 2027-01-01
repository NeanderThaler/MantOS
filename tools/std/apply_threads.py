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

const MAX_KEYS: usize = 64;
static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);
static FREE_KEYS: [AtomicUsize; MAX_KEYS] = [const { AtomicUsize::new(0) }; MAX_KEYS];
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);
static KEY_LOCK: AtomicU32 = AtomicU32::new(0);
static MAIN_VALUES: [AtomicUsize; MAX_KEYS] = [const { AtomicUsize::new(0) }; MAX_KEYS];
static DTORS: [AtomicUsize; MAX_KEYS] = [const { AtomicUsize::new(0) }; MAX_KEYS];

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

fn storage() -> *mut AtomicUsize {
    let number = crate::sys::mantos::call1(131, 0) as i64;
    if number < 0x4000_0000 {
        return MAIN_VALUES.as_ptr() as *mut AtomicUsize;
    }
    let pointer = thread_pointer();
    if pointer == 0 {
        MAIN_VALUES.as_ptr() as *mut AtomicUsize
    } else {
        pointer as *mut AtomicUsize
    }
}

fn index(key: Key) -> usize {
    if key == 0 || key >= MAX_KEYS {
        rtabort!("invalid MantOS TLS key");
    }
    key
}

pub fn create(dtor: Option<unsafe extern "C" fn(*mut u8)>) -> Key {
    lock_keys();
    let key = if FREE_COUNT.load(Ordering::Relaxed) != 0 {
        let count = FREE_COUNT.load(Ordering::Relaxed) - 1;
        FREE_COUNT.store(count, Ordering::Relaxed);
        FREE_KEYS[count].load(Ordering::Relaxed)
    } else {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        index(key);
        key
    };
    DTORS[key].store(dtor.map_or(0, |function| function as usize), Ordering::Release);
    unlock_keys();
    key
}

pub unsafe fn destroy(key: Key) {
    let key = index(key);
    // LazyKey may lose a creation race. Only its value in this thread is
    // discarded; the winning key keeps its process-wide destructor entry.
    unsafe { (*storage().add(key)).store(0, Ordering::Release) };
    lock_keys();
    let count = FREE_COUNT.load(Ordering::Relaxed);
    if count < MAX_KEYS {
        FREE_KEYS[count].store(key, Ordering::Relaxed);
        FREE_COUNT.store(count + 1, Ordering::Relaxed);
    }
    unlock_keys();
}

pub unsafe fn set(key: Key, value: *mut u8) {
    unsafe { (*storage().add(index(key))).store(value as usize, Ordering::Release) };
}

pub unsafe fn get(key: Key) -> *mut u8 {
    unsafe { (*storage().add(index(key))).load(Ordering::Acquire) as *mut u8 }
}

/// Runs key destructors until no values remain, then performs Rust runtime
/// cleanup.  The key-based guard uses the same deferred rounds as pthread TLS.
pub fn run() {
    for _ in 0..MAX_KEYS + 2 {
        let mut any = false;
        let count = NEXT_KEY.load(Ordering::Acquire).min(MAX_KEYS);
        for key in 1..count {
            let value = unsafe { (*storage().add(key)).swap(0, Ordering::AcqRel) };
            if value == 0 {
                continue;
            }
            any = true;
            let dtor = DTORS[key].load(Ordering::Acquire);
            if dtor != 0 {
                let dtor: unsafe extern "C" fn(*mut u8) = unsafe {
                    core::mem::transmute(dtor)
                };
                unsafe { dtor(value as *mut u8) };
            }
        }
        if !any {
            crate::rt::thread_cleanup();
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
    unsafe {
        (tls as *mut usize).write(tls);
        for index in 1..64 {
            (tls as *mut usize).add(index).write(0);
        }
    }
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
            (tls as *mut usize).write(tls);
            for index in 1..64 {
                (tls as *mut usize).add(index).write(0);
            }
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
