use core::sync::atomic::{AtomicU32, Ordering};

use crate::drivers::{keyboard, serial, vga};

static DESKTOP_PID: AtomicU32 = AtomicU32::new(0);

fn scancode_to_ascii(scancode: u8, shift: bool) -> Option<u8> {
    let character = match scancode {
        0x02 => b'1',
        0x03 => b'2',
        0x04 => b'3',
        0x05 => b'4',
        0x06 => b'5',
        0x07 => b'6',
        0x08 => b'7',
        0x09 => b'8',
        0x0a => b'9',
        0x0b => b'0',
        0x10 => b'q',
        0x11 => b'w',
        0x12 => b'e',
        0x13 => b'r',
        0x14 => b't',
        0x15 => b'y',
        0x16 => b'u',
        0x17 => b'i',
        0x18 => b'o',
        0x19 => b'p',
        0x1e => b'a',
        0x1f => b's',
        0x20 => b'd',
        0x21 => b'f',
        0x22 => b'g',
        0x23 => b'h',
        0x24 => b'j',
        0x25 => b'k',
        0x26 => b'l',
        0x2c => b'z',
        0x2d => b'x',
        0x2e => b'c',
        0x2f => b'v',
        0x30 => b'b',
        0x31 => b'n',
        0x32 => b'm',
        0x33 => b',',
        0x34 => b'.',
        0x35 => b'/',
        0x39 => b' ',
        _ => return None,
    };
    if shift && character.is_ascii_lowercase() {
        Some(character.to_ascii_uppercase())
    } else {
        Some(character)
    }
}

fn command_equals(command: &[u8], expected: &[u8]) -> bool {
    command.len() == expected.len()
        && command
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

fn command_argument<'a>(command: &'a [u8], prefix: &[u8]) -> Option<&'a str> {
    if command.len() <= prefix.len() || command[..prefix.len()] != prefix[..] {
        return None;
    }
    core::str::from_utf8(&command[prefix.len()..]).ok()
}

fn write_pid(pid: u32) {
    let mut digits = [0u8; 8];
    for index in 0..digits.len() {
        let shift = (digits.len() - index - 1) * 4;
        let value = ((pid >> shift) & 0xf) as u8;
        digits[index] = if value < 10 {
            b'0' + value
        } else {
            b'a' + value - 10
        };
    }
    for digit in digits {
        serial::write(digit);
        vga::write_char(digit);
    }
}

fn process_state_name(state: crate::process::ProcessState) -> &'static str {
    match state {
        crate::process::ProcessState::Empty => "empty",
        crate::process::ProcessState::Ready => "ready",
        crate::process::ProcessState::Running => "running",
        crate::process::ProcessState::Blocked => "blocked",
        crate::process::ProcessState::Exited => "exited",
    }
}

