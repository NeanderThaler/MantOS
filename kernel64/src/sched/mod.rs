use core::arch::asm;
use core::hint::spin_loop;

pub const MAX_THREADS: usize = 2;
const STACK_SIZE: usize = 4096;

#[derive(Clone, Copy, PartialEq)]
pub enum ThreadState {
    Empty,
    Ready,
    Running,
    Exited,
}

pub type ThreadEntry = extern "C" fn();

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Thread {
    pub rsp: u64,
    pub stack: [u8; STACK_SIZE],
    pub state: ThreadState,
    pub entry: ThreadEntry,
}

extern "C" fn empty_entry() {}

impl Thread {
    const fn empty() -> Self {
        Self {
            rsp: 0,
            stack: [0; STACK_SIZE],
            state: ThreadState::Empty,
            entry: empty_entry,
        }
    }
}

static mut THREADS: [Thread; MAX_THREADS] = [Thread::empty(); MAX_THREADS];
static mut CURRENT: usize = 0;
static mut INITIALIZED: bool = false;

extern "C" {
    fn switch_context(old_rsp: *mut u64, new_rsp: u64);
    fn start_thread(new_rsp: u64) -> !;
    fn thread_trampoline();
}

pub fn spawn(entry: ThreadEntry) -> usize {
    unsafe {
        for index in 0..MAX_THREADS {
            if THREADS[index].state == ThreadState::Empty {
                let stack_start = THREADS[index].stack.as_mut_ptr() as u64;
                let entry_rsp = ((stack_start + STACK_SIZE as u64) & !0xfu64) - 8;
                let return_slot = (entry_rsp - 8) as *mut u64;
                return_slot.write(thread_trampoline as *const () as usize as u64);
                THREADS[index].rsp = entry_rsp - 56;
                THREADS[index].entry = entry;
                THREADS[index].state = ThreadState::Ready;
                return index;
            }
        }
    }
    MAX_THREADS
}

fn current() -> usize {
    unsafe { CURRENT }
}

fn find_next(current: usize) -> usize {
    unsafe {
        for offset in 1..=MAX_THREADS {
            let index = (current + offset) % MAX_THREADS;
            if THREADS[index].state == ThreadState::Ready {
                return index;
            }
        }
    }
    current
}

fn schedule() {
    unsafe {
        if !INITIALIZED {
            return;
        }

        let current = CURRENT;
        let next = find_next(current);
        if next == current {
            return;
        }

        if THREADS[current].state == ThreadState::Running {
            THREADS[current].state = ThreadState::Ready;
        }
        THREADS[next].state = ThreadState::Running;
        CURRENT = next;
        switch_context(
            core::ptr::addr_of_mut!(THREADS[current].rsp),
            THREADS[next].rsp,
        );
    }
}

pub fn yield_now() {
    unsafe {
        asm!("cli", options(nomem, nostack));
    }
    schedule();
    unsafe {
        asm!("sti", options(nomem, nostack));
    }
}

pub fn on_timer_tick() {
    schedule();
}

pub fn start() -> ! {
    unsafe {
        if THREADS[0].state == ThreadState::Empty {
            loop {
                spin_loop();
            }
        }
        CURRENT = 0;
        INITIALIZED = true;
        THREADS[0].state = ThreadState::Running;
        start_thread(THREADS[0].rsp);
    }
}

pub fn exit_current() -> ! {
    unsafe {
        asm!("cli", options(nomem, nostack));
        let current = CURRENT;
        THREADS[current].state = ThreadState::Exited;
        let next = find_next(current);
        if next != current {
            THREADS[next].state = ThreadState::Running;
            CURRENT = next;
            switch_context(
                core::ptr::addr_of_mut!(THREADS[current].rsp),
                THREADS[next].rsp,
            );
        }
    }

    loop {
        spin_loop();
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
