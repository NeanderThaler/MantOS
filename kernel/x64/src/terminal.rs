//! Terminal calls for the running process. [`mantos_core::terminal`] holds the
//! table and its rules; this adds locking, waiting and the ending of programs.

use mantos_core::terminal::{Error, Terminals};

const ERROR: i64 = -1;
const NOT_FOUND: i64 = -2;
const FULL: i64 = -3;

static mut TERMINALS: Terminals = Terminals::new();

/// Runs one operation with interrupts disabled and tells waiting threads if it
/// gave them something to do. It receives the ID of the running process.
fn locked<T>(operation: impl FnOnce(&mut Terminals, u32) -> T) -> T {
    let flags = crate::sched::interrupt_save();
    let terminals = unsafe { &mut *core::ptr::addr_of_mut!(TERMINALS) };
    let result = operation(terminals, crate::sched::current_id());
    if terminals.take_changed() {
        crate::sched::notify();
    }
    crate::sched::interrupt_restore(flags);
    result
}

fn code<T>(result: Result<T, Error>, value: impl FnOnce(T) -> i64) -> i64 {
    match result {
        Ok(result) => value(result),
        Err(Error::Denied) => ERROR,
        Err(Error::NotFound) => NOT_FOUND,
        Err(Error::Full) => FULL,
    }
}

pub fn init() {
    locked(|terminals, _| *terminals = Terminals::new());
}

pub fn create() -> i64 {
    locked(|terminals, owner| terminals.create(owner)).map_or(ERROR, |id| id as i64)
}

/// Binds the running process, which must be `shell`.
pub fn bind(id: u64, shell: u32) -> i64 {
    let result = locked(|terminals, current| {
        terminals.shell(id)?;
        if current != shell {
            return Err(Error::Denied);
        }
        terminals.bind(id, shell)?;
        crate::process::attach_current(id);
        Ok(())
    });
    code(result, |()| 0)
}

pub fn send(id: u64, scancode: u8) -> i64 {
    code(locked(|terminals, owner| terminals.send(id, owner, scancode)), |()| 0)
}

pub fn read_input(id: u64, output: &mut [u8]) -> i64 {
    let result = locked(|terminals, shell| terminals.read_input(id, shell, output));
    code(result, |length| length as i64)
}

/// Takes one scancode for a process that uses the terminal as its console.
pub fn read_key(id: u64) -> Option<u8> {
    locked(|terminals, _| terminals.read_key(id))
}

/// Appends output and waits for the owner whenever the terminal is full.
/// Returns `false` if the terminal was closed.
pub fn write(id: u64, bytes: &[u8]) -> bool {
    let mut rest = bytes;
    let mut event = false;
    let active = loop {
        let (count, owned) =
            locked(|terminals, writer| (terminals.write(id, rest), terminals.is_owner(id, writer)));
        let Ok(count) = count else {
            break false;
        };
        rest = &rest[count..];
        // An owner writing to its own terminal would wait for itself.
        if rest.is_empty() || owned {
            break true;
        }
        event |= crate::sched::wait_event(u32::MAX);
    };
    if event {
        crate::sched::return_event();
    }
    active
}

pub fn write_output(id: u64, bytes: &[u8]) -> i64 {
    let shell = locked(|terminals, current| terminals.shell(id).map(|shell| shell == current));
    match shell {
        Ok(true) if write(id, bytes) => bytes.len() as i64,
        Ok(_) => ERROR,
        Err(error) => code::<()>(Err(error), |()| 0),
    }
}

/// Tells programs how much text the owner shows.
pub fn resize(id: u64, columns: u16, rows: u16) -> i64 {
    code(locked(|terminals, owner| terminals.resize(id, owner, columns, rows)), |()| 0)
}

/// Ends the program in the foreground of a terminal, as Ctrl+C should. Input it
/// has not read is dropped, or the shell would take it for commands.
pub fn interrupt(id: u64) -> i64 {
    let flags = crate::sched::interrupt_save();
    let result = locked(|terminals, owner| terminals.shell_of_owner(id, owner)).and_then(|shell| {
        if crate::process::interrupt_foreground(shell) {
            locked(|terminals, _| terminals.clear_input(id));
            Ok(())
        } else {
            Err(Error::Denied)
        }
    });
    crate::sched::interrupt_restore(flags);
    code(result, |()| 0)
}

/// Returns the columns and rows of a terminal.
pub fn size(id: u64) -> (u16, u16) {
    locked(|terminals, _| terminals.size(id))
}

pub fn recv_output(id: u64, output: &mut [u8]) -> i64 {
    let result = locked(|terminals, owner| terminals.read_output(id, owner, output));
    code(result, |length| length as i64)
}

/// Closes the terminals owned by an ending process and detaches it from others.
pub fn release_process(pid: u32) {
    let closed = locked(|terminals, _| terminals.release_process(pid));
    for (index, closed) in closed.iter().enumerate() {
        if *closed {
            crate::process::end_terminal(index as u64 + 1);
        }
    }
}

pub fn close(id: u64) -> i64 {
    let result = locked(|terminals, owner| terminals.close(id, owner));
    if result.is_ok() {
        crate::process::end_terminal(id);
    }
    code(result, |()| 0)
}