pub const MAX_TERMINALS: usize = 4;
pub const INPUT_CAPACITY: usize = 128;
pub const OUTPUT_CAPACITY: usize = 8192;
pub const DEFAULT_COLUMNS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 25;

const ERROR: i64 = -1;
const NOT_FOUND: i64 = -2;
const FULL: i64 = -3;

#[derive(Clone, Copy)]
pub struct Terminal {
    active: bool,
    owner: u32,
    shell: u32,
    input: [u8; INPUT_CAPACITY],
    input_head: usize,
    input_tail: usize,
    input_len: usize,
    /// The owner has more input than fits.
    input_refused: bool,
    output: [u8; OUTPUT_CAPACITY],
    output_head: usize,
    output_tail: usize,
    output_len: usize,
    /// Zero until the owner reports a size.
    columns: u16,
    rows: u16,
}

impl Terminal {
    // All zero, so that the table needs no space in the kernel image.
    const EMPTY: Self = Self {
        active: false,
        owner: 0,
        shell: 0,
        input: [0; INPUT_CAPACITY],
        input_head: 0,
        input_tail: 0,
        input_len: 0,
        input_refused: false,
        output: [0; OUTPUT_CAPACITY],
        output_head: 0,
        output_tail: 0,
        output_len: 0,
        columns: 0,
        rows: 0,
    };

    /// Takes one scancode. Once a full terminal is empty, its owner can send more.
    fn pop_input(&mut self) -> Option<u8> {
        if self.input_len == 0 {
            return None;
        }
        let scancode = self.input[self.input_tail];
        self.input_tail = (self.input_tail + 1) % INPUT_CAPACITY;
        self.input_len -= 1;
        if self.input_len == 0 && core::mem::take(&mut self.input_refused) {
            crate::sched::notify();
        }
        Some(scancode)
    }

    /// Stores as many bytes as fit and returns their number.
    fn push_output(&mut self, bytes: &[u8]) -> usize {
        let count = bytes.len().min(OUTPUT_CAPACITY - self.output_len);
        for &byte in &bytes[..count] {
            self.output[self.output_head] = byte;
            self.output_head = (self.output_head + 1) % OUTPUT_CAPACITY;
        }
        self.output_len += count;
        count
    }
}

static mut TERMINALS: [Terminal; MAX_TERMINALS] = [Terminal::EMPTY; MAX_TERMINALS];

fn terminals() -> &'static mut [Terminal; MAX_TERMINALS] {
    unsafe { &mut *core::ptr::addr_of_mut!(TERMINALS) }
}

fn index(id: u64) -> Option<usize> {
    if id == 0 || id > MAX_TERMINALS as u64 {
        None
    } else {
        Some(id as usize - 1)
    }
}

pub fn init() {
    *terminals() = [Terminal::EMPTY; MAX_TERMINALS];
}

pub fn create() -> i64 {
    let flags = crate::sched::interrupt_save();
    let owner = crate::sched::current_id();
    let result = terminals()
        .iter_mut()
        .position(|terminal| !terminal.active)
        .map(|index| {
            terminals()[index] = Terminal {
                active: true,
                owner,
                ..Terminal::EMPTY
            };
            (index + 1) as i64
        })
        .unwrap_or(ERROR);
    crate::sched::interrupt_restore(flags);
    result
}

pub fn bind(id: u64, shell: u32) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let current = crate::sched::current_id();
    let terminal = &mut terminals()[index];
    let result = if !terminal.active || terminal.shell != 0 || current != shell {
        ERROR
    } else {
        terminal.shell = shell;
        crate::process::attach_current(id);
        0
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn send(id: u64, scancode: u8) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    let result = if !terminal.active || terminal.owner != crate::sched::current_id() {
        ERROR
    } else if terminal.input_len == INPUT_CAPACITY {
        terminal.input_refused = true;
        FULL
    } else {
        terminal.input[terminal.input_head] = scancode;
        terminal.input_head = (terminal.input_head + 1) % INPUT_CAPACITY;
        terminal.input_len += 1;
        crate::sched::notify();
        0
    };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn read_input(id: u64, output: &mut [u8]) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    if !terminal.active || terminal.shell != crate::sched::current_id() {
        crate::sched::interrupt_restore(flags);
        return ERROR;
    }
    let length = output.len().min(terminal.input_len);
    for target in &mut output[..length] {
        *target = terminal.pop_input().unwrap_or(0);
    }
    crate::sched::interrupt_restore(flags);
    length as i64
}

/// Takes one scancode for a process that uses the terminal as its console.
pub fn read_key(id: u64) -> Option<u8> {
    let terminal = &mut terminals()[index(id)?];
    let flags = crate::sched::interrupt_save();
    let key = if terminal.active { terminal.pop_input() } else { None };
    crate::sched::interrupt_restore(flags);
    key
}

