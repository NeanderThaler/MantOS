use super::port::outb;

pub fn init() {
    outb(0x3f9, 0x00);
    outb(0x3fb, 0x80);
    outb(0x3f8, 0x03);
    outb(0x3f9, 0x00);
    outb(0x3fb, 0x03);
    outb(0x3fa, 0xc7);
    outb(0x3fc, 0x0b);
}

pub fn write(value: u8) {
    outb(0x3f8, value);
}

pub fn write_str(text: &str) {
    for byte in text.bytes() {
        write(byte);
    }
}
