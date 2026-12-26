//! The system calls about terminals. [`Terminals`] keeps the table and its rules;
//! this adds locking, waiting and the ending of programs.

use crate::runtime::{self, Target};
use crate::sched::EVENT_KEY;
use crate::terminal::{Error, Terminals, MAX_TERMINALS};

const MAX_IO: usize = 2048;

const ERROR: i64 = -1;
const NOT_FOUND: i64 = -2;
const FULL: i64 = -3;
const INVALID_MEMORY: i64 = -2;

/// Runs one operation with interrupts disabled and tells waiting threads if it
/// gave them something to do. It receives the ID of the running process.
fn locked<T: Target, R>(operation: impl FnOnce(&mut Terminals, u32) -> R) -> R {
    let saved = T::interrupt_save();
    let terminals = unsafe { &mut *T::terminals() };
    let result = operation(terminals, T::current_id());
    if terminals.take_changed() {
        T::notify(EVENT_KEY);
    }
    T::interrupt_restore(saved);
    result
}

fn code<R>(result: Result<R, Error>, value: impl FnOnce(R) -> i64) -> i64 {
    match result {
        Ok(result) => value(result),
        Err(Error::Denied) => ERROR,
        Err(Error::NotFound) => NOT_FOUND,
        Err(Error::Full) => FULL,
    }
}

pub fn create<T: Target>() -> i64 {
    locked::<T, _>(|terminals, owner| terminals.create(owner)).map_or(ERROR, |id| id as i64)
}

/// Makes the running process the shell of a terminal.
pub fn bind<T: Target>(id: u64) -> i64 {
    let result = locked::<T, _>(|terminals, shell| {
        terminals.bind(id, shell)?;
        if let Some(index) = T::current_process() {
            runtime::locked::<T, _>(|table| table.attach(index, id));
        }
        Ok(())
    });
    code(result, |()| 0)
}

pub fn send<T: Target>(id: u64, scancode: u64) -> i64 {
    let Ok(scancode) = u8::try_from(scancode) else {
        return ERROR;
    };
    let result = locked::<T, _>(|terminals, owner| terminals.send(id, owner, scancode));
    code(result, |()| 0)
}

/// Takes bytes from a terminal and copies them to the running process.
#[inline(never)]
fn receive<T: Target>(
    address: u64,
    length: u64,
    operation: impl FnOnce(&mut Terminals, u32, &mut [u8]) -> Result<usize, Error>,
) -> i64 {
    if length > MAX_IO as u64 {
        return ERROR;
    }
    let length = length as usize;
    // Check first: what is taken from the terminal must not get lost.
    if length != 0 && !T::writable(address, length) {
        return INVALID_MEMORY;
    }
    let mut buffer = [0; MAX_IO];
    let result =
        locked::<T, _>(|terminals, current| operation(terminals, current, &mut buffer[..length]));
    code(result, |length| {
        if length == 0 || T::copy_to_user(address, &buffer[..length]) {
            length as i64
        } else {
            INVALID_MEMORY
        }
    })
}

/// Reads scancodes as the shell of a terminal.
pub fn read<T: Target>(id: u64, address: u64, length: u64) -> i64 {
    receive::<T>(address, length, |terminals, shell, output| {
        terminals.read_input(id, shell, output)
    })
}

/// Reads output as the owner of a terminal.
pub fn receive_output<T: Target>(id: u64, address: u64, length: u64) -> i64 {
    receive::<T>(address, length, |terminals, owner, output| {
        terminals.read_output(id, owner, output)
    })
}

/// Writes output as the shell of a terminal.
#[inline(never)]
pub fn write_output<T: Target>(id: u64, address: u64, length: u64) -> i64 {
    if length > MAX_IO as u64 {
        return ERROR;
    }
    let mut buffer = [0; MAX_IO];
    let bytes = &mut buffer[..length as usize];
    if !bytes.is_empty() && !T::copy_from_user(address, bytes) {
        return INVALID_MEMORY;
    }
    let is_shell =
        locked::<T, _>(|terminals, current| terminals.shell(id).map(|shell| shell == current));
    match is_shell {
        Ok(true) if write::<T>(id, bytes) => length as i64,
        Ok(_) => ERROR,
        Err(error) => code::<()>(Err(error), |()| 0),
    }
}

/// Takes one scancode for a process that uses the terminal as its console.
pub fn read_key<T: Target>(id: u64) -> Option<u8> {
    locked::<T, _>(|terminals, _| terminals.read_key(id))
}

/// Appends output and waits for the owner whenever the terminal is full.
/// Returns `false` if the terminal was closed.
pub fn write<T: Target>(id: u64, bytes: &[u8]) -> bool {
    let mut rest = bytes;
    let mut event = false;
    let active = loop {
        let (count, owned) = locked::<T, _>(|terminals, writer| {
            (terminals.write(id, rest), terminals.is_owner(id, writer))
        });
        let Ok(count) = count else {
            break false;
        };
        rest = &rest[count..];
        // An owner writing to its own terminal would wait for itself.
        if rest.is_empty() || owned {
            break true;
        }
        event |= T::wait_event_kind(u32::MAX, EVENT_KEY);
    };
    if event {
        T::return_event(EVENT_KEY);
    }
    active
}

