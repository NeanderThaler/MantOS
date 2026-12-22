pub mod allocator;
pub mod anonymous;
pub mod memory;
pub mod page_table;
pub mod physical;
pub mod range;

use crate::drivers::block::BlockDevice;
use crate::fs::Fat32;

pub const MAX_PROCESSES: usize = 8;
pub const ERROR_INVALID: i32 = -1;
pub const ERROR_FULL: i32 = -2;
pub const ERROR_NO_MEMORY: i32 = -3;
pub const ERROR_NOT_FOUND: i32 = -4;
pub const ERROR_BUSY: i32 = -5;
/// Exit status of a process stopped by a CPU fault, on every architecture.
pub const EXIT_FAULT: i32 = 139;
/// Exit status of a process stopped with Ctrl+C.
pub const EXIT_INTERRUPT: i32 = 130;
/// The terminal of a process that outlived it by closing it itself.
pub const TERMINAL_CLOSED: u64 = u64::MAX;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessState {
    Empty,
    Ready,
    Running,
    Blocked,
    Exited,
}

pub const MAX_PROCESS_ARGS: usize = 4;
pub const PROCESS_ARG_CAPACITY: usize = 512;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcessArgument {
    pub bytes: [u8; PROCESS_ARG_CAPACITY],
    pub len: usize,
}

impl ProcessArgument {
    pub const EMPTY: Self = Self {
        bytes: [0; PROCESS_ARG_CAPACITY],
        len: 0,
    };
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
    pub cpu_ticks: u64,
    pub image_pages: u32,
    pub stack_pages: u32,
    pub page_table_pages: u32,
    pub slot: usize,
    /// The terminal used as console, or 0 for the text console.
    pub terminal: u64,
}

impl Process {
    pub(crate) const EMPTY: Self = Self {
        id: 0,
        state: ProcessState::Empty,
        entry: 0,
        stack_pointer: 0,
        kernel_stack_top: 0,
        page_directory: 0,
        parent_id: 0,
        exit_status: 0,
        cpu_ticks: 0,
        image_pages: 0,
        stack_pages: 0,
        page_table_pages: 0,
        slot: MAX_PROCESSES,
        terminal: 0,
    };
}

static mut PROCESSES: [Process; MAX_PROCESSES] = [Process::EMPTY; MAX_PROCESSES];
static mut PROCESS_ARGUMENTS: [[ProcessArgument; MAX_PROCESS_ARGS]; MAX_PROCESSES] =
    [[ProcessArgument::EMPTY; MAX_PROCESS_ARGS]; MAX_PROCESSES];
static mut PROCESS_ARG_COUNTS: [usize; MAX_PROCESSES] = [0; MAX_PROCESSES];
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

/// An exited process whose parent is gone, so that nothing will wait for it.
/// Processes started by the kernel shell have parent 0 and are kept for `waitall`.
fn is_orphan(processes: &[Process], index: usize) -> bool {
    let process = &processes[index];
    process.state == ProcessState::Exited
        && process.parent_id != 0
        && !processes.iter().any(|parent| {
            parent.id == process.parent_id
                && !matches!(parent.state, ProcessState::Empty | ProcessState::Exited)
        })
}

/// Frees the slots of orphans. A process cannot free its own stack and page
/// tables while exiting, so this runs when the next process is created.
fn reap_orphans() {
    let flags = crate::sched::interrupt_save();
    for index in 0..MAX_PROCESSES {
        let orphan = unsafe { is_orphan(&*core::ptr::addr_of!(PROCESSES), index) };
        if orphan && unsafe { WAITERS[index] } == usize::MAX {
            reap(index);
        }
    }
    crate::sched::interrupt_restore(flags);
}

/// Releases everything except memory, which `reap` frees once the process has
/// stopped running. Every way of ending a process must call this.
fn release_resources(pid: u32) {
    crate::drivers::framebuffer::release_graphics(pid);
    crate::net::release_process(pid);
    crate::terminal::release_process(pid);
}

pub fn current_address_space() -> Option<(u64, usize)> {
    let flags = crate::sched::interrupt_save();
    let Some(index) = crate::sched::current_process() else {
        crate::sched::interrupt_restore(flags);
        return None;
    };
    let page_directory = unsafe { PROCESSES[index].page_directory };
    crate::sched::interrupt_restore(flags);
    if page_directory == 0 {
        None
    } else {
        Some((page_directory, index))
    }
}

pub fn create_from_elf<B: BlockDevice>(fs: &mut Fat32<B>, path: &str) -> Result<u32, i32> {
    create_from_elf_with_args(fs, path, &[])
}

