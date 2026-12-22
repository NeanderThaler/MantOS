use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::process::ProcessState;

pub const MAX_THREADS: usize = 11;
pub const KERNEL_SLOTS: usize = 2;
pub const USER_SLOT_BASE: usize = 2;
pub const USER_SLOT_COUNT: usize = 8;
pub const IDLE_INDEX: usize = 10;
pub const SPAWN_ERROR: usize = MAX_THREADS;
pub const STACK_SIZE: u64 = 16384;
pub const KERNEL_STACK_BASE: u64 = 0x500000;

pub type ThreadState = ProcessState;
pub type ThreadEntry = extern "C" fn();

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Thread {
    pub rsp: u64,
    pub state: ThreadState,
    pub entry: ThreadEntry,
    pub id: u32,
    pub page_directory: u64,
    pub kernel_stack_top: u64,
    pub waiting_process: usize,
    pub start: crate::arch::x86_64::user::UserStart,
    /// Something happened since the thread last waited for an event.
    pub event: bool,
    /// The tick at which a thread waiting for an event continues without one.
    pub deadline: Option<u64>,
}

extern "C" fn empty_entry() {}

impl Thread {
    const fn empty() -> Self {
        Self {
            rsp: 0,
            state: ThreadState::Empty,
            entry: empty_entry,
            id: 0,
            page_directory: 0,
            kernel_stack_top: 0,
            waiting_process: usize::MAX,
            start: crate::arch::x86_64::user::UserStart::empty(),
            event: false,
            deadline: None,
        }
    }
}

static mut THREADS: [Thread; MAX_THREADS] = [Thread::empty(); MAX_THREADS];
static mut CURRENT: usize = 0;
static mut INITIALIZED: bool = false;
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static TOTAL_TICKS: AtomicU64 = AtomicU64::new(0);
static IDLE_TICKS: AtomicU64 = AtomicU64::new(0);

extern "C" {
    fn switch_context(old_rsp: *mut u64, new_rsp: u64);
    fn start_thread(new_rsp: u64) -> !;
    fn thread_trampoline();
    fn user_mode_trampoline();
}

#[cfg(not(test))]
pub fn interrupt_save() -> u64 {
    let flags: u64;
    unsafe {
        asm!("pushfq", "pop {}", "cli", out(reg) flags);
    }
    flags
}

#[cfg(test)]
pub fn interrupt_save() -> u64 {
    0
}

#[cfg(not(test))]
pub fn interrupt_restore(flags: u64) {
    if flags & (1 << 9) != 0 {
        unsafe { asm!("sti", options(nostack)) };
    }
}

#[cfg(test)]
pub fn interrupt_restore(_flags: u64) {}

fn is_user_slot(index: usize) -> bool {
    index >= USER_SLOT_BASE && index < USER_SLOT_BASE + USER_SLOT_COUNT
}

pub fn kernel_stack_top(index: usize) -> u64 {
    (KERNEL_STACK_BASE + index as u64 * STACK_SIZE + STACK_SIZE) & !0xf
}

unsafe fn stack_top(index: usize) -> u64 {
    if is_user_slot(index) {
        THREADS[index].kernel_stack_top
    } else {
        kernel_stack_top(index)
    }
}

unsafe fn initialize_kernel_slot(index: usize, entry: ThreadEntry, id: u32) {
    let stack_base = kernel_stack_top(index) - STACK_SIZE;
    core::ptr::write_bytes(stack_base as *mut u8, 0, STACK_SIZE as usize);
    let entry_rsp = stack_top(index) - 8;
    let return_slot = (entry_rsp - 8) as *mut u64;
    return_slot.write(thread_trampoline as *const () as usize as u64);
    THREADS[index].rsp = entry_rsp - 56;
    THREADS[index].entry = entry;
    THREADS[index].id = id;
    THREADS[index].kernel_stack_top = 0;
    THREADS[index].waiting_process = usize::MAX;
    THREADS[index].event = false;
    THREADS[index].deadline = None;
    THREADS[index].state = ThreadState::Ready;
}

