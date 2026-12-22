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
}
