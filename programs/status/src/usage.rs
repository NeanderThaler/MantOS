//! Turns the counters of the kernel into percentages for the last interval.

use mantos_sdk::{ProcessInfo, SystemInfo, PROCESS_EMPTY, PROCESS_EXITED};

/// One value per second for almost two minutes.
pub const HISTORY: usize = 112;
pub const PROCESS_CAPACITY: usize = 32;

#[derive(Clone, Copy)]
struct Program {
    id: u64,
    active: bool,
    /// Its ticks when the interval began.
    before: u64,
    share: u8,
}

impl Program {
    const EMPTY: Self = Self { id: 0, active: false, before: 0, share: 0 };
}

pub struct Usage {
    /// In the order of the last list.
    programs: [Program; PROCESS_CAPACITY],
    count: usize,
    total: u64,
    idle: u64,
    processor: u8,
    history: [u8; HISTORY],
    /// All network frames so far, and those of the last interval.
    traffic: u64,
    frames: u64,
}

/// Rounded, and never above 100.
pub fn percent(part: u64, whole: u64) -> u8 {
    if whole == 0 {
        return 0;
    }
    ((part * 100 + whole / 2) / whole).min(100) as u8
}

impl Usage {
    pub const fn empty() -> Self {
        Self {
            programs: [Program::EMPTY; PROCESS_CAPACITY],
            count: 0,
            total: 0,
            idle: 0,
            processor: 0,
            history: [0; HISTORY],
            traffic: 0,
            frames: 0,
        }
    }

    pub fn init(&mut self, system: &SystemInfo, processes: &[ProcessInfo]) {
        *self = Self::empty();
        self.total = system.total_ticks;
        self.idle = system.idle_ticks;
        self.programs_changed(processes);
        for (program, process) in self.programs.iter_mut().zip(processes) {
            program.before = process.cpu_ticks;
        }
    }

    /// The tick at which the current interval began.
    pub fn since(&self) -> u64 {
        self.total
    }

    /// Whether a program was started, ended or removed since the last call.
    pub fn programs_changed(&mut self, processes: &[ProcessInfo]) -> bool {
        let old = self.programs;
        let old = &old[..self.count];
        self.count = processes.len().min(PROCESS_CAPACITY);
        let mut changed = self.count != old.len();
        for (index, (program, process)) in self.programs.iter_mut().zip(processes).enumerate() {
            let active = !matches!(process.state, PROCESS_EMPTY | PROCESS_EXITED);
            changed |= old
                .get(index)
                .is_none_or(|old| (old.id, old.active) != (process.id, active));
            // A new program counts from zero, and has no share yet.
            let known = old.iter().find(|old| old.id == process.id);
            *program = Program { id: process.id, active, ..*known.unwrap_or(&Program::EMPTY) };
        }
        changed
    }

    /// Ends an interval and begins the next one.
    pub fn update(&mut self, system: &SystemInfo, processes: &[ProcessInfo]) {
        self.programs_changed(processes);
        let elapsed = system.total_ticks - self.total;
        let idle = system.idle_ticks - self.idle;
        self.processor = percent(elapsed.saturating_sub(idle), elapsed);
        self.history.copy_within(1.., 0);
        self.history[HISTORY - 1] = self.processor;
        for (program, process) in self.programs.iter_mut().zip(processes) {
            program.share = percent(process.cpu_ticks.saturating_sub(program.before), elapsed);
            program.before = process.cpu_ticks;
        }
        self.total = system.total_ticks;
        self.idle = system.idle_ticks;
    }

    /// Takes the total number of network frames at the end of an interval.
    pub fn update_network(&mut self, traffic: u64) {
        self.frames = traffic - self.traffic;
        self.traffic = traffic;
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn processor(&self) -> u8 {
        self.processor
    }

    /// The share of the process with this ID.
    pub fn process(&self, id: u64) -> u8 {
        self.programs[..self.count]
            .iter()
            .find(|program| program.id == id)
            .map_or(0, |program| program.share)
    }

    /// The oldest value first.
    pub fn history(&self) -> &[u8; HISTORY] {
        &self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Usage {
        fn new(system: &SystemInfo, processes: &[ProcessInfo]) -> Self {
            let mut usage = Self::empty();
            usage.init(system, processes);
            usage
        }
    }

    fn system(total: u64, idle: u64) -> SystemInfo {
        SystemInfo { total_ticks: total, idle_ticks: idle, ..SystemInfo::EMPTY }
    }

    fn process(id: u64, ticks: u64) -> ProcessInfo {
        ProcessInfo { id, cpu_ticks: ticks, state: mantos_sdk::PROCESS_READY, ..ProcessInfo::EMPTY }
    }

    #[test]
    fn only_the_last_interval_counts() {
        let before = [process(3, 80), process(4, 20)];
        let mut usage = Usage::new(&system(1000, 900), &before);
        usage.update(&system(1100, 940), &[process(3, 130), process(4, 30)]);
        assert_eq!(usage.processor(), 60);
        assert_eq!([usage.process(3), usage.process(4)], [50, 10]);
        assert_eq!(usage.since(), 1100);
        usage.update(&system(1200, 1040), &[process(3, 130), process(4, 30)]);
        assert_eq!([usage.processor(), usage.process(3)], [0, 0]);
        assert_eq!(usage.history()[HISTORY - 3..], [0, 60, 0]);
    }

    #[test]
    fn a_new_program_does_not_inherit_the_numbers_of_the_old_one() {
        let mut usage = Usage::new(&system(0, 0), &[process(3, 0)]);
        usage.update(&system(100, 0), &[process(3, 90)]);
        assert_eq!(usage.process(3), 90);
        let next = [process(9, 5)];
        assert!(usage.programs_changed(&next));
        assert!(!usage.programs_changed(&next));
        assert_eq!(usage.process(9), 0);
        usage.update(&system(200, 0), &[process(9, 25)]);
        assert_eq!(usage.process(9), 25);
    }

    #[test]
    fn matching_uses_ids_when_table_places_are_reused() {
        let mut usage = Usage::new(&system(0, 0), &[process(3, 10), process(4, 20)]);
        usage.update(&system(100, 0), &[process(3, 20), process(4, 30)]);
        assert_eq!(usage.process(3), 10);
        assert!(usage.programs_changed(&[process(4, 30), process(9, 5)]));
        assert_eq!([usage.process(4), usage.process(9)], [10, 0], "a share stays with its program");
        usage.update(&system(200, 0), &[process(4, 40), process(9, 15)]);
        assert_eq!(usage.process(4), 10);
        assert_eq!(usage.process(9), 15);
    }

    #[test]
    fn every_process_entry_is_tracked() {
        let before: [ProcessInfo; PROCESS_CAPACITY] =
            core::array::from_fn(|index| process(index as u64 + 1, 0));
        let after: [ProcessInfo; PROCESS_CAPACITY] =
            core::array::from_fn(|index| process(index as u64 + 1, 10));
        let mut usage = Usage::new(&system(0, 0), &before);
        usage.update(&system(100, 0), &after);
        assert_eq!(usage.process(PROCESS_CAPACITY as u64), 10);
    }

    #[test]
    fn percentages_are_rounded_and_limited() {
        assert_eq!([percent(1, 3), percent(2, 3), percent(5, 0)], [33, 67, 0]);
        assert_eq!(percent(120, 100), 100);
    }
}