unsafe fn initialize_user_slot(
    index: usize,
    pid: u32,
    entry: u64,
    stack: u64,
    page_directory: u64,
    kernel_stack_top: u64,
) {
    THREADS[index].kernel_stack_top = kernel_stack_top;
    core::ptr::write_bytes(
        (kernel_stack_top - STACK_SIZE) as *mut u8,
        0,
        STACK_SIZE as usize,
    );
    THREADS[index].waiting_process = usize::MAX;
    THREADS[index].start = crate::arch::x86_64::user::UserStart { entry, stack };
    let entry_rsp = stack_top(index) - 8;
    let return_slot = (entry_rsp - 8) as *mut u64;
    return_slot.write(user_mode_trampoline as *const () as usize as u64);
    let rsp = entry_rsp - 56;
    THREADS[index].rsp = rsp;
    (entry_rsp as *mut u64).write(core::ptr::addr_of!(THREADS[index].start) as u64);
    THREADS[index].id = pid;
    THREADS[index].page_directory = page_directory;
    THREADS[index].event = false;
    THREADS[index].deadline = None;
    THREADS[index].state = ThreadState::Ready;
}

fn allocate_id() -> u32 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        NEXT_ID.store(1, Ordering::Relaxed);
        1
    } else {
        id
    }
}

extern "C" fn idle_entry() {
    loop {
        // An interrupt may have made a thread ready. `sti` takes effect after
        // `hlt`, so one that arrives after this check still ends the halt.
        let _ = interrupt_save();
        schedule();
        unsafe { asm!("sti", "hlt", options(nostack)) };
    }
}

pub fn spawn(entry: ThreadEntry) -> usize {
    let flags = interrupt_save();
    unsafe {
        for index in 0..KERNEL_SLOTS {
            let reusable = THREADS[index].state == ThreadState::Empty
                || (THREADS[index].state == ThreadState::Exited
                    && (!INITIALIZED || index != CURRENT));
            if reusable {
                initialize_kernel_slot(index, entry, allocate_id());
                interrupt_restore(flags);
                return index;
            }
        }
    }
    interrupt_restore(flags);
    SPAWN_ERROR
}

pub fn spawn_user(
    process_index: usize,
    pid: u32,
    entry: u64,
    stack: u64,
    page_directory: u64,
    kernel_stack_top: u64,
) -> Result<usize, usize> {
    if process_index >= USER_SLOT_COUNT {
        return Err(SPAWN_ERROR);
    }
    let slot = USER_SLOT_BASE + process_index;
    let flags = interrupt_save();
    unsafe {
        if THREADS[slot].state != ThreadState::Empty {
            interrupt_restore(flags);
            return Err(slot);
        }
        initialize_user_slot(slot, pid, entry, stack, page_directory, kernel_stack_top);
    }
    notify();
    interrupt_restore(flags);
    Ok(slot)
}

pub fn set_user_ready(process_index: usize) -> bool {
    if process_index >= USER_SLOT_COUNT {
        return false;
    }
    let slot = USER_SLOT_BASE + process_index;
    let flags = interrupt_save();
    unsafe {
        if THREADS[slot].state == ThreadState::Empty {
            THREADS[slot].state = ThreadState::Ready;
            interrupt_restore(flags);
            return true;
        }
    }
    interrupt_restore(flags);
    false
}

pub fn process_state(process_index: usize) -> ProcessState {
    if process_index >= USER_SLOT_COUNT {
        return ProcessState::Empty;
    }
    unsafe { THREADS[USER_SLOT_BASE + process_index].state }
}

pub fn reap_user(process_index: usize) {
    if process_index >= USER_SLOT_COUNT {
        return;
    }
    let slot = USER_SLOT_BASE + process_index;
    let flags = interrupt_save();
    unsafe {
        if THREADS[slot].state == ThreadState::Exited {
            THREADS[slot].state = ThreadState::Empty;
            THREADS[slot].rsp = 0;
            THREADS[slot].id = 0;
            THREADS[slot].page_directory = 0;
            THREADS[slot].kernel_stack_top = 0;
            THREADS[slot].waiting_process = usize::MAX;
            THREADS[slot].start = crate::arch::x86_64::user::UserStart::empty();
        }
    }
    interrupt_restore(flags);
}

pub fn kill_user(process_index: usize) {
    if process_index >= USER_SLOT_COUNT {
        return;
    }
    let slot = USER_SLOT_BASE + process_index;
    let flags = interrupt_save();
    unsafe {
        if THREADS[slot].state != ThreadState::Empty {
            THREADS[slot].state = ThreadState::Exited;
        }
    }
    notify();
    interrupt_restore(flags);
}

pub fn current_process() -> Option<usize> {
    unsafe {
        if is_user_slot(CURRENT) && THREADS[CURRENT].state != ThreadState::Empty {
            Some(CURRENT - USER_SLOT_BASE)
        } else {
            None
        }
    }
}

pub fn current_slot() -> usize {
    unsafe { CURRENT }
}

fn current() -> usize {
    unsafe { CURRENT }
}

