//! The generator for random numbers in the BCM2835.

use core::ptr::{read_volatile, write_volatile};

use mantos_core::random;

use crate::board;
use crate::process::Pi;

const CONTROL: *mut u32 = 0x2010_4000 as *mut u32;
const STATUS: *mut u32 = 0x2010_4004 as *mut u32;
const DATA: *const u32 = 0x2010_4008 as *const u32;
const ENABLE: u32 = 1;
/// The first numbers are not random enough, so the hardware leaves out this many.
const WARM_UP: u32 = 0x4_0000;
const WAIT_US: u32 = 1000;

/// Starts the generator. It stays on, because it needs a while for its first numbers.
///
/// # Safety
/// Call once, before programs run.
pub unsafe fn start() {
    write_volatile(STATUS, WARM_UP);
    write_volatile(CONTROL, ENABLE);
}

fn word() -> Option<u32> {
    let start = board::now();
    // The upper byte counts the numbers that are ready.
    while unsafe { read_volatile(STATUS) } >> 24 == 0 {
        if board::now().wrapping_sub(start) > WAIT_US {
            return None;
        }
    }
    Some(unsafe { read_volatile(DATA) })
}

fn source() -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    for part in bytes.chunks_exact_mut(4) {
        part.copy_from_slice(&word()?.to_le_bytes());
    }
    Some(bytes)
}

pub fn random_word() -> Option<u32> {
    let mut bytes = [0; 4];
    random::fill(&mut bytes, &mut source, &mut || board::now().into())
        .then(|| u32::from_le_bytes(bytes))
}

pub fn call(address: u64, length: u64) -> u64 {
    random::call::<Pi>(address, length, &mut source, &mut || board::now().into())
}
