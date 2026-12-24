//! Terminals connect an owner, normally the desktop, to a shell and the
//! programs it starts. Input flows from the owner, output flows back.
//!
//! The target calls every method with interrupts disabled. After each call it
//! must tell waiting threads if [`Terminals::take_changed`] says so.

pub const MAX_TERMINALS: usize = 4;
pub const INPUT_CAPACITY: usize = 128;
pub const OUTPUT_CAPACITY: usize = 8192;
pub const DEFAULT_COLUMNS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 25;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The terminal is closed or belongs to another process.
    Denied,
    /// There is no terminal with this number.
    NotFound,
    /// The input is full.
    Full,
}

#[derive(Clone, Copy)]
struct Terminal {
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
    fn clear(&mut self) {
        // All-zero is a valid terminal, and writing it in place avoids a large
        // temporary on the 16 KiB kernel stack.
        unsafe { core::ptr::write_bytes(self, 0, 1) };
    }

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

pub struct Terminals {
    terminals: [Terminal; MAX_TERMINALS],
    changed: bool,
}

fn index(id: u64) -> Result<usize, Error> {
    match id {
        1..=4 => Ok(id as usize - 1),
        _ => Err(Error::NotFound),
    }
}
const _: () = assert!(MAX_TERMINALS == 4);

impl Terminals {
    pub const fn new() -> Self {
        Self {
            terminals: [Terminal::EMPTY; MAX_TERMINALS],
            changed: false,
        }
    }

    /// Reports and clears whether a waiting thread may now have work.
    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    fn owned(&mut self, id: u64, owner: u32) -> Result<&mut Terminal, Error> {
        let terminal = &mut self.terminals[index(id)?];
        if terminal.active && terminal.owner == owner {
            Ok(terminal)
        } else {
            Err(Error::Denied)
        }
    }

    /// Opens a terminal and returns its number.
    pub fn create(&mut self, owner: u32) -> Option<u64> {
        let index = self.terminals.iter().position(|terminal| !terminal.active)?;
        let terminal = &mut self.terminals[index];
        terminal.clear();
        terminal.active = true;
        terminal.owner = owner;
        Some(index as u64 + 1)
    }

    /// Makes a process the shell of a terminal that has none.
    pub fn bind(&mut self, id: u64, shell: u32) -> Result<(), Error> {
        let terminal = &mut self.terminals[index(id)?];
        if !terminal.active || terminal.shell != 0 {
            return Err(Error::Denied);
        }
        terminal.shell = shell;
        Ok(())
    }

    /// Adds one scancode. After [`Error::Full`], the owner is told once the
    /// terminal has been read empty.
    pub fn send(&mut self, id: u64, owner: u32, scancode: u8) -> Result<(), Error> {
        let terminal = self.owned(id, owner)?;
        if terminal.input_len == INPUT_CAPACITY {
            terminal.input_refused = true;
            return Err(Error::Full);
        }
        terminal.input[terminal.input_head] = scancode;
        terminal.input_head = (terminal.input_head + 1) % INPUT_CAPACITY;
        terminal.input_len += 1;
        self.changed = true;
        Ok(())
    }

    fn pop_input(&mut self, index: usize) -> Option<u8> {
        let terminal = &mut self.terminals[index];
        if terminal.input_len == 0 {
            return None;
        }
        let scancode = terminal.input[terminal.input_tail];
        terminal.input_tail = (terminal.input_tail + 1) % INPUT_CAPACITY;
        terminal.input_len -= 1;
        if terminal.input_len == 0 && core::mem::take(&mut terminal.input_refused) {
            self.changed = true;
        }
        Some(scancode)
    }

    /// Takes scancodes for the shell and returns their number.
    pub fn read_input(&mut self, id: u64, shell: u32, output: &mut [u8]) -> Result<usize, Error> {
        let index = index(id)?;
        if !self.terminals[index].active || self.terminals[index].shell != shell {
            return Err(Error::Denied);
        }
        let mut length = 0;
        while length < output.len() {
            let Some(scancode) = self.pop_input(index) else {
                break;
            };
            output[length] = scancode;
            length += 1;
        }
        Ok(length)
    }

    /// Takes one scancode for a process that uses the terminal as its console.
    pub fn read_key(&mut self, id: u64) -> Option<u8> {
        let index = index(id).ok()?;
        if self.terminals[index].active {
            self.pop_input(index)
        } else {
            None
        }
    }