fn select_next(threads: &[Thread], current: usize) -> Option<usize> {
    let application_count = IDLE_INDEX.min(threads.len());
    for offset in 1..=application_count {
        let index = (current + offset) % application_count;
        if index < application_count
            && index != current
            && threads[index].state == ThreadState::Ready
        {
            return Some(index);
        }
    }

    if threads.len() > IDLE_INDEX
        && IDLE_INDEX != current
        && threads[IDLE_INDEX].state == ThreadState::Ready
    {
        return Some(IDLE_INDEX);
    }
    None
}

unsafe fn activate_slot(index: usize) {
    if is_user_slot(index) {
        crate::arch::x86_64::user::set_active(true);
        crate::arch::x86_64::user::set_kernel_stack_top(stack_top(index));
        asm!(
            "mov cr3, rax",
            in("rax") THREADS[index].page_directory,
            options(nomem, nostack)
        );
    } else {
        crate::arch::x86_64::user::set_active(false);
        asm!("mov cr3, rax", in("rax") 0x70000u64, options(nomem, nostack));
    }
}

fn schedule() {
    unsafe {
        if !INITIALIZED {
            return;
        }

        let current = CURRENT;
        let next = match select_next(&*core::ptr::addr_of!(THREADS), current) {
            Some(next) => next,
            None if current != IDLE_INDEX => {
                THREADS[IDLE_INDEX].state = ThreadState::Ready;
                IDLE_INDEX
            }
            None => return,
        };
        if next == current {
            return;
        }

        if THREADS[current].state == ThreadState::Running {
            THREADS[current].state = ThreadState::Ready;
        }
        THREADS[next].state = ThreadState::Running;
        CURRENT = next;
        activate_slot(next);
        switch_context(
            core::ptr::addr_of_mut!(THREADS[current].rsp),
            THREADS[next].rsp,
        );
    }
}

pub fn yield_now() {
    let flags = interrupt_save();
    schedule();
    interrupt_restore(flags);
}

pub fn block_current() {
    let flags = interrupt_save();
    unsafe {
        let current = CURRENT;
        if THREADS[current].state == ThreadState::Running {
            THREADS[current].state = ThreadState::Blocked;
        }
        schedule();
    }
    interrupt_restore(flags);
}

pub fn wake(index: usize) {
    if index >= IDLE_INDEX {
        return;
    }
    let flags = interrupt_save();
    unsafe {
        if THREADS[index].state == ThreadState::Blocked {
            THREADS[index].state = ThreadState::Ready;
        }
    }
    interrupt_restore(flags);
}

/// Tells every thread that something may have changed: input, output, network
/// traffic, or the start or end of a process. Threads look for themselves.
pub fn notify() {
    let flags = interrupt_save();
    notify_in(application_threads());
    interrupt_restore(flags);
}

/// All threads except the idle one. Call this with interrupts disabled.
fn application_threads() -> &'static mut [Thread] {
    let threads = unsafe { &mut *core::ptr::addr_of_mut!(THREADS) };
    &mut threads[..IDLE_INDEX]
}

fn notify_in(threads: &mut [Thread]) {
    for thread in threads {
        thread.event = true;
        end_wait(thread);
    }
}

/// Continues a thread that waits for an event, but not one that waits for the
/// end of a process.
fn end_wait(thread: &mut Thread) {
    if thread.deadline.take().is_some() && thread.state == ThreadState::Blocked {
        thread.state = ThreadState::Ready;
    }
}

fn expire_waits(threads: &mut [Thread], now: u64) {
    for thread in threads {
        if thread.deadline.is_some_and(|deadline| deadline <= now) {
            end_wait(thread);
        }
    }
}

/// Sleeps until an event or for a number of ticks. Returns at once if there
/// was an event since the last call, so that none is missed between looking
/// for work and waiting. Returns `false` if the time ran out.
pub fn wait_event(ticks: u32) -> bool {
    let flags = interrupt_save();
    let current = current();
    if unsafe { !THREADS[current].event } {
        if ticks == 0 {
            schedule();
        } else {
            let deadline = TOTAL_TICKS.load(Ordering::Relaxed) + u64::from(ticks);
            unsafe { THREADS[current].deadline = Some(deadline) };
            block_current();
        }
    }
    let happened = unsafe { core::mem::replace(&mut THREADS[current].event, false) };
    interrupt_restore(flags);
    happened
}

/// Hands an event back that a kernel function used up while waiting for
/// something else on behalf of the current process.
pub fn return_event() {
    unsafe { THREADS[CURRENT].event = true };
}

