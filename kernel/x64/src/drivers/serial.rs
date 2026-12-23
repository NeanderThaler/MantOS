use super::{port::outb, timer};
use crate::sched;
use mantos_core::text_log;

pub fn init() {
    outb(0x3f9, 0x00);
    outb(0x3fb, 0x80);
    outb(0x3f8, 0x03);
    outb(0x3f9, 0x00);
    outb(0x3fb, 0x03);
    outb(0x3fa, 0xc7);
    outb(0x3fc, 0x0b);
}

fn write_unlocked(value: u8) {
    outb(0x3f8, value);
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
    let flags = sched::interrupt_save();
    write_unlocked(value);
    sched::interrupt_restore(flags);
}

fn write_str_unlocked(text: &str) {
    for byte in text.bytes() {
        write_unlocked(byte);
    }
}

pub fn write_str(text: &str) {
    record(text);
    let flags = sched::interrupt_save();
    write_str_unlocked(text);
    sched::interrupt_restore(flags);
}

pub fn write_unicode(character: char) {
    let mut encoded = [0u8; 4];
    write_str(character.encode_utf8(&mut encoded));
}
