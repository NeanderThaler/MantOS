use crate::drivers::{keyboard, serial, vga};

fn scancode_to_ascii(scancode: u8) -> Option<u8> {
    match scancode {
        0x02 => Some(b'1'),
        0x03 => Some(b'2'),
        0x04 => Some(b'3'),
        0x05 => Some(b'4'),
        0x06 => Some(b'5'),
        0x07 => Some(b'6'),
        0x08 => Some(b'7'),
        0x09 => Some(b'8'),
        0x0a => Some(b'9'),
        0x0b => Some(b'0'),
        0x10 => Some(b'q'),
        0x11 => Some(b'w'),
        0x12 => Some(b'e'),
        0x13 => Some(b'r'),
        0x14 => Some(b't'),
        0x15 => Some(b'y'),
        0x16 => Some(b'u'),
        0x17 => Some(b'i'),
        0x18 => Some(b'o'),
        0x19 => Some(b'p'),
        0x1e => Some(b'a'),
        0x1f => Some(b's'),
        0x20 => Some(b'd'),
        0x21 => Some(b'f'),
        0x22 => Some(b'g'),
        0x23 => Some(b'h'),
        0x24 => Some(b'j'),
        0x25 => Some(b'k'),
        0x26 => Some(b'l'),
        0x2c => Some(b'z'),
        0x2d => Some(b'x'),
        0x2e => Some(b'c'),
        0x2f => Some(b'v'),
        0x30 => Some(b'b'),
        0x31 => Some(b'n'),
        0x32 => Some(b'm'),
        0x33 => Some(b','),
        0x34 => Some(b'.'),
        0x35 => Some(b'/'),
        0x39 => Some(b' '),
        _ => None,
    }
}

fn command_equals(command: &[u8], expected: &[u8]) -> bool {
    command.len() == expected.len()
        && command
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

pub fn run() -> ! {
    let mut command = [0u8; 64];
    let mut length = 0usize;

    serial::write_str("K> ");
    vga::write_str("K> ");

    loop {
        if let Some(scancode) = keyboard::read() {
            match scancode {
                0x1c => {
                    serial::write(b'\n');
                    vga::write_str("\n");
                    if command_equals(&command[..length], b"msh") {
                        match crate::program::start_msh() {
                            Ok(()) => {
                                serial::write_str("msh exited\n");
                                vga::write_str("msh exited\n");
                            }
                            Err(()) => {
                                serial::write_str("Could not start msh\n");
                                vga::write_str("Could not start msh\n");
                            }
                        }
                    } else if length != 0 {
                        serial::write_str("Unknown command\n");
                        vga::write_str("Unknown command\n");
                    }
                    length = 0;
                    serial::write_str("K> ");
                    vga::write_str("K> ");
                }
                0x0e => {
                    if length > 0 {
                        length -= 1;
                    }
                }
                _ => {
                    if let Some(character) = scancode_to_ascii(scancode) {
                        if length < command.len() {
                            command[length] = character;
                            length += 1;
                            serial::write(character);
                        }
                    }
                }
            }
        } else {
            core::hint::spin_loop();
        }
    }
}
