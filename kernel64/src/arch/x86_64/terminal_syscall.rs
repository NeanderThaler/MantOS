use crate::process::memory::{copy_from_user, copy_to_user, valid_user_range};
use crate::terminal;

const MAX_IO: usize = 2048;
const INVALID: u64 = u64::MAX;
const INVALID_OUTPUT: u64 = u64::MAX - 1;

fn result(value: i64) -> u64 {
    value as u64
}

pub fn create() -> u64 {
    result(terminal::create())
}

pub fn bind(id: u64) -> u64 {
    result(terminal::bind(id, crate::sched::current_id()))
}

pub fn send(id: u64, scancode: u64) -> u64 {
    if scancode > u64::from(u8::MAX) {
        return INVALID;
    }
    result(terminal::send(id, scancode as u8))
}

pub fn read(id: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length != 0 && !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    let received = terminal::read_input(id, &mut buffer[..length]);
    if received > 0 && !copy_to_user(pointer, &buffer[..received as usize]) {
        return INVALID_OUTPUT;
    }
    result(received)
}

pub fn write(id: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length != 0 && !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    if length != 0 && !copy_from_user(pointer, &mut buffer[..length]) {
        return INVALID_OUTPUT;
    }
    result(terminal::write_output(id, &buffer[..length]))
}

pub fn recv(id: u64, pointer: u64, length: u64) -> u64 {
    if length > MAX_IO as u64 {
        return INVALID;
    }
    let length = length as usize;
    if length != 0 && !valid_user_range(pointer, length) {
        return INVALID_OUTPUT;
    }
    let mut buffer = [0u8; MAX_IO];
    let received = terminal::recv_output(id, &mut buffer[..length]);
    if received > 0 && !copy_to_user(pointer, &buffer[..received as usize]) {
        return INVALID_OUTPUT;
    }
    result(received)
}

pub fn resize(id: u64, columns: u64, rows: u64) -> u64 {
    match (u16::try_from(columns), u16::try_from(rows)) {
        (Ok(columns), Ok(rows)) => result(terminal::resize(id, columns, rows)),
        _ => INVALID,
    }
}

pub fn interrupt(id: u64) -> u64 {
    result(terminal::interrupt(id))
}

pub fn close(id: u64) -> u64 {
    result(terminal::close(id))
}
