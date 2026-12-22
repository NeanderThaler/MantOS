//! Turns the counters of the kernel into percentages for the last interval.

use mantos_sdk::{ProcessInfo, ProcessSnapshot, MAX_PROCESSES};

/// One value per second for almost two minutes.
pub const HISTORY: usize = 112;

pub struct Usage {
    /// Process number and its ticks when the interval began.
    before: [(u64, u64); MAX_PROCESSES],
    total: u64,
    idle: u64,
    processes: [u8; MAX_PROCESSES],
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
    pub fn new(snapshot: &ProcessSnapshot) -> Self {
        Self {
            before: snapshot.processes.map(|process| (process.id, process.cpu_ticks)),
            total: snapshot.system.total_ticks,
            idle: snapshot.system.idle_ticks,
            processes: [0; MAX_PROCESSES],
            processor: 0,
            history: [0; HISTORY],
            traffic: 0,
            frames: 0,
        }
    }

    /// The tick at which the current interval began.
    pub fn since(&self) -> u64 {
        self.total
    }

    /// Whether a program was started or removed since the last call.
    pub fn programs_changed(&mut self, snapshot: &ProcessSnapshot) -> bool {
        let mut changed = false;
        for (index, process) in snapshot.processes.iter().enumerate() {
            if self.before[index].0 != process.id {
                // It counts from zero, and has no share yet.
                self.before[index] = (process.id, 0);
                self.processes[index] = 0;
                changed = true;
            }
        }
        changed
    }

    /// Ends an interval and begins the next one.
    pub fn update(&mut self, snapshot: &ProcessSnapshot) {
        self.programs_changed(snapshot);
        let elapsed = snapshot.system.total_ticks - self.total;
        let idle = snapshot.system.idle_ticks - self.idle;
        self.processor = percent(elapsed.saturating_sub(idle), elapsed);
        self.history.copy_within(1.., 0);
        self.history[HISTORY - 1] = self.processor;

        let update = |((share, before), now): ((&mut u8, &mut (u64, u64)), &ProcessInfo)| {
            *share = percent(now.cpu_ticks - before.1, elapsed);
            before.1 = now.cpu_ticks;
        };
        self.processes
            .iter_mut()
            .zip(&mut self.before)
            .zip(&snapshot.processes)
            .for_each(update);
        self.total = snapshot.system.total_ticks;
        self.idle = snapshot.system.idle_ticks;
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

    /// The share of the process in one place of the list.
    pub fn process(&self, index: usize) -> u8 {
        self.processes[index]
    }

    /// The oldest value first.
    pub fn history(&self) -> &[u8; HISTORY] {
        &self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(total: u64, idle: u64, processes: &[(u64, u64)]) -> ProcessSnapshot {
        let mut snapshot = ProcessSnapshot::EMPTY;
        snapshot.system.total_ticks = total;
        snapshot.system.idle_ticks = idle;
        for (process, &(id, ticks)) in snapshot.processes.iter_mut().zip(processes) {
            (process.id, process.cpu_ticks) = (id, ticks);
        }
        snapshot
    }

    #[test]
    fn only_the_last_interval_counts() {
        let mut usage = Usage::new(&snapshot(1000, 900, &[(3, 80), (4, 20)]));
        usage.update(&snapshot(1100, 940, &[(3, 130), (4, 30)]));
        assert_eq!(usage.processor(), 60);
        assert_eq!([usage.process(0), usage.process(1)], [50, 10]);
        assert_eq!(usage.since(), 1100);
        usage.update(&snapshot(1200, 1040, &[(3, 130), (4, 30)]));
        assert_eq!([usage.processor(), usage.process(0)], [0, 0]);
        assert_eq!(usage.history()[HISTORY - 3..], [0, 60, 0]);
    }

    #[test]
    fn a_new_program_does_not_inherit_the_numbers_of_the_old_one() {
        let mut usage = Usage::new(&snapshot(0, 0, &[(3, 0)]));
        usage.update(&snapshot(100, 0, &[(3, 90)]));
        assert_eq!(usage.process(0), 90);
        let next = snapshot(150, 0, &[(9, 5)]);
        assert!(usage.programs_changed(&next));
        assert!(!usage.programs_changed(&next));
        assert_eq!(usage.process(0), 0);
        usage.update(&snapshot(200, 0, &[(9, 25)]));
        assert_eq!(usage.process(0), 25);
    }

    #[test]
    fn every_process_slot_is_tracked() {
        let mut before = ProcessSnapshot::EMPTY;
        let mut after = ProcessSnapshot::EMPTY;
        for index in 0..MAX_PROCESSES {
            before.processes[index].id = index as u64 + 1;
            after.processes[index].id = index as u64 + 1;
            after.processes[index].cpu_ticks = 10;
        }
        after.system.total_ticks = 100;
        let mut usage = Usage::new(&before);
        usage.update(&after);
        assert_eq!(usage.process(MAX_PROCESSES - 1), 10);
    }

    #[test]
    fn percentages_are_rounded_and_limited() {
        assert_eq!([percent(1, 3), percent(2, 3), percent(5, 0)], [33, 67, 0]);
        assert_eq!(percent(120, 100), 100);
    }
}
