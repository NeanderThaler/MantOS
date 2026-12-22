use core::sync::atomic::{AtomicU32, Ordering};

use crate::drivers::{keyboard, serial, vga};

static DESKTOP_PID: AtomicU32 = AtomicU32::new(0);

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

fn append_character(buffer: &mut [u8], length: &mut usize, character: char) -> bool {
    let mut encoded = [0u8; 4];
    let bytes = character.encode_utf8(&mut encoded).as_bytes();
    if *length + bytes.len() > buffer.len() {
        return false;
    }
    buffer[*length..*length + bytes.len()].copy_from_slice(bytes);
    *length += bytes.len();
    true
}

fn remove_last_character(buffer: &[u8], length: &mut usize) {
    let mut start = *length - 1;
    while start > 0 && buffer[start] & 0xc0 == 0x80 {
        start -= 1;
    }
    *length = start;
}

fn write_layout_status() {
    serial::write_str("Keyboard layout: ");
    serial::write_str(keyboard::layout_name());
    serial::write(b'\n');
    vga::write_str("Keyboard layout: ");
    vga::write_str(keyboard::layout_name());
    vga::write_str("\n");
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

fn write_decimal(mut value: usize) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for digit in &digits[at..] {
        serial::write(*digit);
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

pub fn read_keyboard() -> Option<u8> {
    let flags = crate::sched::interrupt_save();
    let desktop_pid = DESKTOP_PID.load(Ordering::Acquire);
    let desktop_running = desktop_pid != 0 && crate::process::is_running(desktop_pid);
    let current_pid = crate::sched::current_id();
    let allowed = ( !desktop_running || current_pid == desktop_pid )
        && crate::drivers::framebuffer::input_allowed(current_pid);
    let result = if allowed { keyboard::read() } else { None };
    crate::sched::interrupt_restore(flags);
    result
}

pub fn run() -> ! {
    let defaults: &[&str] = if crate::net::initialized() {
        &["/bin/webserver", "/bin/telnetd"]
    } else {
        &[]
    };
    let _ = mantos_core::startup::start::<crate::process::Pc>(defaults, |problem| {
        match problem {
            mantos_core::startup::Problem::Invalid(error) => {
                let line = error.map_or(0, |error| error.line);
                serial::write_str("startup.yml: line ");
                write_decimal(line);
                serial::write_str("; using defaults\n");
            }
            mantos_core::startup::Problem::TooLarge => {
                serial::write_str("startup.yml: too large; using defaults\n");
            }
            mantos_core::startup::Problem::TooMany => {
                serial::write_str("startup.yml: too many programs; using defaults\n");
            }
            mantos_core::startup::Problem::Program(path) => {
                serial::write_str("startup: could not start ");
                serial::write_str(path);
                serial::write(b'\n');
            }
        }
    });
    let mut command = [0u8; 256];
    let mut length = 0usize;
    let mut shift = false;

    serial::write_str("K> ");
    vga::write_str("K> ");

    loop {
        if let Some(scancode) = read_keyboard() {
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
                            // Free the slot of the previous desktop, which has ended.
                            let _ = crate::process::wait(DESKTOP_PID.load(Ordering::Acquire));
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
                    } else if command_equals(&command[..length], b"layout") {
                        handled = true;
                        if mantos_core::file_calls::reload_layout::<crate::process::Pc>() {
                            write_layout_status();
                        } else {
                            serial::write_str("Could not reload keyboard layout\n");
                            vga::write_str("Could not reload keyboard layout\n");
                        }
                    } else if command_equals(&command[..length], b"ps") {
                        handled = true;
                        let mut last = 0;
                        while let Some((id, state)) = crate::process::next_after(last) {
                            last = id;
                            serial::write_str("pid=");
                            vga::write_str("pid=");
                            write_pid(id);
                            serial::write_str(" state=");
                            vga::write_str(" state=");
                            let state = process_state_name(state);
                            serial::write_str(state);
                            vga::write_str(state);
                            serial::write(b'\n');
                            vga::write_char(b'\n');
                        }
                        if last == 0 {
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
                    shift = false;
                    serial::write_str("K> ");
                    vga::write_str("K> ");
                }
                0x0e => {
                    if length > 0 {
                        remove_last_character(&command, &mut length);
                        vga::write_char(0x08);
                    }
                }
                _ => {
                    if let Some(character) = keyboard::translate(scancode, shift) {
                        if append_character(&mut command, &mut length, character) {
                            serial::write_unicode(character);
                            vga::write_unicode(character);
                        }
                    }
                }
            }
        } else {
            crate::sched::wait_event(u32::MAX);
        }
    }
}