pub fn create_from_elf_with_args<B: BlockDevice>(
    fs: &mut Fat32<B>,
    path: &str,
    args: &[&str],
) -> Result<u32, i32> {
    if args.len() > MAX_PROCESS_ARGS
        || args.iter().any(|argument| argument.len() >= PROCESS_ARG_CAPACITY)
    {
        return Err(ERROR_INVALID);
    }
    let mut process_args = [ProcessArgument::EMPTY; MAX_PROCESS_ARGS];
    for (index, argument) in args.iter().enumerate() {
        let bytes = argument.as_bytes();
        process_args[index].bytes[..bytes.len()].copy_from_slice(bytes);
        process_args[index].len = bytes.len();
    }
    reap_orphans();
    let index = find_free().ok_or(ERROR_FULL)?;
    let loaded = memory::load_process_image(fs, path, index).map_err(|error| match error {
        memory::LoadError::NotFound => ERROR_NOT_FOUND,
        memory::LoadError::NoMemory => ERROR_NO_MEMORY,
        memory::LoadError::Invalid => ERROR_INVALID,
    })?;
    let id = allocate_pid();
    // Kernel thread IDs are numbered separately and must not be mistaken for PIDs.
    let parent_id = crate::sched::current_process()
        .map_or(0, |parent| unsafe { PROCESSES[parent].id });
    let terminal = current_terminal();
    let process = Process {
        id,
        state: ProcessState::Ready,
        entry: loaded.entry,
        stack_pointer: memory::USER_STACK_TOP,
        kernel_stack_top: memory::kernel_stack_top(loaded.slot),
        page_directory: loaded.page_directory,
        parent_id,
        exit_status: 0,
        cpu_ticks: 0,
        image_pages: loaded.image_pages,
        stack_pages: loaded.stack_pages,
        page_table_pages: loaded.page_table_pages,
        slot: loaded.slot,
        terminal,
    };
    unsafe {
        PROCESSES[index] = process;
        PROCESS_ARGUMENTS[index] = process_args;
        PROCESS_ARG_COUNTS[index] = args.len();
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
        memory::release_process(loaded.slot, loaded.page_directory);
        unsafe {
            PROCESSES[index] = Process::EMPTY;
            PROCESS_ARGUMENTS[index] = [ProcessArgument::EMPTY; MAX_PROCESS_ARGS];
            PROCESS_ARG_COUNTS[index] = 0;
        }
        return Err(ERROR_FULL);
    }
    Ok(id)
}