pub fn run() -> ! {
    let mut command = [0u8; 64];
    let mut length = 0usize;
    let mut shift = false;

    serial::write_str("K> ");
    vga::write_str("K> ");

    loop {
        if let Some(scancode) = keyboard::read() {
            match scancode {
                0x2a | 0x36 => shift = true,
                0xaa | 0xb6 => shift = false,
                0x1c => {
                    serial::write(b'\n');
                    vga::write_str("\n");
                    let mut handled = false;
                    if let Some(path) = command_argument(&command[..length], b"spawn ") {
                        handled = true;
                        match crate::program::spawn(path) {
                            Ok(pid) => {
                                serial::write_str("pid=");
                                vga::write_str("pid=");
                                write_pid(pid);
                                serial::write_str("\n");
                                vga::write_str("\n");
                            }
                            Err(()) => {
                                serial::write_str("Could not spawn process\n");
                                vga::write_str("Could not spawn process\n");
                            }
                        }
                    } else if command_equals(&command[..length], b"waitall") {
                        handled = true;
                        if crate::process::waitall().is_ok() {
                            serial::write_str("processes reaped\n");
                            vga::write_str("processes reaped\n");
                        } else {
                            serial::write_str("Could not wait for processes\n");
                            vga::write_str("Could not wait for processes\n");
                        }
                    } else if let Some(path) = command_argument(&command[..length], b"run ") {
                        handled = true;
                        match crate::program::start(path) {
                            Ok(()) => {
                                serial::write_str("process exited\n");
                                vga::write_str("process exited\n");
                            }
                            Err(()) => {
                                serial::write_str("Could not run process\n");
                                vga::write_str("Could not run process\n");
                            }
                        }
                    } else if command_equals(&command[..length], b"desktop") {
                        handled = true;
                        if crate::drivers::framebuffer::graphics_owner() != 0
                            || crate::process::is_running(DESKTOP_PID.load(Ordering::Acquire))
                        {
                            serial::write_str("Desktop already running\n");
                            vga::write_str("Desktop already running\n");
                        } else {
                            match crate::program::spawn("/bin/DESKTOP") {
                                Ok(pid) => {
                                    DESKTOP_PID.store(pid, Ordering::Release);
                                    serial::write_str("desktop pid=");
                                    vga::write_str("desktop pid=");
                                    write_pid(pid);
                                    serial::write_str("\n");
                                    vga::write_str("\n");
                                }
                                Err(()) => {
                                    serial::write_str("Could not start desktop\n");
                                    vga::write_str("Could not start desktop\n");
                                }
                            }
                        }
                    } else if command_equals(&command[..length], b"msh") {
                        handled = true;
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
                    } else if command_equals(&command[..length], b"ps") {
                        handled = true;
                        let processes = crate::process::snapshot();
                        let mut count = 0;
                        for process in processes
                            .iter()
                            .filter(|process| process.state != crate::process::ProcessState::Empty)
                        {
                            count += 1;
                            serial::write_str("pid=");
                            vga::write_str("pid=");
                            write_pid(process.id);
                            serial::write_str(" state=");
                            vga::write_str(" state=");
                            let state = process_state_name(process.state);
                            serial::write_str(state);
                            vga::write_str(state);
                            serial::write(b'\n');
                            vga::write_char(b'\n');
                        }
                        if count == 0 {
                            serial::write_str("no processes\n");
                            vga::write_str("no processes\n");
                        }
                    } else if let Some(path) = command_argument(&command[..length], b"modload ") {
                        handled = true;
                        let result = crate::modules::load(path);
                        if result == 0 {
                            serial::write_str("Module loaded\n");
                            vga::write_str("Module loaded\n");
                        } else {
                            serial::write_str("Module load failed\n");
                            vga::write_str("Module load failed\n");
                        }
                    } else if let Some(path) = command_argument(&command[..length], b"modunload ") {
                        handled = true;
                        let result = crate::modules::unload(path);
                        if result == 0 {
                            serial::write_str("Module unloaded\n");
                            vga::write_str("Module unloaded\n");
                        } else {
                            serial::write_str("Module unload failed\n");
                            vga::write_str("Module unload failed\n");
                        }
                    } else if let Some(path) = command_argument(&command[..length], b"modreload ") {
                        handled = true;
                        let result = crate::modules::reload(path);
                        if result == 0 {
                            serial::write_str("Module reloaded\n");
                            vga::write_str("Module reloaded\n");
                        } else {
                            serial::write_str("Module reload failed\n");
                            vga::write_str("Module reload failed\n");
                        }
                    } else if let Some(path) = command_argument(&command[..length], b"modscan ") {
                        handled = true;
                        let result = crate::modules::load_all(path);
                        if result >= 0 {
                            serial::write_str("Module scan completed\n");
                            vga::write_str("Module scan completed\n");
                        } else {
                            serial::write_str("Module scan failed\n");
                            vga::write_str("Module scan failed\n");
                        }
                    }
                    if !handled && length != 0 {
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
                        vga::write_char(0x08);
                    }
                }
                _ => {
                    if let Some(character) = scancode_to_ascii(scancode, shift) {
                        if length < command.len() {
                            command[length] = character;
                            length += 1;
                            serial::write(character);
                            vga::write_char(character);
                        }
                    }
                }
            }
        } else {
            core::hint::spin_loop();
        }
    }
}
