const PATH_CAPACITY: usize = 512;
const ERROR_INVALID_PATH: u64 = u64::MAX;
const ERROR_INVALID_OUTPUT: u64 = u64::MAX - 1;
const ERROR_PROCESS_FULL: u64 = (-2i32) as i64 as u64;
const ERROR_PROCESS_NOT_FOUND: u64 = (-4i32) as i64 as u64;
const ERROR_PROCESS_BUSY: u64 = (-5i32) as i64 as u64;

pub const MAX_PROCESSES: usize = crate::process::MAX_PROCESSES;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcessInfo {
    pub id: u64,
    pub state: u64,
    pub memory_bytes: u64,
    pub cpu_ticks: u64,
}

impl ProcessInfo {
    const EMPTY: Self = Self {
        id: 0,
        state: 0,
        memory_bytes: 0,
        cpu_ticks: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SystemInfo {
    pub process_count: u64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub total_ticks: u64,
    pub idle_ticks: u64,
}

impl SystemInfo {
    const EMPTY: Self = Self {
        process_count: 0,
        memory_used_bytes: 0,
        memory_total_bytes: 0,
        total_ticks: 0,
        idle_ticks: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcessSnapshot {
    pub processes: [ProcessInfo; MAX_PROCESSES],
    pub system: SystemInfo,
}

impl ProcessSnapshot {
    const EMPTY: Self = Self {
        processes: [ProcessInfo::EMPTY; MAX_PROCESSES],
        system: SystemInfo::EMPTY,
    };
}

fn make_snapshot(
    processes: &[crate::process::Process; MAX_PROCESSES],
    total_ticks: u64,
    idle_ticks: u64,
) -> ProcessSnapshot {
    let mut snapshot = ProcessSnapshot::EMPTY;
    let mut active = 0u64;
    let mut memory_used = 0u64;
    for (index, process) in processes.iter().enumerate() {
        if process.state == crate::process::ProcessState::Empty {
            continue;
        }
        let (anonymous_pages, anonymous_table_pages) =
            crate::process::anonymous::memory_usage(process.slot);
        let memory_bytes = (u64::from(process.image_pages)
            + u64::from(process.stack_pages)
            + u64::from(process.page_table_pages)
            + anonymous_pages
            + anonymous_table_pages)
            .saturating_mul(crate::process::memory::PAGE_SIZE);
        snapshot.processes[index] = ProcessInfo {
            id: u64::from(process.id),
            state: process.state as u64,
            memory_bytes,
            cpu_ticks: process.cpu_ticks,
        };
        memory_used = memory_used.saturating_add(memory_bytes);
        if process.state != crate::process::ProcessState::Exited {
            active += 1;
        }
    }
    snapshot.system = SystemInfo {
        process_count: active,
        memory_used_bytes: memory_used,
        memory_total_bytes: crate::process::physical::usable_memory_bytes(),
        total_ticks,
        idle_ticks,
    };
    snapshot
}

pub fn ps(pointer: u64, capacity: u64) -> u64 {
    if capacity < core::mem::size_of::<ProcessSnapshot>() as u64 {
        return 0;
    }
    let processes = crate::process::snapshot();
    let (total_ticks, idle_ticks) = crate::sched::cpu_stats();
    let snapshot = make_snapshot(&processes, total_ticks, idle_ticks);
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(snapshot) as *const u8,
            core::mem::size_of::<ProcessSnapshot>(),
        )
    };
    if crate::process::memory::copy_to_user(pointer, bytes) {
        1
    } else {
        0
    }
}

pub fn kill(pid: u64) -> u64 {
    if pid == 0 || pid > u32::MAX as u64 {
        return ERROR_PROCESS_NOT_FOUND;
    }
    match crate::process::kill(pid as u32) {
        // The caller ended the owner of its own terminal, such as the desktop.
        Ok(()) if crate::process::current_terminal() == crate::process::TERMINAL_CLOSED => {
            crate::process::exit_active(-1)
        }
        Ok(()) => 0,
        Err(crate::process::ERROR_BUSY) => ERROR_PROCESS_BUSY,
        Err(_) => ERROR_PROCESS_NOT_FOUND,
    }
}

fn copy_path(pointer: u64, output: &mut [u8; PATH_CAPACITY]) -> Option<usize> {
    let mut length = 0usize;
    while length < output.len() - 1 {
        let mut byte = [0u8; 1];
        let address = pointer.checked_add(length as u64)?;
        if !crate::process::memory::copy_from_user(address, &mut byte) {
            return None;
        }
        if byte[0] == 0 {
            return Some(length);
        }
        output[length] = byte[0];
        length += 1;
    }
    None
}

pub fn run(path_pointer: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match core::str::from_utf8(&path[..length]) {
        Ok(path) => path,
        Err(_) => return ERROR_INVALID_PATH,
    };
    match crate::program::spawn_detailed(path) {
        Ok(pid) => pid as u64,
        Err(error) if error == crate::process::ERROR_FULL => ERROR_PROCESS_FULL,
        Err(error) if error == crate::process::ERROR_NOT_FOUND => ERROR_PROCESS_NOT_FOUND,
        Err(_) => ERROR_INVALID_PATH,
    }
}

pub fn run_with_args(path_pointer: u64, args_pointer: u64, count: u64) -> u64 {
    if count > crate::process::MAX_PROCESS_ARGS as u64 {
        return ERROR_INVALID_PATH;
    }
    let mut path = [0u8; PATH_CAPACITY];
    let path_length = match copy_path(path_pointer, &mut path) {
        Some(length) => length,
        None => return ERROR_INVALID_PATH,
    };
    let path = match core::str::from_utf8(&path[..path_length]) {
        Ok(path) => path,
        Err(_) => return ERROR_INVALID_PATH,
    };
    let mut argument_buffers = [[0u8; PATH_CAPACITY]; crate::process::MAX_PROCESS_ARGS];
    let mut argument_lengths = [0usize; crate::process::MAX_PROCESS_ARGS];
    for index in 0..count as usize {
        let mut pointer_bytes = [0u8; 8];
        let address = match args_pointer.checked_add((index * 8) as u64) {
            Some(address) => address,
            None => return ERROR_INVALID_PATH,
        };
        if !crate::process::memory::copy_from_user(address, &mut pointer_bytes) {
            return ERROR_INVALID_PATH;
        }
        let argument_pointer = u64::from_le_bytes(pointer_bytes);
        let length = match copy_path(argument_pointer, &mut argument_buffers[index]) {
            Some(length) => length,
            None => return ERROR_INVALID_PATH,
        };
        argument_lengths[index] = length;
    }
    let mut arguments = [""; crate::process::MAX_PROCESS_ARGS];
    for index in 0..count as usize {
        arguments[index] = match core::str::from_utf8(
            &argument_buffers[index][..argument_lengths[index]],
        ) {
            Ok(argument) => argument,
            Err(_) => return ERROR_INVALID_PATH,
        };
    }
    match crate::program::spawn_detailed_with_args(path, &arguments[..count as usize]) {
        Ok(pid) => pid as u64,
        Err(error) if error == crate::process::ERROR_FULL => ERROR_PROCESS_FULL,
        Err(error) if error == crate::process::ERROR_NOT_FOUND => ERROR_PROCESS_NOT_FOUND,
        Err(_) => ERROR_INVALID_PATH,
    }
}

pub fn argument_count() -> u64 {
    crate::process::current_argument_count() as u64
}

pub fn argument(index: u64, pointer: u64, capacity: u64) -> u64 {
    if index >= crate::process::MAX_PROCESS_ARGS as u64 || capacity > PATH_CAPACITY as u64 {
        return ERROR_INVALID_OUTPUT;
    }
    let mut bytes = [0u8; PATH_CAPACITY];
    let length = match crate::process::copy_current_argument(index as usize, &mut bytes) {
        Some(length) => length,
        None => return ERROR_PROCESS_NOT_FOUND,
    };
    if capacity <= length as u64
        || !crate::process::memory::valid_user_range(pointer, length + 1)
    {
        return ERROR_INVALID_OUTPUT;
    }
    bytes[length] = 0;
    if crate::process::memory::copy_to_user(pointer, &bytes[..=length]) {
        length as u64
    } else {
        ERROR_INVALID_OUTPUT
    }
}

pub fn wait(pid: u64) -> u64 {
    if pid > i32::MAX as u64 {
        return ERROR_PROCESS_NOT_FOUND;
    }
    match crate::process::wait(pid as u32) {
        Ok(status) => status as i64 as u64,
        Err(error) if error == crate::process::ERROR_NOT_FOUND => ERROR_PROCESS_NOT_FOUND,
        Err(error) if error == crate::process::ERROR_BUSY => ERROR_PROCESS_BUSY,
        Err(_) => ERROR_PROCESS_NOT_FOUND,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{Process, ProcessState};

    fn process(id: u32, state: ProcessState) -> Process {
        Process {
            id,
            state,
            image_pages: 10,
            stack_pages: 20,
            page_table_pages: 3,
            cpu_ticks: 7,
            // No real slot, so that no other test changes its memory use.
            slot: MAX_PROCESSES,
            ..Process::EMPTY
        }
    }

    #[test]
    fn snapshot_reports_active_processes_and_allocated_memory() {
        let processes = [
            process(7, ProcessState::Ready),
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
        ];
        let snapshot = make_snapshot(&processes, 100, 25);
        assert_eq!(snapshot.processes[0].id, 7);
        assert_eq!(snapshot.processes[0].state, ProcessState::Ready as u64);
        assert_eq!(snapshot.processes[0].memory_bytes, 33 * 4096);
        assert_eq!(snapshot.processes[0].cpu_ticks, 7);
        assert_eq!(snapshot.system.process_count, 1);
        assert_eq!(snapshot.system.memory_used_bytes, 33 * 4096);
        assert_eq!(
            snapshot.system.memory_total_bytes,
            crate::process::physical::usable_memory_bytes()
        );
        assert_eq!(snapshot.system.total_ticks, 100);
        assert_eq!(snapshot.system.idle_ticks, 25);
    }

    #[test]
    fn exited_processes_are_not_counted_as_active() {
        let processes = [
            process(7, ProcessState::Exited),
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
            Process::EMPTY,
        ];
        let snapshot = make_snapshot(&processes, 100, 25);
        assert_eq!(snapshot.system.process_count, 0);
        assert_eq!(snapshot.system.memory_used_bytes, 33 * 4096);
    }

    #[test]
    fn invalid_kill_ids_are_rejected() {
        assert_eq!(kill(0), ERROR_PROCESS_NOT_FOUND);
        assert_eq!(kill(u64::MAX), ERROR_PROCESS_NOT_FOUND);
    }
}