pub fn exit_active(status: i32) -> ! {
    if let Some(index) = crate::sched::current_process() {
        release_resources(crate::sched::current_id());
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
    let page_directory = unsafe { PROCESSES[index].page_directory };
    crate::sched::reap_user(index);
    memory::release_process(slot, page_directory);
    unsafe {
        PROCESSES[index] = Process::EMPTY;
        PROCESS_ARGUMENTS[index] = [ProcessArgument::EMPTY; MAX_PROCESS_ARGS];
        PROCESS_ARG_COUNTS[index] = 0;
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

pub fn kill(pid: u32) -> Result<(), i32> {
    kill_with_status(pid, -1)
}

fn kill_with_status(pid: u32, status: i32) -> Result<(), i32> {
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
        crate::sched::interrupt_restore(flags);
        return Err(ERROR_NOT_FOUND);
    }

    let waiter = unsafe { WAITERS[index] };
    let target_slot = crate::sched::USER_SLOT_BASE + index;
    for other in 0..MAX_PROCESSES {
        if unsafe { WAITERS[other] } == target_slot {
            unsafe { WAITERS[other] = usize::MAX; }
        }
    }
    release_resources(pid);
    crate::sched::kill_user(index);
    unsafe {
        PROCESSES[index].state = ProcessState::Exited;
        PROCESSES[index].exit_status = status;
        WAITERS[index] = usize::MAX;
    }
    if waiter == usize::MAX {
        reap(index);
    } else {
        crate::sched::wake(waiter);
    }
    crate::sched::interrupt_restore(flags);
    Ok(())
}

/// Returns the terminal of the running process, or 0 if it uses the text console.
pub fn current_terminal() -> u64 {
    crate::sched::current_process().map_or(0, |index| unsafe { PROCESSES[index].terminal })
}

pub fn attach_current(terminal: u64) {
    if let Some(index) = crate::sched::current_process() {
        unsafe { PROCESSES[index].terminal = terminal };
    }
}

/// Ends the processes that use a closed terminal. They could no longer be seen
/// or reached. The caller cannot end itself here; it is marked instead, and
/// the kill syscall ends it.
pub fn end_terminal(terminal: u64) {
    let flags = crate::sched::interrupt_save();
    for index in 0..MAX_PROCESSES {
        let process = unsafe { PROCESSES[index] };
        if process.state != ProcessState::Empty && process.terminal == terminal {
            let caller = crate::sched::current_process() == Some(index);
            unsafe { PROCESSES[index].terminal = if caller { TERMINAL_CLOSED } else { 0 } };
            if !caller {
                let _ = kill(process.id);
            }
        }
    }
    crate::sched::interrupt_restore(flags);
}

/// Follows who waits for whom from a process. Returns the slots in between and
/// their number, starting with the process that `index` waits for.
fn waited_for(waiters: &[usize; MAX_PROCESSES], index: usize) -> ([usize; MAX_PROCESSES], usize) {
    let mut chain = [0; MAX_PROCESSES];
    let mut count = 0;
    let mut waiter = index;
    while let Some(next) = waiters
        .iter()
        .position(|slot| *slot == crate::sched::USER_SLOT_BASE + waiter)
    {
        if count == MAX_PROCESSES || next == index {
            break;
        }
        chain[count] = next;
        count += 1;
        waiter = next;
    }
    (chain, count)
}

/// Ends the program in the foreground of a shell: the one it waits for, and
/// any that this one waits for in turn. Returns `false` if there is none.
pub fn interrupt_foreground(shell: u32) -> bool {
    let flags = crate::sched::interrupt_save();
    let mut interrupted = false;
    if let Some(index) = find_pid(shell) {
        let (chain, count) = waited_for(unsafe { &*core::ptr::addr_of!(WAITERS) }, index);
        for &index in chain[..count].iter().rev() {
            let pid = unsafe { PROCESSES[index].id };
            interrupted |= kill_with_status(pid, EXIT_INTERRUPT).is_ok();
        }
    }
    crate::sched::interrupt_restore(flags);
    interrupted
}

pub fn account_tick(index: usize) {
    if index < MAX_PROCESSES {
        unsafe {
            PROCESSES[index].cpu_ticks = PROCESSES[index].cpu_ticks.saturating_add(1);
        }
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

pub fn current_argument_count() -> usize {
    let Some(index) = crate::sched::current_process() else {
        return 0;
    };
    unsafe { (*core::ptr::addr_of!(PROCESS_ARG_COUNTS)).get(index).copied().unwrap_or(0) }
}

pub fn copy_current_argument(index: usize, output: &mut [u8]) -> Option<usize> {
    let process_index = crate::sched::current_process()?;
    let count = unsafe { (*core::ptr::addr_of!(PROCESS_ARG_COUNTS)).get(process_index)? };
    if index >= *count {
        return None;
    }
    let arguments = unsafe { &*core::ptr::addr_of!(PROCESS_ARGUMENTS) };
    let argument = arguments.get(process_index)?.get(index)?;
    if output.len() < argument.len {
        return None;
    }
    output[..argument.len].copy_from_slice(&argument.bytes[..argument.len]);
    Some(argument.len)
}

pub fn snapshot() -> [Process; MAX_PROCESSES] {
    let flags = crate::sched::interrupt_save();
    let mut snapshot = unsafe { PROCESSES };
    for (index, process) in snapshot.iter_mut().enumerate() {
        if process.state != ProcessState::Empty {
            process.state = crate::sched::process_state(index);
        }
    }
    crate::sched::interrupt_restore(flags);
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
    fn follows_the_foreground_from_a_shell() {
        let slot = |index| crate::sched::USER_SLOT_BASE + index;
        let mut waiters = [usize::MAX; MAX_PROCESSES];
        assert_eq!(waited_for(&waiters, 2).1, 0);
        // The shell in slot 2 waits for 5, which waits for 0. A kernel thread waits for 3.
        waiters[5] = slot(2);
        waiters[0] = slot(5);
        waiters[3] = 0;
        let (chain, count) = waited_for(&waiters, 2);
        assert_eq!(&chain[..count], &[5, 0]);
        // Processes that wait for each other must not cause an endless loop.
        waiters[2] = slot(0);
        assert_eq!(waited_for(&waiters, 2).1, 2);
    }

    #[test]
    fn exited_processes_are_orphans_only_without_a_running_parent() {
        let process = |id, parent_id, state| Process {
            id,
            parent_id,
            state,
            ..Process::EMPTY
        };
        let mut processes = [
            process(1, 0, ProcessState::Blocked),
            process(2, 1, ProcessState::Exited),
            process(3, 0, ProcessState::Exited),
        ];
        assert!(!is_orphan(&processes, 1));
        assert!(!is_orphan(&processes, 2));
        processes[0].state = ProcessState::Exited;
        assert!(is_orphan(&processes, 1));
        processes[0] = Process::EMPTY;
        assert!(is_orphan(&processes, 1));
        processes[1].state = ProcessState::Ready;
        assert!(!is_orphan(&processes, 1));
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
