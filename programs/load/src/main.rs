//! Keeps the processor busy, to see how the system behaves under load.
//!
//! `load [percent] [seconds]` computes for this share of the time. Without
//! arguments it takes everything for ten seconds.
#![no_std]
#![cfg_attr(not(test), no_main)]

use mantos_sdk as sdk;

/// Ticks in which the wanted share is reached, 0.2 seconds.
const PERIOD: u64 = 20;
const TICKS_PER_SECOND: u64 = 100;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("load panic\n");
    sdk::exit(1)
}

fn parse(text: &[u8]) -> Option<u64> {
    if text.is_empty() || text.len() > 6 || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(text.iter().fold(0, |value, digit| value * 10 + u64::from(digit - b'0')))
}

fn argument(index: usize, default: u64) -> Option<u64> {
    if sdk::argument_count() <= index as i64 {
        return Some(default);
    }
    let mut buffer = [0; 16];
    let length = sdk::argument(index, &mut buffer)?;
    parse(&buffer[..length])
}

fn compute() {
    let mut value = 1u32;
    for _ in 0..20_000 {
        value = core::hint::black_box(value.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let (Some(percent @ 1..=100), Some(seconds)) = (argument(0, 100), argument(1, 10)) else {
        sdk::write_str("Usage: load [percent] [seconds]\n");
        return 1;
    };
    let start = sdk::ticks();
    let end = start + seconds * TICKS_PER_SECOND;
    loop {
        let now = sdk::ticks();
        if now >= end {
            return 0;
        }
        let position = (now - start) % PERIOD;
        if position < PERIOD * percent / 100 {
            compute();
        } else {
            sdk::wait_event_kind((PERIOD - position) as u32, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_numbers_are_accepted() {
        assert_eq!(parse(b"60"), Some(60));
        assert_eq!(parse(b"999999"), Some(999_999));
        for text in [&b""[..], b"-1", b"5x", b"1000000"] {
            assert_eq!(parse(text), None);
        }
    }
}
