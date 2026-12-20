use super::port::outb;
use crate::arch::x86_64::idt::{irq_restore, irq_save};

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

pub fn write(value: u8) {
    let flags = irq_save();
    write_unlocked(value);
    irq_restore(flags);
}

fn write_str_unlocked(text: &str) {
    for byte in text.bytes() {
        write_unlocked(byte);
    }
}

pub fn write_str(text: &str) {
    let flags = irq_save();
    write_str_unlocked(text);
    irq_restore(flags);
}

pub fn write_unicode(character: char) {
    let mut encoded = [0u8; 4];
    write_str(character.encode_utf8(&mut encoded));
}
