pub mod memory;
pub mod page_table;
pub mod range;

use crate::drivers::block::BlockDevice;
use crate::fs::Fat32;

pub const MAX_PROCESSES: usize = 2;
pub const ERROR_INVALID: i32 = -1;
pub const ERROR_FULL: i32 = -2;
pub const ERROR_NO_MEMORY: i32 = -3;
pub const ERROR_NOT_FOUND: i32 = -4;
pub const ERROR_BUSY: i32 = -5;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessState {
    Empty,
    Ready,
    Running,
    Blocked,
    Exited,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Process {
    pub id: u32,
    pub state: ProcessState,
    pub entry: u64,
    pub stack_pointer: u64,
    pub kernel_stack_top: u64,
    pub page_directory: u64,
    pub parent_id: u32,
    pub exit_status: i32,
    pub image_pages: u32,
    pub stack_pages: u32,
    pub page_table_pages: u32,
    pub slot: usize,
}

impl Process {
    const EMPTY: Self = Self {
        id: 0,
        state: ProcessState::Empty,
        entry: 0,
        stack_pointer: 0,
        kernel_stack_top: 0,
        page_directory: 0,
        parent_id: 0,
        exit_status: 0,
        image_pages: 0,
        stack_pages: 0,
        page_table_pages: 0,
        slot: MAX_PROCESSES,
    };
}

static mut PROCESSES: [Process; MAX_PROCESSES] = [Process::EMPTY; MAX_PROCESSES];
static mut WAITERS: [usize; MAX_PROCESSES] = [usize::MAX; MAX_PROCESSES];
static mut NEXT_PID: u32 = 1;

fn allocate_pid() -> u32 {
    unsafe {
        let pid = NEXT_PID;
        NEXT_PID = NEXT_PID.wrapping_add(1);
        if NEXT_PID == 0 {
            NEXT_PID = 1;
        }
        pid
    }
}

fn find_free_in(processes: &[Process]) -> Option<usize> {
    processes
        .iter()
        .position(|process| process.state == ProcessState::Empty)
}

fn find_pid_in(processes: &[Process], pid: u32) -> Option<usize> {
    processes
        .iter()
        .position(|process| process.state != ProcessState::Empty && process.id == pid)
}

fn find_free() -> Option<usize> {
    unsafe { find_free_in(&*core::ptr::addr_of!(PROCESSES)) }
}

fn find_pid(pid: u32) -> Option<usize> {
    unsafe { find_pid_in(&*core::ptr::addr_of!(PROCESSES), pid) }
}

pub fn create_from_elf<B: BlockDevice>(fs: &mut Fat32<B>, path: &str) -> Result<u32, i32> {
    let index = find_free().ok_or(ERROR_FULL)?;
    let loaded = memory::load_process_image(fs, path, index).map_err(|error| match error {
        memory::LoadError::NotFound => ERROR_NOT_FOUND,
        memory::LoadError::Invalid => ERROR_INVALID,
    })?;
    let id = allocate_pid();
    let process = Process {
        id,
        state: ProcessState::Ready,
        entry: loaded.entry,
        stack_pointer: memory::USER_STACK_TOP,
        kernel_stack_top: memory::kernel_stack_top(loaded.slot),
        page_directory: loaded.page_directory,
        parent_id: crate::sched::current_id(),
        exit_status: 0,
        image_pages: loaded.image_pages,
        stack_pages: loaded.stack_pages,
        page_table_pages: loaded.page_table_pages,
        slot: loaded.slot,
    };
    unsafe {
        PROCESSES[index] = process;
        WAITERS[index] = usize::MAX;
    }
    if crate::sched::spawn_user(
        index,
        id,
        loaded.entry,
        memory::USER_STACK_TOP,
        loaded.page_directory,
        memory::kernel_stack_top(loaded.slot),
    )
    .is_err()
    {
        memory::release_process(loaded.slot);
        unsafe {
            PROCESSES[index] = Process::EMPTY;
        }
        return Err(ERROR_FULL);
    }
    Ok(id)
}

pub fn exit_active(status: i32) -> ! {
    if let Some(index) = crate::sched::current_process() {
        crate::drivers::framebuffer::release_graphics(crate::sched::current_id());
        unsafe {
            PROCESSES[index].state = ProcessState::Exited;
            PROCESSES[index].exit_status = status;
            let waiter = WAITERS[index];
            WAITERS[index] = usize::MAX;
            if waiter != usize::MAX {
                crate::sched::wake(waiter);
            }
        }
    }
    crate::sched::exit_current()
}

fn reap(index: usize) -> i32 {
    let status = unsafe { PROCESSES[index].exit_status };
    let slot = unsafe { PROCESSES[index].slot };
    crate::sched::reap_user(index);
    memory::release_process(slot);
    unsafe {
        PROCESSES[index] = Process::EMPTY;
        WAITERS[index] = usize::MAX;
    }
    status
}

pub fn wait(pid: u32) -> Result<i32, i32> {
    loop {
        let flags = crate::sched::interrupt_save();
        let index = match find_pid(pid) {
            Some(index) => index,
            None => {
                crate::sched::interrupt_restore(flags);
                return Err(ERROR_NOT_FOUND);
            }
        };
        if crate::sched::current_process() == Some(index) {
            crate::sched::interrupt_restore(flags);
            return Err(ERROR_BUSY);
        }
        if crate::sched::process_state(index) == ProcessState::Exited {
            let status = reap(index);
            crate::sched::interrupt_restore(flags);
            return Ok(status);
        }
        if unsafe { WAITERS[index] } != usize::MAX {
            crate::sched::interrupt_restore(flags);
            return Err(ERROR_BUSY);
        }
        unsafe {
            WAITERS[index] = crate::sched::current_slot();
        }
        crate::sched::block_current();
        crate::sched::interrupt_restore(flags);
    }
}

pub fn waitall() -> Result<(), i32> {
    loop {
        let flags = crate::sched::interrupt_save();
        let child = (0..MAX_PROCESSES).find(|&index| {
            let state = unsafe { PROCESSES[index].state };
            state != ProcessState::Empty
                && crate::sched::process_state(index) != ProcessState::Exited
        });
        let Some(index) = child else {
            let exited = (0..MAX_PROCESSES).find(|&index| {
                let state = unsafe { PROCESSES[index].state };
                state != ProcessState::Empty
                    && crate::sched::process_state(index) == ProcessState::Exited
            });
            if let Some(index) = exited {
                reap(index);
            }
            crate::sched::interrupt_restore(flags);
            if exited.is_some() {
                continue;
            }
            return Ok(());
        };
        if unsafe { WAITERS[index] } != usize::MAX {
            crate::sched::interrupt_restore(flags);
            return Err(ERROR_BUSY);
        }
        unsafe {
            WAITERS[index] = crate::sched::current_slot();
        }
        crate::sched::block_current();
        crate::sched::interrupt_restore(flags);
    }
}

pub fn is_running(pid: u32) -> bool {
    let flags = crate::sched::interrupt_save();
    let running = find_pid(pid)
        .map(|index| crate::sched::process_state(index) != ProcessState::Exited)
        .unwrap_or(false);
    crate::sched::interrupt_restore(flags);
    running
}

pub fn list() -> usize {
    unsafe {
        (0..MAX_PROCESSES)
            .filter(|&index| PROCESSES[index].state != ProcessState::Empty)
            .count()
    }
}

pub fn snapshot() -> [Process; MAX_PROCESSES] {
    let mut snapshot = unsafe { PROCESSES };
    for (index, process) in snapshot.iter_mut().enumerate() {
        if process.state != ProcessState::Empty {
            process.state = crate::sched::process_state(index);
        }
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_table_starts_empty() {
        assert_eq!(list(), 0);
        assert!(!is_running(1));
    }

    #[test]
    fn missing_process_wait_returns_not_found() {
        assert_eq!(wait(0xffffffff), Err(ERROR_NOT_FOUND));
    }

    #[test]
    fn finds_free_slots_and_live_pids() {
        let mut processes = [Process::EMPTY; MAX_PROCESSES];
        assert_eq!(find_free_in(&processes), Some(0));
        processes[0] = Process {
            id: 7,
            state: ProcessState::Ready,
            ..Process::EMPTY
        };
        assert_eq!(find_free_in(&processes), Some(1));
        assert_eq!(find_pid_in(&processes, 7), Some(0));
        assert_eq!(find_pid_in(&processes, 8), None);
        processes[0].state = ProcessState::Exited;
        assert_eq!(find_pid_in(&processes, 7), Some(0));
        processes[0] = Process::EMPTY;
        assert_eq!(find_pid_in(&processes, 7), None);
    }
}
