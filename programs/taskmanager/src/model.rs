use alloc::vec::Vec;
use mantos_gui::ListView;
use mantos_sdk as sdk;

pub const PROCESS_PAGE: usize = 32;

#[derive(Clone, Copy)]
pub struct ProcessRow {
    pub info: sdk::ProcessInfo,
    name: [u8; sdk::PROCESS_NAME_CAPACITY],
    name_len: usize,
}

impl ProcessRow {
    pub fn new(info: sdk::ProcessInfo, name: &[u8]) -> Self {
        let mut name_buffer = [0; sdk::PROCESS_NAME_CAPACITY];
        let length = name.len().min(sdk::PROCESS_NAME_CAPACITY);
        name_buffer[..length].copy_from_slice(&name[..length]);
        Self {
            info,
            name: name_buffer,
            name_len: length,
        }
    }

    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }

    pub fn termination(&self) -> Option<Termination> {
        let pid = u32::try_from(self.info.id).ok()?;
        if pid == 0 || self.name_len == 0 {
            return None;
        }
        Some(Termination {
            pid: self.info.id,
            name: self.name,
            name_len: self.name_len,
        })
    }

    pub fn can_terminate(&self, self_pid: u32, desktop_pid: u32) -> bool {
        self.termination()
            .is_some_and(|target| !is_protected(target.pid, self_pid, desktop_pid, target.name()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Termination {
    pub pid: u64,
    name: [u8; sdk::PROCESS_NAME_CAPACITY],
    name_len: usize,
}

impl Termination {
    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
}

/// The kernel names the desktop `desktop`. Other processes with that name are
/// protected too, which is conservative and cannot make the desktop killable.
pub fn is_protected(pid: u64, self_pid: u32, desktop_pid: u32, name: &[u8]) -> bool {
    pid == u64::from(self_pid) || pid == u64::from(desktop_pid) || name == b"desktop"
}

pub struct Snapshot {
    pub system: sdk::SystemInfo,
    rows: Vec<ProcessRow>,
    pub allocation_failed: bool,
}

impl Snapshot {
    pub const fn empty() -> Self {
        Self {
            system: sdk::SystemInfo::EMPTY,
            rows: Vec::new(),
            allocation_failed: false,
        }
    }

    pub fn rows(&self) -> &[ProcessRow] {
        &self.rows
    }

    pub fn clear_rows(&mut self) {
        self.rows.clear();
    }

    pub fn push(&mut self, process: sdk::ProcessInfo, name: &[u8]) -> bool {
        if !matches!(
            process.state,
            sdk::PROCESS_READY | sdk::PROCESS_RUNNING | sdk::PROCESS_BLOCKED
        ) {
            return false;
        }
        if self.rows.try_reserve(1).is_err() {
            self.allocation_failed = true;
            return false;
        }
        self.rows.push(ProcessRow::new(process, name));
        true
    }
}

/// Selection follows a PID when process IDs are inserted or removed.
pub struct Selection {
    pid: u64,
    list: ListView,
}

impl Selection {
    pub const fn new() -> Self {
        Self {
            pid: 0,
            list: ListView::new(28),
        }
    }

    pub fn selected_index(&self, rows: &[ProcessRow]) -> Option<usize> {
        rows.iter().position(|row| row.info.id == self.pid)
    }

    #[cfg(test)]
    pub fn selected_pid(&self) -> u64 {
        self.pid
    }

    pub fn offset(&self) -> usize {
        self.list.offset()
    }

    pub fn select(&mut self, index: usize, rows: &[ProcessRow]) {
        let Some(row) = rows.get(index) else {
            self.pid = 0;
            self.list.move_selection(i32::MAX, 0);
            return;
        };
        self.pid = row.info.id;
        self.list
            .move_selection(index as i32 - self.list.selected() as i32, rows.len());
    }

    pub fn move_selection(&mut self, delta: i32, rows: &[ProcessRow], visible: usize) {
        if rows.is_empty() {
            self.pid = 0;
            self.list.move_selection(delta, 0);
            return;
        }
        let current = self.selected_index(rows).unwrap_or(0);
        let next = (current as i64 + i64::from(delta)).clamp(0, rows.len() as i64 - 1) as usize;
        self.pid = rows[next].info.id;
        self.list
            .move_selection(next as i32 - self.list.selected() as i32, rows.len());
        self.list.ensure_visible(rows.len(), visible);
    }

    pub fn scroll(&mut self, steps: i32, rows: &[ProcessRow], visible: usize) {
        let steps = steps.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8;
        self.list.scroll(steps, rows.len(), visible);
    }

    pub fn ensure_visible(&mut self, rows: &[ProcessRow], visible: usize) {
        if self.selected_index(rows).is_none() {
            self.pid = rows.first().map_or(0, |row| row.info.id);
            self.list
                .move_selection(-(self.list.selected() as i32), rows.len());
        }
        self.list.ensure_visible(rows.len(), visible);
    }

    #[cfg(test)]
    pub fn replace(&mut self, rows: &[ProcessRow], visible: usize) {
        self.ensure_visible(rows, visible);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: u64) -> sdk::ProcessInfo {
        sdk::ProcessInfo {
            id,
            state: sdk::PROCESS_READY,
            memory_bytes: 4096,
            cpu_ticks: id * 100,
        }
    }

    fn snapshot(count: usize) -> Snapshot {
        let mut snapshot = Snapshot::empty();
        for id in 1..=count {
            assert!(snapshot.push(process(id as u64), b"program"));
        }
        snapshot
    }

    #[test]
    fn self_desktop_and_unnamed_processes_cannot_be_terminated() {
        let own = ProcessRow::new(process(7), b"taskmanager");
        let desktop = ProcessRow::new(process(8), b"desktop");
        let desktop_pid = ProcessRow::new(process(11), b"renamed");
        let other = ProcessRow::new(process(9), b"calculator");
        let unnamed = ProcessRow::new(process(10), b"");
        assert!(!own.can_terminate(7, 8));
        assert!(!desktop.can_terminate(7, 8));
        assert!(!desktop_pid.can_terminate(7, 11));
        assert!(other.can_terminate(7, 8));
        assert!(!unnamed.can_terminate(7, 8));
        assert!(!ProcessRow::new(process(u64::from(u32::MAX) + 1), b"bad").can_terminate(7, 8));
    }

    #[test]
    fn snapshot_filters_inactive_processes_and_grows_beyond_former_cap() {
        let mut empty = Snapshot::empty();
        assert!(!empty.push(
            sdk::ProcessInfo {
                state: sdk::PROCESS_EXITED,
                ..process(1)
            },
            b"exited",
        ));
        let mut full = snapshot(70);
        assert_eq!(full.rows().len(), 70);
        assert!(full.push(process(71), b"extra"));
        assert_eq!(full.rows().len(), 71);
        assert!(!full.allocation_failed);
    }

    #[test]
    fn selection_and_protection_extend_beyond_row_64() {
        let mut snapshot = snapshot(70);
        snapshot.rows[68] = ProcessRow::new(process(69), b"desktop");
        snapshot.rows[69] = ProcessRow::new(process(70), b"taskmanager");
        let rows = snapshot.rows();
        let mut selection = Selection::new();
        selection.ensure_visible(rows, 4);
        selection.move_selection(69, rows, 4);
        assert_eq!(selection.selected_pid(), 70);
        assert!(selection.offset() >= 64);
        assert!(!rows[68].can_terminate(7, 8));
        assert!(!rows[69].can_terminate(70, 8));
        assert!(rows[67].can_terminate(70, 8));
    }

    #[test]
    fn selection_and_scrolling_stay_in_bounds() {
        let snapshot = snapshot(20);
        let rows = snapshot.rows();
        let mut selection = Selection::new();
        selection.ensure_visible(rows, 3);
        assert_eq!(selection.selected_pid(), 1);
        selection.move_selection(19, rows, 3);
        assert_eq!(selection.selected_pid(), 20);
        assert_eq!(selection.offset(), 17);
        selection.move_selection(1, rows, 3);
        assert_eq!(selection.selected_pid(), 20);
        selection.scroll(-100, rows, 3);
        assert_eq!(selection.offset(), 0);
        selection.scroll(100, rows, 3);
        assert_eq!(selection.offset(), 17);
        selection.move_selection(-100, rows, 3);
        assert_eq!(selection.selected_pid(), 1);
        assert_eq!(selection.offset(), 0);
    }

    #[test]
    fn selection_follows_pid_and_moves_to_a_valid_row_after_removal() {
        let before = snapshot(4);
        let mut selection = Selection::new();
        selection.select(2, before.rows());
        assert_eq!(selection.selected_pid(), 3);
        let after = snapshot(2);
        selection.replace(after.rows(), 2);
        assert_eq!(selection.selected_pid(), 1);
        selection.select(1, after.rows());
        assert_eq!(selection.selected_pid(), 2);
        selection.select(99, after.rows());
        assert_eq!(selection.selected_pid(), 0);
    }
}
