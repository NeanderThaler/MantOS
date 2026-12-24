use super::{
    port::{inb, outb},
    timer,
};
use crate::sched;
use mantos_core::text_log;

const DATA: u16 = 0x3f8;
const LINE_STATUS: u16 = 0x3fd;
const TRANSMITTER_EMPTY: u8 = 0x20;
const POLL_LIMIT: usize = 100_000;

pub fn init() {
    outb(0x3f9, 0x00);
    outb(0x3fb, 0x80);
    outb(0x3f8, 0x03);
    outb(0x3f9, 0x00);
    outb(0x3fb, 0x03);
    outb(0x3fa, 0xc7);
    outb(0x3fc, 0x0b);
}

fn wait_for_transmitter(mut status: impl FnMut() -> u8) -> bool {
    for _ in 0..POLL_LIMIT {
        if status() & TRANSMITTER_EMPTY != 0 {
            return true;
        }
    }
    false
}

fn write_unlocked(value: u8) {
    if !wait_for_transmitter(|| inb(LINE_STATUS)) {
        return;
    }
    let flags = sched::interrupt_save();
    outb(DATA, value);
    sched::interrupt_restore(flags);
}

fn record(text: &str) {
    let flags = sched::interrupt_save();
    text_log::write(text, timer::ticks());
    sched::interrupt_restore(flags);
}

pub fn write(value: u8) {
    if value.is_ascii() {
        let bytes = [value];
        record(unsafe { core::str::from_utf8_unchecked(&bytes) });
    }
    write_unlocked(value);
}

pub fn write_str(text: &str) {
    // At the speed of the port, another thread could write into the same line.
    sched::hold();
    record(text);
    for byte in text.bytes() {
        write_unlocked(byte);
    }
    sched::release();
}

pub fn write_unicode(character: char) {
    let mut encoded = [0u8; 4];
    write_str(character.encode_utf8(&mut encoded));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transmitter_wait_is_bounded_and_accepts_ready_status() {
        let mut reads = 0;
        assert!(!wait_for_transmitter(|| {
            reads += 1;
            0
        }));
        assert_eq!(reads, POLL_LIMIT);

        let mut reads = 0;
        assert!(wait_for_transmitter(|| {
            reads += 1;
            if reads == 2 { TRANSMITTER_EMPTY } else { 0 }
        }));
        assert_eq!(reads, 2);
    }
}