    /// Whether the shell has not read a Ctrl+C yet. Then all input is dropped.
    pub fn take_interrupt(&mut self, id: u64, shell: u32) -> bool {
        const CONTROL: u8 = 0x1d;
        const CONTROL_RELEASED: u8 = 0x9d;
        const C: u8 = 0x2e;
        let Ok(index) = index(id) else {
            return false;
        };
        let terminal = &self.terminals[index];
        if !terminal.active || terminal.shell != shell {
            return false;
        }
        let mut control = false;
        for offset in 0..terminal.input_len {
            match terminal.input[(terminal.input_tail + offset) % INPUT_CAPACITY] {
                CONTROL => control = true,
                CONTROL_RELEASED => control = false,
                C if control => {
                    self.clear_input(id);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    pub fn clear_input(&mut self, id: u64) {
        while self.read_key(id).is_some() {}
    }

    /// Appends as much output as fits and returns its length.
    pub fn write(&mut self, id: u64, bytes: &[u8]) -> Result<usize, Error> {
        let terminal = &mut self.terminals[index(id)?];
        if !terminal.active {
            return Err(Error::Denied);
        }
        let count = terminal.push_output(bytes);
        self.changed |= count != 0;
        Ok(count)
    }

    pub fn is_owner(&self, id: u64, pid: u32) -> bool {
        index(id).is_ok_and(|index| self.terminals[index].owner == pid)
    }

    /// The shell of a terminal, or 0.
    pub fn shell(&self, id: u64) -> Result<u32, Error> {
        Ok(self.terminals[index(id)?].shell)
    }

    /// The shell whose program the owner may interrupt.
    pub fn shell_of_owner(&mut self, id: u64, owner: u32) -> Result<u32, Error> {
        match self.owned(id, owner)?.shell {
            0 => Err(Error::Denied),
            shell => Ok(shell),
        }
    }

    /// Moves output to the owner and returns its length.
    pub fn read_output(&mut self, id: u64, owner: u32, output: &mut [u8]) -> Result<usize, Error> {
        let terminal = self.owned(id, owner)?;
        // Writers wait only while it is full.
        let was_full = terminal.output_len == OUTPUT_CAPACITY;
        let length = output.len().min(terminal.output_len);
        for target in &mut output[..length] {
            *target = terminal.output[terminal.output_tail];
            terminal.output_tail = (terminal.output_tail + 1) % OUTPUT_CAPACITY;
        }
        terminal.output_len -= length;
        self.changed |= was_full;
        Ok(length)
    }

    /// Records how much text the owner shows.
    pub fn resize(&mut self, id: u64, owner: u32, columns: u16, rows: u16) -> Result<(), Error> {
        let terminal = self.owned(id, owner)?;
        if columns == 0 || rows == 0 {
            return Err(Error::Denied);
        }
        terminal.columns = columns;
        terminal.rows = rows;
        self.changed = true;
        Ok(())
    }

    /// The columns and rows of a terminal.
    pub fn size(&self, id: u64) -> (u16, u16) {
        match index(id).map(|index| &self.terminals[index]) {
            Ok(terminal) if terminal.columns != 0 => (terminal.columns, terminal.rows),
            _ => (DEFAULT_COLUMNS, DEFAULT_ROWS),
        }
    }

    /// Closes a terminal. The target must then end the programs that use it.
    pub fn close(&mut self, id: u64, owner: u32) -> Result<(), Error> {
        self.owned(id, owner)?.clear();
        Ok(())
    }

    /// Closes the terminals owned by an ending process and detaches it from
    /// others. Returns which were closed; their programs must end as well.
    pub fn release_process(&mut self, pid: u32) -> [bool; MAX_TERMINALS] {
        let mut closed = [false; MAX_TERMINALS];
        for (terminal, closed) in self.terminals.iter_mut().zip(&mut closed) {
            if !terminal.active {
                continue;
            }
            if terminal.owner == pid {
                terminal.clear();
                *closed = true;
            } else if terminal.shell == pid {
                terminal.shell = 0;
            }
        }
        closed
    }
}

impl Default for Terminals {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: u32 = 1;
    const SHELL: u32 = 10;

    /// One terminal with a shell, and no pending change.
    fn connected() -> Terminals {
        let mut terminals = Terminals::new();
        assert_eq!(terminals.create(OWNER), Some(1));
        assert_eq!(terminals.bind(1, SHELL), Ok(()));
        terminals.take_changed();
        terminals
    }

    #[test]
    fn an_ending_process_releases_only_its_own_terminals() {
        let mut terminals = connected();
        assert_eq!(terminals.create(OWNER), Some(2));
        assert_eq!(terminals.create(2), Some(3));
        terminals.bind(3, 12).unwrap();

        assert_eq!(terminals.release_process(12), [false; 4]);
        assert_eq!(terminals.shell(3), Ok(0));
        assert_eq!(terminals.shell(1), Ok(SHELL));

        assert_eq!(terminals.release_process(OWNER), [true, true, false, false]);
        assert_eq!(terminals.write(1, b"x"), Err(Error::Denied));
        assert_eq!(terminals.write(3, b"x"), Ok(1));
    }

    #[test]
    fn a_full_terminal_keeps_its_output_and_wakes_writers_when_read() {
        let mut terminals = connected();
        assert_eq!(terminals.write(1, &[b'a'; OUTPUT_CAPACITY - 1]), Ok(OUTPUT_CAPACITY - 1));
        assert_eq!(terminals.write(1, b"bc"), Ok(1));
        assert!(terminals.take_changed());
        assert_eq!(terminals.write(1, b"c"), Ok(0));
        assert!(!terminals.take_changed());

        let mut output = [0; OUTPUT_CAPACITY];
        assert_eq!(terminals.read_output(1, OWNER, &mut output[..10]), Ok(10));
        assert!(terminals.take_changed());
        assert_eq!(terminals.read_output(1, OWNER, &mut output), Ok(OUTPUT_CAPACITY - 10));
        assert!(!terminals.take_changed());
        assert_eq!(output[OUTPUT_CAPACITY - 11..][..1], *b"b");
    }

    #[test]
    fn the_owner_hears_that_refused_input_fits_again() {
        let mut terminals = connected();
        for scancode in 0..INPUT_CAPACITY as u8 {
            assert_eq!(terminals.send(1, OWNER, scancode), Ok(()));
        }
        assert_eq!(terminals.send(1, OWNER, 0), Err(Error::Full));
        terminals.take_changed();

        let mut input = [0; INPUT_CAPACITY];
        assert_eq!(terminals.read_input(1, SHELL, &mut input[..100]), Ok(100));
        assert!(!terminals.take_changed());
        assert_eq!(terminals.read_key(1), Some(100));
        assert_eq!(terminals.read_input(1, SHELL, &mut input), Ok(INPUT_CAPACITY - 101));
        assert!(terminals.take_changed());
        assert_eq!(terminals.read_key(1), None);
    }

    #[test]
    fn an_unread_interrupt_is_found_once() {
        let mut terminals = connected();
        let type_keys = |terminals: &mut Terminals, scancodes: &[u8]| {
            for &scancode in scancodes {
                terminals.send(1, OWNER, scancode).unwrap();
            }
        };
        type_keys(&mut terminals, &[0x2e, 0x1d, 0x9d, 0x2e]);
        assert!(!terminals.take_interrupt(1, SHELL), "C without Ctrl");
        assert_eq!(terminals.read_key(1), Some(0x2e), "nothing was dropped");
        type_keys(&mut terminals, &[0x1d, 0x2e, 0x9d, 0x10]);
        assert!(!terminals.take_interrupt(1, OWNER));
        assert!(terminals.take_interrupt(1, SHELL));
        assert_eq!(terminals.read_key(1), None);
        assert!(!terminals.take_interrupt(1, SHELL));
    }

    #[test]
    fn only_the_right_process_can_use_each_end() {
        let mut terminals = connected();
        let other = 99;
        assert_eq!(terminals.bind(1, other), Err(Error::Denied));
        assert_eq!(terminals.send(1, SHELL, 1), Err(Error::Denied));
        assert_eq!(terminals.read_input(1, other, &mut [0]), Err(Error::Denied));
        assert_eq!(terminals.read_output(1, SHELL, &mut [0]), Err(Error::Denied));
        assert_eq!(terminals.resize(1, SHELL, 1, 1), Err(Error::Denied));
        assert_eq!(terminals.close(1, SHELL), Err(Error::Denied));
        assert_eq!(terminals.shell_of_owner(1, other), Err(Error::Denied));
        for missing in [0, 5, u64::MAX] {
            assert_eq!(terminals.send(missing, OWNER, 1), Err(Error::NotFound));
        }
        assert!(!terminals.take_changed());
    }

    #[test]
    fn a_size_is_reported_until_the_terminal_closes() {
        let mut terminals = connected();
        assert_eq!(terminals.size(1), (DEFAULT_COLUMNS, DEFAULT_ROWS));
        assert_eq!(terminals.resize(1, OWNER, 0, 30), Err(Error::Denied));
        assert_eq!(terminals.resize(1, OWNER, 100, 30), Ok(()));
        assert_eq!(terminals.size(1), (100, 30));
        assert_eq!(terminals.close(1, OWNER), Ok(()));
        assert_eq!(terminals.size(1), (DEFAULT_COLUMNS, DEFAULT_ROWS));
        assert_eq!(terminals.create(OWNER), Some(1));
    }
}