/// Tells programs how much text the owner shows.
pub fn resize<T: Target>(id: u64, columns: u64, rows: u64) -> i64 {
    match (u16::try_from(columns), u16::try_from(rows)) {
        (Ok(columns), Ok(rows)) => code(
            locked::<T, _>(|terminals, owner| terminals.resize(id, owner, columns, rows)),
            |()| 0,
        ),
        _ => ERROR,
    }
}

/// Ends the program in the foreground of a terminal, as Ctrl+C should. Input it
/// has not read is dropped, or the shell would take it for commands.
pub fn interrupt<T: Target>(id: u64) -> i64 {
    let saved = T::interrupt_save();
    let shell = locked::<T, _>(|terminals, owner| terminals.shell_of_owner(id, owner));
    let result = shell.and_then(|shell| {
        if runtime::interrupt_foreground::<T>(shell) {
            locked::<T, _>(|terminals, _| terminals.clear_input(id));
            Ok(())
        } else {
            Err(Error::Denied)
        }
    });
    T::interrupt_restore(saved);
    code(result, |()| 0)
}

/// Whether the running process is a shell that has not read a Ctrl+C yet.
pub fn take_interrupt<T: Target>() -> bool {
    let id = runtime::current_terminal::<T>();
    id != 0 && locked::<T, _>(|terminals, shell| terminals.take_interrupt(id, shell))
}

/// Returns the columns and rows of a terminal.
pub fn size<T: Target>(id: u64) -> (u16, u16) {
    locked::<T, _>(|terminals, _| terminals.size(id))
}

/// Closes the terminals owned by an ending process and detaches it from others.
pub fn release_process<T: Target>(process: u32) {
    let closed: [bool; MAX_TERMINALS] =
        locked::<T, _>(|terminals, _| terminals.release_process(process));
    for (index, closed) in closed.iter().enumerate() {
        if *closed {
            runtime::end_terminal::<T>(index as u64 + 1);
        }
    }
}

pub fn close<T: Target>(id: u64) -> i64 {
    let result = locked::<T, _>(|terminals, owner| terminals.close(id, owner));
    if result.is_ok() {
        runtime::end_terminal::<T>(id);
    }
    code(result, |()| 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console;
    use crate::runtime::tests::{printed, set_running, user_memory, Machine};

    /// The test machine gives every process the same ID, so one process plays
    /// the owner as well as the shell.
    #[test]
    fn a_shell_reads_and_writes_through_its_terminal() {
        crate::runtime::start::<Machine>("/bin/good", &[]).unwrap();
        set_running(Some(0), b"text............");
        assert_eq!(create::<Machine>(), 1);
        assert_eq!(bind::<Machine>(1), 0);
        assert_eq!(bind::<Machine>(1), ERROR);
        assert_eq!(bind::<Machine>(9), NOT_FOUND);

        assert_eq!(console::write_bytes::<Machine>(0, 4), 4);
        assert_eq!(console::write_unicode::<Machine>(0xe4), 0xe4);
        assert_eq!(resize::<Machine>(1, 100, 30), 0);
        assert_eq!(resize::<Machine>(1, 1 << 16, 30), ERROR);
        assert_eq!(console::size::<Machine>(), 100 << 16 | 30);
        assert_eq!(console::set_cursor::<Machine>(29, 99), 0);
        assert_eq!(console::set_cursor::<Machine>(30, 0), u64::MAX);
        assert_eq!(receive_output::<Machine>(1, 1, 16), INVALID_MEMORY);
        assert_eq!(receive_output::<Machine>(1, 0, 16), 15, "nothing was lost");
        assert_eq!(user_memory(), b"text\xc3\xa4\x1b[30;100H.");
        assert_eq!(receive_output::<Machine>(1, 0, 16), 0);
        assert_eq!(printed(), "");

        assert_eq!(send::<Machine>(1, 0x1c), 0);
        assert_eq!(send::<Machine>(1, 0x100), ERROR);
        assert_eq!(console::read_char::<Machine>(), 0x1c);
        assert_eq!(console::read_char::<Machine>(), 0);
        assert_eq!(read::<Machine>(1, 0, MAX_IO as u64 + 1), ERROR);
        assert_eq!(interrupt::<Machine>(1), ERROR, "no program runs");
        assert!(!take_interrupt::<Machine>());
        for scancode in [0x1d, 0x2e] {
            assert_eq!(send::<Machine>(1, scancode), 0);
        }
        assert!(take_interrupt::<Machine>());
    }
}