pub fn current_id() -> u32 {
    unsafe { THREADS[CURRENT].id }
}

pub fn cpu_stats() -> (u64, u64) {
    (
        TOTAL_TICKS.load(Ordering::Relaxed),
        IDLE_TICKS.load(Ordering::Relaxed),
    )
}

pub fn on_timer_tick() {
    if unsafe { INITIALIZED } {
        let now = TOTAL_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
        expire_waits(application_threads(), now);
        let current = unsafe { CURRENT };
        if current == IDLE_INDEX {
            IDLE_TICKS.fetch_add(1, Ordering::Relaxed);
        } else if unsafe { THREADS[current].state } == ThreadState::Running {
            if let Some(index) = current_process() {
                crate::process::account_tick(index);
            }
        }
    }
    schedule();
}

pub fn start() -> ! {
    let _ = interrupt_save();
    unsafe {
        if THREADS[IDLE_INDEX].state == ThreadState::Empty
            || THREADS[IDLE_INDEX].state == ThreadState::Exited
        {
            initialize_kernel_slot(IDLE_INDEX, idle_entry, 0);
        }
        let selected = (0..IDLE_INDEX)
            .find(|&index| THREADS[index].state == ThreadState::Ready)
            .unwrap_or(IDLE_INDEX);
        CURRENT = selected;
        TOTAL_TICKS.store(0, Ordering::Relaxed);
        IDLE_TICKS.store(0, Ordering::Relaxed);
        INITIALIZED = true;
        THREADS[selected].state = ThreadState::Running;
        activate_slot(selected);
        let rsp = THREADS[selected].rsp;
        start_thread(rsp);
    }
}

pub fn exit_current() -> ! {
    let _ = interrupt_save();
    unsafe {
        let current = CURRENT;
        THREADS[current].state = ThreadState::Exited;
        notify();
        schedule();
    }
    loop {
        unsafe { asm!("sti; hlt", options(nomem, nostack)) };
    }
}

#[no_mangle]
extern "C" fn thread_main() {
    let entry = unsafe { THREADS[current()].entry };
    entry();
}

#[no_mangle]
extern "C" fn scheduler_exit() -> ! {
    exit_current()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(state: ThreadState) -> Thread {
        Thread {
            state,
            ..Thread::empty()
        }
    }

    #[test]
    fn prefers_ready_application_threads_over_idle() {
        let threads = [
            thread(ThreadState::Ready),
            thread(ThreadState::Ready),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Empty),
            thread(ThreadState::Ready),
        ];
        assert_eq!(select_next(&threads, 0), Some(1));
        assert_eq!(select_next(&threads, 1), Some(0));
    }

    #[test]
    fn uses_idle_when_no_application_is_ready() {
        let mut threads = [thread(ThreadState::Blocked); MAX_THREADS];
        threads[1] = thread(ThreadState::Exited);
        threads[IDLE_INDEX] = thread(ThreadState::Ready);
        assert_eq!(select_next(&threads, 0), Some(IDLE_INDEX));
    }

    #[test]
    fn events_and_deadlines_wake_only_threads_that_wait_for_them() {
        let waiting = |deadline| Thread {
            deadline,
            ..thread(ThreadState::Blocked)
        };
        let mut threads = [waiting(Some(5)), waiting(Some(9)), waiting(None), waiting(Some(5))];
        threads[3].state = ThreadState::Exited;

        expire_waits(&mut threads, 4);
        assert_eq!(threads[0].state, ThreadState::Blocked);
        expire_waits(&mut threads, 5);
        assert_eq!(threads[0].state, ThreadState::Ready);
        assert_eq!(threads[1].state, ThreadState::Blocked);
        assert!(!threads[0].event);

        notify_in(&mut threads);
        assert_eq!(threads[1].state, ThreadState::Ready);
        // This one waits for a process, but still learns about the event later.
        assert_eq!(threads[2].state, ThreadState::Blocked);
        assert!(threads[2].event);
        assert_eq!(threads[3].state, ThreadState::Exited);
    }

    #[test]
    fn does_not_select_current_or_blocked_threads() {
        let mut threads = [thread(ThreadState::Blocked); MAX_THREADS];
        threads[0] = thread(ThreadState::Running);
        threads[IDLE_INDEX] = thread(ThreadState::Ready);
        assert_eq!(select_next(&threads, 0), Some(IDLE_INDEX));

        threads[IDLE_INDEX] = thread(ThreadState::Blocked);
        assert_eq!(select_next(&threads, 0), None);
    }
}