/// Appends output and waits for the owner whenever the terminal is full.
/// Returns `false` if the terminal was closed.
pub fn write(id: u64, bytes: &[u8]) -> bool {
    let Some(index) = index(id) else { return false };
    let mut rest = bytes;
    let mut event = false;
    loop {
        let flags = crate::sched::interrupt_save();
        let terminal = &mut terminals()[index];
        let active = terminal.active;
        // An owner writing to its own terminal would wait for itself.
        let owned = terminal.owner == crate::sched::current_id();
        if active {
            let count = terminal.push_output(rest);
            rest = &rest[count..];
            if count != 0 {
                crate::sched::notify();
            }
        }
        crate::sched::interrupt_restore(flags);
        if !active || rest.is_empty() || owned {
            if event {
                crate::sched::return_event();
            }
            return active;
        }
        event |= crate::sched::wait_event(u32::MAX);
    }
}

pub fn write_output(id: u64, bytes: &[u8]) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let shell = terminals()[index].shell;
    if shell == 0 || shell != crate::sched::current_id() || !write(id, bytes) {
        return ERROR;
    }
    bytes.len() as i64
}

/// Tells programs how much text the owner shows.
pub fn resize(id: u64, columns: u16, rows: u16) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    let allowed = terminal.active
        && terminal.owner == crate::sched::current_id()
        && columns != 0
        && rows != 0;
    if allowed {
        terminal.columns = columns;
        terminal.rows = rows;
        crate::sched::notify();
    }
    crate::sched::interrupt_restore(flags);
    if allowed { 0 } else { ERROR }
}

/// Ends the program in the foreground of a terminal, as Ctrl+C should. Input it
/// has not read is dropped, or the shell would take it for commands.
pub fn interrupt(id: u64) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    let interrupted = terminal.active
        && terminal.owner == crate::sched::current_id()
        && terminal.shell != 0
        && crate::process::interrupt_foreground(terminal.shell);
    if interrupted {
        while terminal.pop_input().is_some() {}
    }
    crate::sched::interrupt_restore(flags);
    if interrupted { 0 } else { ERROR }
}

/// Returns the columns and rows of a terminal.
pub fn size(id: u64) -> (u16, u16) {
    match index(id).map(|index| &terminals()[index]) {
        Some(terminal) if terminal.columns != 0 => (terminal.columns, terminal.rows),
        _ => (DEFAULT_COLUMNS, DEFAULT_ROWS),
    }
}

pub fn recv_output(id: u64, output: &mut [u8]) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    if !terminal.active || terminal.owner != crate::sched::current_id() {
        crate::sched::interrupt_restore(flags);
        return ERROR;
    }
    let length = output.len().min(terminal.output_len);
    if terminal.output_len == OUTPUT_CAPACITY {
        // Writers may be waiting for space.
        crate::sched::notify();
    }
    for target in &mut output[..length] {
        *target = terminal.output[terminal.output_tail];
        terminal.output_tail = (terminal.output_tail + 1) % OUTPUT_CAPACITY;
        terminal.output_len -= 1;
    }
    crate::sched::interrupt_restore(flags);
    length as i64
}

/// Returns which terminals were closed.
fn release_in(table: &mut [Terminal], pid: u32) -> [bool; MAX_TERMINALS] {
    let mut closed = [false; MAX_TERMINALS];
    for (index, terminal) in table.iter_mut().enumerate() {
        if !terminal.active {
            continue;
        }
        if terminal.owner == pid {
            *terminal = Terminal::EMPTY;
            closed[index] = true;
        } else if terminal.shell == pid {
            terminal.shell = 0;
        }
    }
    closed
}

/// Closes the terminals owned by an ending process and detaches it from others.
pub fn release_process(pid: u32) {
    let flags = crate::sched::interrupt_save();
    let closed = release_in(terminals(), pid);
    crate::sched::interrupt_restore(flags);
    for (index, closed) in closed.iter().enumerate() {
        if *closed {
            crate::process::end_terminal(index as u64 + 1);
        }
    }
}

pub fn close(id: u64) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    let result = if !terminal.active || terminal.owner != crate::sched::current_id() {
        ERROR
    } else {
        *terminal = Terminal::EMPTY;
        0
    };
    crate::sched::interrupt_restore(flags);
    if result == 0 {
        crate::process::end_terminal(id);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ending_process_releases_only_its_own_terminals() {
        let terminal = |owner, shell| Terminal {
            active: true,
            owner,
            shell,
            ..Terminal::EMPTY
        };
        let mut table = [terminal(1, 10), terminal(1, 11), terminal(2, 12)];

        assert_eq!(release_in(&mut table, 12), [false; 4]);
        assert!(table[2].active);
        assert_eq!(table[2].shell, 0);
        assert_eq!(table[0].shell, 10);

        assert_eq!(release_in(&mut table, 1), [true, true, false, false]);
        assert!(!table[0].active && !table[1].active);
        assert!(table[2].active);
    }

    #[test]
    fn a_full_terminal_keeps_the_output_it_already_has() {
        let mut terminal = Terminal::EMPTY;
        assert_eq!(terminal.push_output(&[b'a'; OUTPUT_CAPACITY - 1]), OUTPUT_CAPACITY - 1);
        assert_eq!(terminal.push_output(b"bc"), 1);
        assert_eq!(terminal.push_output(b"c"), 0);
        assert_eq!((terminal.output[0], terminal.output[OUTPUT_CAPACITY - 1]), (b'a', b'b'));
    }
}
