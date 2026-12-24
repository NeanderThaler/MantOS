//! The PC CMOS real-time clock. Its values are interpreted as UTC.

use mantos_core::time::cmos_unix;

use super::port::{inb, outb};

const ADDRESS: u16 = 0x70;
const DATA: u16 = 0x71;
const STATUS_A: u8 = 0x0a;
const STATUS_B: u8 = 0x0b;
const UPDATE_IN_PROGRESS: u8 = 0x80;

fn register(number: u8) -> u8 {
    outb(ADDRESS, 0x80 | number);
    let value = inb(DATA);
    outb(ADDRESS, number);
    value
}

fn wait_for_update() -> bool {
    for _ in 0..10_000 {
        if register(STATUS_A) & UPDATE_IN_PROGRESS == 0 {
            return true;
        }
    }
    false
}

fn read_block(output: &mut [u8; 8]) {
    const REGISTERS: [u8; 8] = [0x00, 0x02, 0x04, 0x07, 0x08, 0x09, 0x32, STATUS_B];
    for (slot, number) in output.iter_mut().zip(REGISTERS) {
        *slot = register(number);
    }
}

/// Reads a stable CMOS date, or returns `None` for an invalid or changing clock.
pub fn read() -> Option<u64> {
    if !wait_for_update() {
        return None;
    }
    let mut previous = [0; 8];
    read_block(&mut previous);
    for _ in 0..3 {
        let mut current = [0; 8];
        read_block(&mut current);
        if current[..7] == previous[..7]
            && current[7] & 0x07 == previous[7] & 0x07
        {
            return cmos_unix(
                current[0], current[1], current[2], current[3], current[4], current[5],
                current[6], current[7],
            );
        }
        previous = current;
    }
    None
}
