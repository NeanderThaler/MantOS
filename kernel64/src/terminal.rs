pub const MAX_TERMINALS: usize = 4;
pub const INPUT_CAPACITY: usize = 128;
pub const OUTPUT_CAPACITY: usize = 8192;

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
    output: [u8; OUTPUT_CAPACITY],
    output_head: usize,
    output_tail: usize,
    output_len: usize,
}

impl Terminal {
    const EMPTY: Self = Self {
        active: false,
        owner: 0,
        shell: 0,
        input: [0; INPUT_CAPACITY],
        input_head: 0,
        input_tail: 0,
        input_len: 0,
        output: [0; OUTPUT_CAPACITY],
        output_head: 0,
        output_tail: 0,
        output_len: 0,
    };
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
        FULL
    } else {
        terminal.input[terminal.input_head] = scancode;
        terminal.input_head = (terminal.input_head + 1) % INPUT_CAPACITY;
        terminal.input_len += 1;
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
        *target = terminal.input[terminal.input_tail];
        terminal.input_tail = (terminal.input_tail + 1) % INPUT_CAPACITY;
        terminal.input_len -= 1;
    }
    crate::sched::interrupt_restore(flags);
    length as i64
}

pub fn write_output(id: u64, bytes: &[u8]) -> i64 {
    let Some(index) = index(id) else { return NOT_FOUND };
    let flags = crate::sched::interrupt_save();
    let terminal = &mut terminals()[index];
    if !terminal.active || terminal.shell != crate::sched::current_id() {
        crate::sched::interrupt_restore(flags);
        return ERROR;
    }
    let bytes = if bytes.len() > OUTPUT_CAPACITY {
        &bytes[bytes.len() - OUTPUT_CAPACITY..]
    } else {
        bytes
    };
    while terminal.output_len + bytes.len() > OUTPUT_CAPACITY {
        terminal.output_tail = (terminal.output_tail + 1) % OUTPUT_CAPACITY;
        terminal.output_len -= 1;
    }
    for &byte in bytes {
        terminal.output[terminal.output_head] = byte;
        terminal.output_head = (terminal.output_head + 1) % OUTPUT_CAPACITY;
        terminal.output_len += 1;
    }
    crate::sched::interrupt_restore(flags);
    bytes.len() as i64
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
    for target in &mut output[..length] {
        *target = terminal.output[terminal.output_tail];
        terminal.output_tail = (terminal.output_tail + 1) % OUTPUT_CAPACITY;
        terminal.output_len -= 1;
    }
    crate::sched::interrupt_restore(flags);
    length as i64
}

fn release_in(table: &mut [Terminal], pid: u32) {
    for terminal in table.iter_mut().filter(|terminal| terminal.active) {
        if terminal.owner == pid {
            *terminal = Terminal::EMPTY;
        } else if terminal.shell == pid {
            terminal.shell = 0;
        }
    }
}

/// Closes the terminals owned by an ending process and detaches it from others.
pub fn release_process(pid: u32) {
    let flags = crate::sched::interrupt_save();
    release_in(terminals(), pid);
    crate::sched::interrupt_restore(flags);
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

        release_in(&mut table, 12);
        assert!(table[2].active);
        assert_eq!(table[2].shell, 0);
        assert_eq!(table[0].shell, 10);

        release_in(&mut table, 1);
        assert!(!table[0].active && !table[1].active);
        assert!(table[2].active);
    }
}
