#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

const LINE_CAPACITY: usize = 64;
const PROCESS_PAGE: usize = 16;

static mut PROCESS_BUFFER: [sdk::ProcessInfo; PROCESS_PAGE] =
    [sdk::ProcessInfo::EMPTY; PROCESS_PAGE];

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("top panic\n");
    sdk::exit(1)
}

fn write_decimal(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut index = digits.len();
    if value == 0 {
        sdk::write_char(b'0');
        return;
    }
    while value != 0 {
        index -= 1;
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    sdk::write_bytes(&digits[index..]);
}

fn percent(numerator: u64, denominator: u64) -> u64 {
    if denominator == 0 {
        0
    } else {
        numerator
            .saturating_mul(100)
            .checked_div(denominator)
            .unwrap_or(100)
            .min(100)
    }
}

fn write_percent(numerator: u64, denominator: u64) {
    write_decimal(percent(numerator, denominator));
    sdk::write_str("%");
}

fn state_name(state: u64) -> &'static str {
    match state {
        sdk::PROCESS_READY => "ready",
        sdk::PROCESS_RUNNING => "running",
        sdk::PROCESS_BLOCKED => "blocked",
        sdk::PROCESS_EXITED => "exited",
        _ => "empty",
    }
}

fn print_snapshot() {
    let system = sdk::system_info();
    let processes = unsafe { &mut *core::ptr::addr_of_mut!(PROCESS_BUFFER) };
    let mut after = 0;
    let mut active = 0;
    sdk::write_str("\nActive processes:\n");
    loop {
        let count = sdk::processes_after(after, processes);
        if count == 0 {
            break;
        }
        for process in &processes[..count] {
            if process.state == sdk::PROCESS_EMPTY || process.state == sdk::PROCESS_EXITED {
                continue;
            }
            active += 1;
            sdk::write_str("PID ");
            write_decimal(process.id);
            sdk::write_str(" | ");
            sdk::write_str(state_name(process.state));
            sdk::write_str(" | ");
            write_decimal(process.memory_bytes / 1024);
            sdk::write_str(" KiB | ");
            write_percent(process.cpu_ticks, system.total_ticks);
            sdk::write_str(" CPU\n");
        }
        after = processes[count - 1].id;
        if count < PROCESS_PAGE {
            break;
        }
    }
    if active == 0 {
        sdk::write_str("No active processes\n");
    }

    sdk::write_str("Processes: ");
    write_decimal(system.process_count);
    sdk::write_str(" | Mem pool: ");
    write_decimal(system.memory_used_bytes / 1024);
    sdk::write_str("/");
    write_decimal(system.memory_total_bytes / 1024);
    sdk::write_str(" KiB (");
    write_percent(system.memory_used_bytes, system.memory_total_bytes);
    sdk::write_str(") | CPU: ");
    write_percent(system.total_ticks.saturating_sub(system.idle_ticks), system.total_ticks);
    sdk::write_str("\n");
}

fn command_argument<'a>(command: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if command.len() <= prefix.len() || command[..prefix.len()] != prefix[..] {
        return None;
    }
    Some(&command[prefix.len()..])
}

fn parse_pid(argument: &[u8]) -> Option<u32> {
    if argument.is_empty() || argument.len() > 10 {
        return None;
    }
    let mut pid = 0u32;
    for byte in argument {
        if !byte.is_ascii_digit() {
            return None;
        }
        pid = pid.checked_mul(10)?.checked_add((byte - b'0') as u32)?;
    }
    if pid == 0 { None } else { Some(pid) }
}

fn handle_command(command: &[u8]) -> bool {
    if command.is_empty() {
        return false;
    }
    if command == b"quit" {
        return true;
    }
    if command == b"refresh" {
        print_snapshot();
        return false;
    }
    if command == b"help" {
        sdk::write_str("Commands: refresh, kill <pid>, quit\n");
        return false;
    }
    if let Some(argument) = command_argument(command, b"kill ") {
        let Some(pid) = parse_pid(argument) else {
            sdk::write_str("Usage: kill <pid>\n");
            return false;
        };
        match sdk::kill(pid) {
            0 => {
                sdk::write_str("Killed PID ");
                write_decimal(u64::from(pid));
                sdk::write_str("\n");
            }
            -5 => sdk::write_str("Cannot kill the current process\n"),
            _ => sdk::write_str("Process not found or already exited\n"),
        }
        print_snapshot();
        return false;
    }
    sdk::write_str("Unknown command; use refresh, kill <pid>, or quit\n");
    false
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
    let mut start = *length;
    while start > 0 && buffer[start - 1] & 0xc0 == 0x80 {
        start -= 1;
    }
    if start > 0 {
        start -= 1;
        while start > 0 && buffer[start] & 0xc0 == 0x80 {
            start -= 1;
        }
    }
    *length = start;
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut line = [0u8; LINE_CAPACITY];
    let mut length = 0usize;
    let mut shift = false;

    sdk::write_str("MantOS top\nCommands: refresh, kill <pid>, quit\n");
    print_snapshot();
    sdk::write_str("top> ");

    loop {
        let scancode = sdk::read_char();
        if scancode == 0 {
            sdk::wait_event(u32::MAX);
            continue;
        }
        match scancode {
            0x2a | 0x36 => shift = true,
            0xaa | 0xb6 => shift = false,
            0x1c => {
                sdk::write_str("\n");
                if handle_command(&line[..length]) {
                    return 0;
                }
                length = 0;
                shift = false;
                sdk::write_str("top> ");
            }
            0x0e => {
                if length > 0 {
                    remove_last_character(&line[..length], &mut length);
                    sdk::write_char(0x08);
                }
            }
            _ => {
                if let Some(character) = sdk::translate(scancode, shift) {
                    if append_character(&mut line, &mut length, character) {
                        let mut encoded = [0u8; 4];
                        let bytes = character.encode_utf8(&mut encoded).as_bytes();
                        sdk::write_bytes(bytes);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_decimal_pids_and_rejects_invalid_input() {
        assert_eq!(parse_pid(b"42"), Some(42));
        assert_eq!(parse_pid(b"0"), None);
        assert_eq!(parse_pid(b"12x"), None);
        assert_eq!(parse_pid(b"4294967296"), None);
    }

    #[test]
    fn percentages_handle_zero_and_overflow() {
        assert_eq!(percent(1, 4), 25);
        assert_eq!(percent(1, 0), 0);
        assert_eq!(percent(u64::MAX, 1), 100);
        assert_eq!(percent(2, 1), 100);
    }
}
