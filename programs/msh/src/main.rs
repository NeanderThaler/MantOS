#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

use mantos_sdk as sdk;
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

mod editor;
mod path;
mod pipeline;
mod settings;

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("msh panic\n");
    sdk::exit(1)
}

const MAX_ARGUMENTS: usize = 128;
const DEFAULT_SEARCH_PATH: &[u8] = b"/bin";
const LIST_CAPACITY: usize = 4096;
const FILE_CAPACITY: usize = 65536;
const SAVE_CAPACITY: usize = FILE_CAPACITY * 2;
const PROCESS_PAGE: usize = 16;

static mut PROCESS_BUFFER: [sdk::ProcessInfo; PROCESS_PAGE] =
    [sdk::ProcessInfo::EMPTY; PROCESS_PAGE];
static mut LIST_BUFFER: [u8; LIST_CAPACITY] = [0; LIST_CAPACITY];
static mut FILE_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];
static mut LOG_BUFFER: [u8; 4096] = [0; 4096];
static mut LOG_TERMINAL: bool = false;
static mut SAVE_BUFFER: [u8; SAVE_CAPACITY] = [0; SAVE_CAPACITY];
static mut LAST_STATUS: i32 = 0;
static mut STAGE_COMMANDS: [[u8; path::PATH_CAPACITY]; pipeline::MAX_STAGES] =
    [[0; path::PATH_CAPACITY]; pipeline::MAX_STAGES];
static mut REDIRECT_PATHS: [[u8; path::PATH_CAPACITY]; pipeline::MAX_STAGES * 2] =
    [[0; path::PATH_CAPACITY]; pipeline::MAX_STAGES * 2];

/// The desktop starts a shell with its terminal number and, optionally, a
/// command to run first.
fn initialize_terminal() -> bool {
    let terminal = if sdk::argument_count() < 1 {
        true
    } else {
        let mut buffer = [0u8; 32];
        match sdk::argument(0, &mut buffer).map(|length| &buffer[..length]) {
            Some([digit @ b'1'..=b'4']) => sdk::terminal_bind(u64::from(digit - b'0')) == 0,
            _ => false,
        }
    };
    unsafe { LOG_TERMINAL = sdk::argument_count() > 0 && terminal };
    terminal
}

fn sys_write_char(byte: u8) {
    sdk::write_char(byte);
}

fn sys_write_bytes(bytes: &[u8]) {
    sdk::write_bytes(bytes);
}

pub(crate) fn sys_write_str(text: &str) {
    sdk::write_str(text);
}

pub(crate) fn sys_write_error_str(text: &str) {
    let _ = sdk::write_error(text.as_bytes());
}

fn sys_write_unicode(character: char) {
    sdk::write_unicode(character);
}

pub(crate) fn sys_translate(scancode: u8, shift: bool) -> Option<char> {
    sdk::translate(scancode, shift)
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

fn append_bytes(buffer: &mut [u8], length: &mut usize, bytes: &[u8]) -> bool {
    if bytes.len() > buffer.len() - *length {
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

fn list_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(LIST_BUFFER) as *mut u8,
            LIST_CAPACITY,
        )
    }
}

pub(crate) fn file_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(FILE_BUFFER) as *mut u8,
            FILE_CAPACITY,
        )
    }
}

pub(crate) fn save_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(SAVE_BUFFER) as *mut u8,
            SAVE_CAPACITY,
        )
    }
}

fn path_text(path: &[u8]) -> Option<&str> {
    let end = path
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(path.len());
    core::str::from_utf8(&path[..end]).ok()
}

pub(crate) fn sys_clear_screen() {
    sdk::clear_screen();
}

pub(crate) fn sys_set_cursor(row: usize, column: usize) {
    sdk::set_cursor(row, column);
}

pub(crate) fn sys_write_vga(bytes: &[u8]) {
    if !bytes.is_empty() {
        sdk::write_vga(bytes);
    }
}

pub(crate) fn sys_file_exists(path: &[u8]) -> Option<bool> {
    path_text(path).map(sdk::file_exists)
}

pub(crate) fn sys_path_is_directory(path: &[u8]) -> bool {
    path_text(path).is_some_and(sdk::path_is_directory)
}

pub(crate) fn sys_read_file(path: &[u8], output: &mut [u8]) -> Option<usize> {
    sdk::read_file(path_text(path)?, output)
}

pub(crate) fn sys_write_file(path: &[u8], data: &[u8]) -> bool {
    path_text(path).is_some_and(|path| sdk::write_file(path, data))
}

pub(crate) fn sys_delete_file(path: &[u8]) -> bool {
    path_text(path).is_some_and(sdk::delete_file)
}

pub(crate) fn sys_make_directory(path: &[u8]) -> bool {
    path_text(path).is_some_and(sdk::make_directory)
}

pub(crate) fn sys_rename(from: &[u8], to: &[u8]) -> bool {
    match (path_text(from), path_text(to)) {
        (Some(from), Some(to)) => sdk::rename(from, to),
        _ => false,
    }
}

/// Returns 0 if no key is waiting. Callers should wait for an event then.
pub(crate) fn sys_read_char() -> u8 {
    sdk::read_char()
}

fn command_equals(command: &[u8], expected: &[u8]) -> bool {
    command.len() == expected.len()
        && command
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

fn print_date() {
    let Some(seconds) = sdk::date() else {
        sys_write_error_str("The date is not known yet\n");
        return;
    };
    let mut output = [0u8; 23];
    if let Some(length) = sdk::time::format_utc(seconds, &mut output) {
        sys_write_bytes(&output[..length]);
        sys_write_char(b'\n');
    } else {
        sys_write_error_str("The date is not known yet\n");
    }
}

/// The charge, and what the tablet draws from the battery right now.
fn print_battery() {
    let (Some(battery), Some((current, voltage))) = (sdk::battery(), sdk::battery_flow()) else {
        sys_write_error_str("No battery can be measured\n");
        return;
    };
    let cable = if battery.charging { "cable" } else { "no cable" };
    let what = if current < 0 { "Drawing" } else { "Charging with" };
    let current = current.unsigned_abs();
    let milliwatts = u64::from(current) * u64::from(voltage) / 1000;
    let mut line = Line::default();
    let _ = core::fmt::Write::write_fmt(
        &mut line,
        format_args!(
            "Battery: {} %, {cable}\n{what} {current} mA at {}.{:02} V ({}.{:02} W)\n",
            battery.percent,
            voltage / 1000,
            voltage % 1000 / 10,
            milliwatts / 1000,
            milliwatts % 1000 / 10,
        ),
    );
    sys_write_bytes(&line.text[..line.length]);
}

/// Formatted text of up to two lines.
struct Line {
    text: [u8; 128],
    length: usize,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            text: [0; 128],
            length: 0,
        }
    }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.length + text.len();
        let target = self.text.get_mut(self.length..end).ok_or(core::fmt::Error)?;
        target.copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }
}

fn command_argument<'a>(command: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if command.len() <= prefix.len() || command[..prefix.len()] != prefix[..] {
        return None;
    }
    Some(&command[prefix.len()..])
}

fn sata_command(argument: &[u8]) {
    let usage = "Usage: sata mount PORT [p1|p2|p3|p4] [--rw] | sata unmount\n";
    let result = (|| {
        let mut args = core::str::from_utf8(argument).ok()?.split_ascii_whitespace();
        match args.next()? {
            "unmount" if args.next().is_none() => Some((sdk::sata_unmount(), "SATA unmounted\n")),
            "mount" => {
                let port: u8 = args.next()?.parse().ok()?;
                if port >= 32 {
                    return None;
                }
                let mut partition = None;
                let mut writable = false;
                for arg in args {
                    match arg.as_bytes() {
                        [b'p', digit @ b'1'..=b'4'] if partition.is_none() => {
                            partition = Some(*digit - b'0');
                        }
                        b"--rw" if !writable => writable = true,
                        _ => return None,
                    }
                }
                let message = if writable {
                    "SATA mounted at /sata (read-write)\n"
                } else {
                    "SATA mounted at /sata (read-only)\n"
                };
                Some((sdk::sata_mount(port, partition, writable), message))
            }
            _ => None,
        }
    })();
    if let Some((0, message)) = result {
        sys_write_str(message);
        return;
    }
    unsafe { LAST_STATUS = 1 };
    sys_write_error_str(match result {
        None | Some((1, _)) => usage,
        Some((2, _)) => "SATA: /sata is already in use\n",
        Some((3, _)) => "SATA: drive unavailable on that AHCI port\n",
        Some((4, _)) => "SATA: no supported FAT32 volume at that selection\n",
        Some((5, _)) => "SATA: no volume mounted\n",
        Some((6, _)) => "SATA: volume detached, but flushing failed\n",
        Some(_) => "SATA: unavailable\n",
    });
}

fn list_directory(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let (argument, long) = if argument == b"-l" {
        (b"".as_slice(), true)
    } else if let Some(rest) = argument.strip_prefix(b"-l ") {
        (rest, true)
    } else {
        (argument, false)
    };
    let mut resolved = [0u8; path::PATH_CAPACITY];
    if path::resolve(&cwd[..cwd_length], argument, &mut resolved).is_none() {
        sys_write_error_str("Path too long\n");
        return;
    }
    let Some(path) = path_text(&resolved) else {
        sys_write_error_str("Could not list directory\n");
        return;
    };
    let page = file_output();
    let output = list_output();
    let mut output_length = 0usize;
    let listed = sdk::folder_entries(path, page, |name, is_directory, size, time| {
        let mut line = [0u8; 600];
        let mut line_length = 0usize;
        if long {
            let mut digits = [b' '; 20];
            let mut at = digits.len();
            let mut value = size;
            loop {
                at -= 1;
                digits[at] = b'0' + (value % 10) as u8;
                value /= 10;
                if value == 0 {
                    break;
                }
            }
            let at = at.min(digits.len() - 10);
            if !append_bytes(&mut line, &mut line_length, &digits[at..])
                || !append_bytes(&mut line, &mut line_length, b" ")
            {
                return;
            }
            if time == 0 {
                if !append_bytes(&mut line, &mut line_length, b"unknown") {
                    return;
                }
            } else {
                let mut text = [0u8; 23];
                let Some(length) = sdk::time::format_utc(time, &mut text) else {
                    return;
                };
                if !append_bytes(&mut line, &mut line_length, &text[..16.min(length)]) {
                    return;
                }
            }
            if !append_bytes(&mut line, &mut line_length, b" ") {
                return;
            }
        }
        if !append_bytes(&mut line, &mut line_length, name)
            || (is_directory && !append_bytes(&mut line, &mut line_length, b"/"))
            || !append_bytes(&mut line, &mut line_length, b"\n")
        {
            return;
        }
        if line_length > output.len() - output_length {
            sys_write_bytes(&output[..output_length]);
            output_length = 0;
        }
        let _ = append_bytes(output, &mut output_length, &line[..line_length]);
    });
    sys_write_bytes(&output[..output_length]);
    if !listed {
        sys_write_error_str("Could not list directory\n");
    }
}

fn read_file(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let _path_length = match path::resolve(&cwd[..cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_error_str("Path too long\n");
            return;
        }
    };
    let output = file_output();
    let Some(length) = sys_read_file(&resolved, output) else {
        sys_write_error_str("Could not read file\n");
        return;
    };
    sys_write_bytes(&output[..length]);
}

fn path_error(command: &[u8], path: &[u8], message: &str) {
    let _ = sdk::write_error(command);
    sys_write_error_str(": ");
    let _ = sdk::write_error(path);
    sys_write_error_str(message);
}

fn remove_files(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut arguments = argument
        .split(|byte| *byte == b' ')
        .filter(|part| !part.is_empty());
    let Some(first) = arguments.next() else {
        sys_write_error_str("Usage: rm ENTRY...\n");
        return;
    };
    for argument in core::iter::once(first).chain(arguments) {
        let mut resolved = [0u8; path::PATH_CAPACITY];
        if path::resolve(&cwd[..cwd_length], argument, &mut resolved).is_none() {
            path_error(b"rm", argument, ": path too long\n");
            continue;
        }
        if !sys_delete_file(&resolved) {
            path_error(b"rm", argument, ": could not delete entry\n");
        }
    }
}

fn make_directory(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut parts = argument.split(|byte| *byte == b' ').filter(|part| !part.is_empty());
    let (Some(path), None) = (parts.next(), parts.next()) else {
        sys_write_error_str("Usage: mkdir DIRECTORY\n");
        return;
    };
    let mut resolved = [0u8; path::PATH_CAPACITY];
    if path::resolve(&cwd[..cwd_length], path, &mut resolved).is_none() {
        path_error(b"mkdir", path, ": path too long\n");
        return;
    }
    if !sys_make_directory(&resolved) {
        path_error(b"mkdir", path, ": could not create directory\n");
    }
}

fn move_entry(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut arguments = argument
        .split(|byte| *byte == b' ')
        .filter(|part| !part.is_empty());
    let (Some(source), Some(destination), None) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        sys_write_error_str("Usage: mv FROM TO\n");
        return;
    };
    let mut source_path = [0u8; path::PATH_CAPACITY];
    if path::resolve(&cwd[..cwd_length], source, &mut source_path).is_none() {
        path_error(b"mv", source, ": path too long\n");
        return;
    }
    let mut destination_path = [0u8; path::PATH_CAPACITY];
    if path::resolve(&cwd[..cwd_length], destination, &mut destination_path).is_none() {
        path_error(b"mv", destination, ": path too long\n");
        return;
    }
    if !sys_rename(&source_path, &destination_path) {
        path_error(b"mv", source, ": could not rename entry\n");
    }
}

fn copy_file(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut arguments = argument
        .split(|byte| *byte == b' ')
        .filter(|part| !part.is_empty());
    let (Some(source), Some(destination), None) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        sys_write_error_str("Usage: cp FROM TO\n");
        return;
    };

    let mut source_path = [0u8; path::PATH_CAPACITY];
    if path::resolve(&cwd[..cwd_length], source, &mut source_path).is_none() {
        path_error(b"cp", source, ": path too long\n");
        return;
    }
    let mut destination_path = [0u8; path::PATH_CAPACITY];
    if path::resolve(&cwd[..cwd_length], destination, &mut destination_path).is_none() {
        path_error(b"cp", destination, ": path too long\n");
        return;
    }

    let source_text = path_text(&source_path);
    let destination_text = path_text(&destination_path);
    let (Some(source_text), Some(destination_text)) = (source_text, destination_text) else {
        path_error(b"cp", source, ": path too long\n");
        return;
    };
    // Creating the target would empty the source.
    if source_text.eq_ignore_ascii_case(destination_text) {
        path_error(b"cp", source, ": source and target are the same file\n");
        return;
    }
    let Some(mut input) = sdk::File::open(source_text) else {
        path_error(b"cp", source, ": could not open file\n");
        return;
    };
    let Some(mut output) = sdk::File::create(destination_text) else {
        path_error(b"cp", destination, ": could not create file\n");
        return;
    };
    let buffer = file_output();
    loop {
        let Some(length) = input.read(buffer) else {
            path_error(b"cp", source, ": could not read file\n");
            return;
        };
        if length == 0 {
            break;
        }
        if output.write(&buffer[..length]) != Some(length) {
            path_error(b"cp", destination, ": could not write file\n");
            return;
        }
    }
}

fn change_directory(argument: &[u8], cwd: &mut [u8; path::PATH_CAPACITY], cwd_length: &mut usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let path_length = match path::resolve(&cwd[..*cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_error_str("Path too long\n");
            return;
        }
    };
    if !sys_path_is_directory(&resolved) {
        sys_write_error_str("Not a directory\n");
        return;
    }
    cwd[..path_length].copy_from_slice(&resolved[..path_length]);
    cwd[path_length] = 0;
    *cwd_length = path_length;
    if let Some(path) = path_text(&resolved[..path_length]) {
        let _ = sdk::set_current_dir(path);
    }
}

fn format_decimal(mut value: u32, output: &mut [u8]) -> Option<usize> {
    let mut digits = [0u8; 10];
    let mut start = digits.len();
    if value == 0 {
        start -= 1;
        digits[start] = b'0';
    } else {
        while value != 0 {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
    }
    let length = digits.len() - start;
    if output.len() < length {
        return None;
    }
    output[..length].copy_from_slice(&digits[start..]);
    Some(length)
}

fn format_status(value: i32, output: &mut [u8]) -> Option<usize> {
    let negative = value < 0;
    let start = usize::from(negative);
    let length = format_decimal(value.unsigned_abs(), output.get_mut(start..)?)?;
    if negative {
        output[0] = b'-';
    }
    Some(length + start)
}

fn start_executable(
    command: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: &[u8],
    search_path_length: usize,
) -> Option<u32> {
    let mut parts = command.split(|byte| *byte == b' ');
    let executable = parts.next().unwrap_or(command);
    let mut arguments = [""; MAX_ARGUMENTS];
    let mut argument_count = 0usize;
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if argument_count == MAX_ARGUMENTS {
            sys_write_error_str("Too many arguments\n");
            return None;
        }
        arguments[argument_count] = path_text(part)?;
        argument_count += 1;
    }

    let mut resolved = [0u8; path::PATH_CAPACITY];
    let length = match path::resolve_executable(
        &cwd[..cwd_length],
        &search_path[..search_path_length],
        executable,
        &mut resolved,
        |candidate| sys_file_exists(candidate) == Some(true),
    ) {
        Some(length) => length,
        None => {
            sys_write_error_str("Executable not found\n");
            return None;
        }
    };
    let path = path_text(&resolved[..length])?;
    let directory = path_text(&cwd[..cwd_length])?;
    let mut environment = [0u8; path::PATH_CAPACITY + 5];
    environment[..4].copy_from_slice(b"PWD=");
    environment[4..4 + directory.len()].copy_from_slice(directory.as_bytes());
    let environment_text = core::str::from_utf8(&environment[..4 + directory.len()]).ok()?;
    let pid = sdk::run_context(path, &arguments[..argument_count], &[environment_text]);
    if pid <= 0 || pid > u32::MAX as i64 {
        const FULL: i64 = -2;
        sys_write_error_str(if pid == FULL {
            "Too many programs are running\n"
        } else {
            "Could not run executable\n"
        });
        return None;
    }
    Some(pid as u32)
}

fn run_executable(
    command: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: &[u8],
    search_path_length: usize,
) -> i32 {
    let Some(pid) = start_executable(command, cwd, cwd_length, search_path, search_path_length)
    else {
        unsafe { LAST_STATUS = 1 };
        return 1;
    };
    let ended = match sdk::wait_status(pid) {
        Ok(ended) => ended,
        Err(_) => {
            unsafe { LAST_STATUS = 1 };
            sys_write_error_str("Could not wait for process\n");
            return 1;
        }
    };
    let status = ended.status;
    unsafe { LAST_STATUS = status };
    if ended.reason == sdk::END_FAULT {
        sys_write_error_str("Program stopped by a fault\n");
    } else if ended.reason == sdk::END_KILLED {
        sys_write_error_str("Program was killed\n");
    } else if ended.reason == sdk::END_INTERRUPT {
        sys_write_str("^C\n");
    } else if status != 0 {
        let mut line = [0u8; 64];
        let prefix = b"Program ended with status ";
        line[..prefix.len()].copy_from_slice(prefix);
        let Some(length) = format_status(status, &mut line[prefix.len()..63]) else {
            return status;
        };
        line[prefix.len() + length] = b'\n';
        let _ = sdk::write_error(&line[..prefix.len() + length + 1]);
    }
    status
}

fn spawn_executable(
    command: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
    search_path: &[u8],
    search_path_length: usize,
) {
    if let Some(pid) = start_executable(command, cwd, cwd_length, search_path, search_path_length) {
        let mut line = [0u8; 16];
        line[..4].copy_from_slice(b"pid=");
        let Some(length) = format_decimal(pid, &mut line[4..15]) else {
            return;
        };
        line[4 + length] = b'\n';
        sys_write_bytes(&line[..5 + length]);
    }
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
        pid = pid
            .checked_mul(10)?
            .checked_add((byte - b'0') as u32)?;
    }
    if pid == 0 { None } else { Some(pid) }
}

fn wait_executable(argument: &[u8]) {
    let Some(pid) = parse_pid(argument) else {
        sys_write_error_str("Usage: wait <pid>\n");
        return;
    };
    match sdk::wait_status(pid) {
        Ok(ended) => {
            let mut line = [0u8; 32];
            line[..12].copy_from_slice(b"exit status=");
            let Some(length) = format_status(ended.status, &mut line[12..31]) else {
                return;
            };
            line[12 + length] = b'\n';
            sys_write_bytes(&line[..13 + length]);
        }
        Err(_) => sys_write_error_str("Could not wait for process\n"),
    }
}

fn list_processes() {
    let processes = unsafe { &mut *core::ptr::addr_of_mut!(PROCESS_BUFFER) };
    let mut after = 0;
    loop {
        let count = sdk::processes_after(after, processes);
        if count == 0 {
            break;
        }
        for process in &processes[..count] {
            let state = match process.state {
                sdk::PROCESS_READY => "ready",
                sdk::PROCESS_RUNNING => "running",
                sdk::PROCESS_BLOCKED => "waiting",
                sdk::PROCESS_EXITED => "ended",
                _ => continue,
            };
            let mut name = [0u8; sdk::PROCESS_NAME_CAPACITY];
            let length = sdk::process_name(process.id, &mut name).unwrap_or(0);
            let mut digits = [0u8; 10];
            let Some(count) = format_decimal(process.id as u32, &mut digits) else {
                continue;
            };
            sys_write_bytes(&b"      "[count.min(6)..]);
            sys_write_bytes(&digits[..count]);
            sys_write_str("  ");
            sys_write_str(state);
            sys_write_bytes(&b"          "[state.len()..]);
            sys_write_bytes(&name[..length]);
            sys_write_char(b'\n');
        }
        after = processes[count - 1].id;
        if count < PROCESS_PAGE {
            break;
        }
    }
}

fn log_output() -> &'static mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(LOG_BUFFER) as *mut u8,
            4096,
        )
    }
}

fn print_log(follow: bool) {
    let mut cursor = sdk::LogCursor::new();
    let output = log_output();
    let mut control = false;
    loop {
        let Some(length) = sdk::read_log(&mut cursor, output) else {
            sys_write_error_str("Could not read the kernel log\n");
            return;
        };
        if cursor.lost != 0 {
            sys_write_error_str("[... text lost ...]\n");
        }
        if length != 0 {
            if unsafe { LOG_TERMINAL } {
                sys_write_bytes(&output[..length]);
            } else {
                sys_write_vga(&output[..length]);
            }
            continue;
        }
        if !follow {
            return;
        }
        match sys_read_char() {
            0x1d => control = true,
            0x9d => control = false,
            0x2e if control => {
                sys_write_str("^C\n");
                return;
            }
            0x03 => {
                sys_write_str("^C\n");
                return;
            }
            0 => {
                sdk::wait_event_kind(1, sdk::EVENT_KEY);
            }
            _ => {}
        }
    }
}

fn kill_process(argument: &[u8]) {
    match parse_pid(argument) {
        None => sys_write_error_str("Usage: kill <pid>\n"),
        Some(pid) if sdk::kill(pid) == 0 => {}
        Some(_) => sys_write_error_str("Could not end the process\n"),
    }
}

fn module_number(value: u64, output: &mut [u8]) -> Option<usize> {
    format_decimal(value.min(u32::MAX as u64) as u32, output)
}

fn list_modules() {
    let mut records = [sdk::module::Record::default(); 8];
    let mut after = 0;
    loop {
        let count = sdk::module::list(after, &mut records);
        if count == 0 { break; }
        for record in &records[..count] {
            if record.name[0] == 0 { continue; }
            let length = record.name.iter().position(|byte| *byte == 0).unwrap_or(32);
            sys_write_bytes(&record.name[..length]);
            sys_write_char(b' ');
            sys_write_str(match record.state {
                0 => "off", 1 => "starting", 2 => "running", _ => "?",
            });
            sys_write_str(if record.version == 2 { " fallback" } else { " current" });
            let mut digits = [0; 16];
            let Some(pid) = module_number(record.process, &mut digits) else { continue };
            sys_write_str(" pid=");
            sys_write_bytes(&digits[..pid]);
            let Some(failures) = module_number(record.failures, &mut digits) else { continue };
            sys_write_str(" failures=");
            sys_write_bytes(&digits[..failures]);
            let Some(elapsed) = module_number(record.elapsed, &mut digits) else { continue };
            sys_write_str(" elapsed=");
            sys_write_bytes(&digits[..elapsed]);
            sys_write_char(b'\n');
        }
        after += count as u64;
        if count < records.len() { break; }
    }
}

fn module_command(argument: &[u8], cwd: &[u8]) {
    let mut words = argument.split(|byte| *byte == b' ').filter(|word| !word.is_empty());
    let mut resolved = [0; path::PATH_CAPACITY];
    let Some(operation) = words.next() else { list_modules(); return };
    let Some(name) = words.next().and_then(path_text) else {
        sys_write_error_str("Usage: module [start NAME|stop NAME|replace NAME PATH]\n");
        return;
    };
    let (operation, path) = if operation == b"start" {
        (sdk::module::START, "")
    } else if operation == b"stop" {
        (sdk::module::STOP, "")
    } else if operation == b"replace" {
        let Some(path) = words.next() else {
            sys_write_error_str("Usage: module replace NAME PATH\n");
            return;
        };
        let Some(length) = path::resolve(cwd, path, &mut resolved) else {
            sys_write_error_str("module: path too long\n");
            return;
        };
        let Some(path) = path_text(&resolved[..length]) else {
            sys_write_error_str("module: invalid path\n");
            return;
        };
        (sdk::module::REPLACE, path)
    } else {
        sys_write_error_str("Usage: module [start NAME|stop NAME|replace NAME PATH]\n");
        return;
    };
    if words.next().is_some() {
        sys_write_error_str("module: too many arguments\n");
        return;
    }
    let result = sdk::module::control(operation, name, path);
    if result == sdk::message_abi::Error::Busy as i64 {
        sys_write_error_str("module: request busy; check state (self stop/replace is not allowed)\n");
    } else if result != 0 {
        sys_write_error_str("module: request failed\n");
    }
}

fn print_kernel_set(label: &str, path: &str) {
    sys_write_str(label);
    sys_write_str(": ");
    let output = file_output();
    if let Some(length) = sdk::read_file(path, output) {
        sys_write_bytes(&output[..length]);
    } else {
        sys_write_str("missing or damaged\n");
    }
}

fn kernel_status() {
    if let Some(version) = sdk::kernel_version() {
        print_kernel_version(version);
        return;
    }
    let paths = [
        "/MantOS/kernel/current/set.yml", "/MantOS/kernel/fallback/set.yml",
        "/MantOS/kernel/next/set.yml", "/MantOS/kernel/a/set.yml",
        "/MantOS/kernel/b/set.yml", "/MantOS/kernel/c/set.yml", "/MantOS/kernel/d/set.yml",
    ];
    let (active, fallback, candidate, trial) = {
        let output = file_output();
        match sdk::read_file("/MantOS/kernel/boot.st8", output) {
            Some(512) if &output[..8] == b"MNTKST1\0" => {
                (output[9], output[10], output[11], output[8])
            }
            _ => (0, 1, 3, 0),
        }
    };
    let role = |name: &str, slot: u8| {
        let path = paths.get(slot as usize).copied().unwrap_or(paths[0]);
        print_kernel_set(name, path);
    };
    role("active", active);
    role("fallback", fallback);
    role("candidate", candidate);
    print_kernel_set("next", paths[2]);
    sys_write_str("trial state: ");
    let mut digits = [0u8; 4];
    let text = if trial == 0 { "legacy\n" } else {
        digits[0] = b'0' + trial;
        digits[1] = b'\n';
        core::str::from_utf8(&digits[..2]).unwrap_or("unknown\n")
    };
    sys_write_str(text);
}

fn sd_command(argument: &[u8], cwd: &[u8]) {
    const USAGE: &str = "Usage: sd flash FILE SERIAL CAPACITY\n";
    let mut words = argument
        .split(|byte| *byte == b' ')
        .filter(|word| !word.is_empty());
    if words.next() != Some(b"flash".as_slice()) {
        sys_write_error_str(USAGE);
        return;
    }
    let (Some(file), Some(serial), Some(sectors), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        sys_write_error_str(USAGE);
        return;
    };
    let Some(serial) = parse_number(serial).and_then(|value| u32::try_from(value).ok()) else {
        sys_write_error_str(USAGE);
        return;
    };
    let Some(sectors) = parse_number(sectors) else {
        sys_write_error_str(USAGE);
        return;
    };
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let Some(path) =
        path::resolve(cwd, file, &mut resolved).and_then(|length| path_text(&resolved[..length]))
    else {
        sys_write_error_str("sd: invalid path\n");
        return;
    };
    let mut report = sdk::SdFlashReport::empty();
    let result = sdk::sd_flash(path, serial, sectors, &mut report);
    if result != 0 {
        unsafe { LAST_STATUS = 1 };
        sys_write_error_str(match result {
            -2 => "sd: card serial or capacity confirmation does not match\n",
            -3 => "sd: source image could not be read\n",
            -4 => "sd: image is empty or not sector-aligned\n",
            -5 => "sd: image is larger than the card\n",
            -6 => "sd: source is on the target card or overlaps it\n",
            -7 => "sd: card unavailable or changed\n",
            -8 => "sd: card is busy\n",
            -9 => "sd: card write failed\n",
            -10 => "sd: card readback failed\n",
            -11 => "sd: card flush failed\n",
            -12 => "sd: verification mismatch\n",
            -13 => "sd: source changed while being written\n",
            _ => "sd: flashing failed; inspect the kernel log\n",
        });
        return;
    }
    sys_write_str("SD flash written and verified\n");
    let mut line = Line::default();
    let _ = core::fmt::Write::write_str(&mut line, "SHA-256 ");
    for byte in report.digest {
        let _ = core::fmt::Write::write_fmt(&mut line, format_args!("{byte:02x}"));
    }
    let _ = core::fmt::Write::write_char(&mut line, '\n');
    sys_write_bytes(&line.text[..line.length]);
}

const PC_KERNEL_INSTALL_SUCCESS: &str = "kernel staged for one trial at next restart\n";
const TABLET_KERNEL_INSTALL_SUCCESS: &str =
    "kernel: written to the card. It gets one trial start at the next boot from recovery.\n";

fn kernel_install_message(result: i64, arm: bool) -> Result<&'static str, &'static str> {
    if result == 0 {
        // The Raspberry Pi refuses every install, so ARM success is the tablet.
        return Ok(if arm {
            TABLET_KERNEL_INSTALL_SUCCESS
        } else {
            PC_KERNEL_INSTALL_SUCCESS
        });
    }
    Err(match result {
        -1 => "kernel: installation failed: this is no kernel\n",
        -7 => "kernel: installation failed: the card has no prepared kernel files\n",
        -5 => "kernel: installation failed: another update waits for a restart\n",
        -6 => "kernel: installation failed: this disk is only in memory\n",
        _ => "kernel: installation failed: disk error\n",
    })
}

fn print_kernel_version(version: u32) {
    let mut text = *b"running kernel: mantos-00000000\n";
    let digits = b"running kernel: mantos-".len();
    for (i, digit) in text[digits..digits + 8].iter_mut().enumerate() {
        *digit = b"0123456789abcdef"[((version >> (28 - 4 * i)) & 15) as usize];
    }
    sys_write_str(core::str::from_utf8(&text).unwrap());
}

fn kernel_command(argument: &[u8], cwd: &[u8]) {
    let mut words = argument.split(|byte| *byte == b' ').filter(|word| !word.is_empty());
    match words.next() {
        None => kernel_status(),
        Some(b"status") if words.next().is_none() => kernel_status(),
        Some(b"usb-stage") => kernel_usb_command(words, cwd, true),
        Some(b"usb-publish") => kernel_usb_command(words, cwd, false),
        Some(b"version") if words.next().is_none() => match sdk::kernel_version() {
            Some(version) => print_kernel_version(version),
            None => sys_write_error_str("kernel: running build ID is not available\n"),
        },
        Some(b"rollback") if words.next().is_none() => match sdk::kernel_rollback() {
            0 => sys_write_str("kernel: previous card kernel selected for the next boot from recovery\n"),
            -2 => sys_write_error_str("kernel: no previous card kernel\n"),
            -3 => sys_write_error_str("kernel: previous kernel could not be verified or the card failed\n"),
            -7 => sys_write_error_str("kernel: the card has no prepared kernel files\n"),
            _ => sys_write_error_str("kernel: card rollback is not supported\n"),
        },
        Some(b"install") => {
            let Some(file) = words.next() else {
                sys_write_error_str("Usage: kernel install FILE\n");
                return;
            };
            if words.next().is_some() {
                sys_write_error_str("Usage: kernel install FILE\n");
                return;
            }
            let mut resolved = [0u8; path::PATH_CAPACITY];
            let Some(length) = path::resolve(cwd, file, &mut resolved) else {
                sys_write_error_str("kernel: path too long\n");
                return;
            };
            let Some(path) = path_text(&resolved[..length]) else {
                sys_write_error_str("kernel: invalid path\n");
                return;
            };
            match kernel_install_message(sdk::kernel_install(path), cfg!(target_arch = "arm")) {
                Ok(message) => sys_write_str(message),
                Err(message) => sys_write_error_str(message),
            }
        }
        Some(b"reload") => {
            const USAGE: &str = "Usage: kernel reload FILE [SHA256]\n";
            let (Some(file), digest, None) = (words.next(), words.next(), words.next()) else {
                sys_write_error_str(USAGE);
                return;
            };
            let digest = match digest.map(parse_digest) {
                Some(None) => {
                    sys_write_error_str(USAGE);
                    return;
                }
                digest => digest.flatten(),
            };
            let mut resolved = [0u8; path::PATH_CAPACITY];
            let Some(path) = path::resolve(cwd, file, &mut resolved)
                .and_then(|length| path_text(&resolved[..length]))
            else {
                sys_write_error_str("kernel: invalid path\n");
                return;
            };
            sys_write_str("Starting the new kernel. The connection ends now.\n");
            sys_write_error_str(match sdk::kernel_reload(path, digest.as_ref()) {
                -2 => "kernel: the file has another SHA-256\n",
                -3 => "kernel: this is not a supported kernel image\n",
                _ => "kernel: the file cannot be started\n",
            });
        }
        _ => sys_write_error_str("Usage: kernel [status|version|install FILE|rollback|reload FILE [SHA256]|usb-stage|usb-publish]\n"),
    }
}

fn kernel_usb_command<'a>(mut words: impl Iterator<Item = &'a [u8]>, cwd: &[u8], stage: bool) {
    let parsed = (|| {
        let mount = core::str::from_utf8(words.next()?).ok()?;
        let source = if stage { Some(words.next()?) } else { None };
        let size = core::str::from_utf8(words.next()?).ok()?.parse::<u32>().ok()?;
        let digest = parse_digest(words.next()?)?;
        words.next().is_none().then_some((mount, source, size, digest))
    })();
    let Some((mount, source, size, digest)) = parsed else {
        sys_write_error_str(if stage {
            "Usage: kernel usb-stage TARGET FILE BYTES SHA256\n"
        } else {
            "Usage: kernel usb-publish TARGET BYTES SHA256\n"
        });
        return;
    };
    let mut path = [0; path::PATH_CAPACITY];
    let source = if let Some(file) = source {
        let Some(path) = path::resolve(cwd, file, &mut path).and_then(|n| path_text(&path[..n])) else {
            sys_write_error_str("kernel: invalid source path\n");
            return;
        };
        Some(path)
    } else { None };
    match sdk::kernel_usb(mount, source, size, &digest) {
        0 => sys_write_str(if stage {
            "USB kernel staged; boot selector unchanged. Save boot.prev offline before publishing.\n"
        } else {
            "USB kernel published for next cold boot; offline rollback uses boot.prev.\n"
        }),
        error => sys_write_error_str(match error {
            -1 => "kernel: not a supported BIOS USB boot or boot selector is invalid\n",
            -2 => "kernel: target does not uniquely match the writable BIOS boot volume and selector\n",
            -3 => "kernel: image header, length or SHA-256 mismatch\n",
            -4 => "kernel: staged manifest, previous set or recovery selector is missing or invalid\n",
            -6 => "kernel: not enough FAT32 space inside the BIOS RAM copy limit\n",
            -7 => "kernel: publication uncertain; verify or restore boot.prev offline before restart\n",
            -8 => "kernel: candidate slot is occupied; see offline recovery instructions\n",
            _ => "kernel: USB or source I/O failed before publication\n",
        }),
    }
}

/// Parses decimal or `0x` hexadecimal without overflowing.
fn parse_number(text: &[u8]) -> Option<u64> {
    let (digits, radix) = if text.starts_with(b"0x") || text.starts_with(b"0X") {
        (&text[2..], 16)
    } else {
        (text, 10)
    };
    if digits.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &byte in digits {
        let digit = char::from(byte).to_digit(radix)?;
        value = value.checked_mul(radix as u64)?.checked_add(digit as u64)?;
    }
    Some(value)
}

/// Reads 64 hexadecimal digits.
fn parse_digest(text: &[u8]) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut digest = [0; 32];
    for (byte, pair) in digest.iter_mut().zip(text.chunks(2)) {
        let high = char::from(pair[0]).to_digit(16)?;
        let low = char::from(pair[1]).to_digit(16)?;
        *byte = (high << 4 | low) as u8;
    }
    Some(digest)
}

fn set_search_path(
    argument: &[u8],
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) {
    if argument.len() >= search_path.len() {
        sys_write_error_str("PATH is too long\n");
        return;
    }
    search_path[..argument.len()].copy_from_slice(argument);
    search_path[argument.len()] = 0;
    *search_path_length = argument.len();
}

fn copy_input_buffer(buffer: &mut [u8]) -> i32 {
    let mut length = 0usize;
    loop {
        let count = sdk::read_stdin(&mut buffer[length..], true);
        if count < 0 {
            sys_write_error_str("Could not read standard input\n");
            return 1;
        }
        if count == 0 {
            if length != 0 {
                sdk::write_bytes(&buffer[..length]);
            }
            return 0;
        }
        length += count as usize;
        if length == buffer.len() {
            sdk::write_bytes(buffer);
            length = 0;
        }
    }
}

fn copy_input() -> i32 {
    const SIZE: usize = 1024 * 1024;
    let base = sdk::memory_map(SIZE);
    if base <= 0 {
        return copy_input_buffer(file_output());
    }
    let buffer = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, SIZE) };
    let status = copy_input_buffer(buffer);
    let _ = sdk::memory_unmap(base as usize, SIZE);
    status
}

fn grep_line(line: &[u8], text: &[u8]) -> bool {
    text.is_empty() || line.windows(text.len()).any(|window| {
        window.iter().zip(text).all(|(left, right)| left.eq_ignore_ascii_case(right))
    })
}

fn grep_input(text: &[u8]) -> i32 {
    let line = file_output();
    let mut length = 0usize;
    let mut input = [0u8; 2048];
    loop {
        let count = sdk::read_stdin(&mut input, true);
        if count < 0 {
            sys_write_error_str("Could not read standard input\n");
            return 1;
        }
        if count == 0 {
            if length != 0 && grep_line(&line[..length], text) {
                sdk::write_bytes(&line[..length]);
                sdk::write_char(b'\n');
            }
            return 0;
        }
        for &byte in &input[..count as usize] {
            if byte == b'\n' {
                if grep_line(&line[..length], text) {
                    sdk::write_bytes(&line[..length]);
                    sdk::write_char(b'\n');
                }
                length = 0;
            } else {
                if length == line.len() {
                    sys_write_error_str("grep: line is too long\n");
                    return 1;
                }
                line[length] = byte;
                length += 1;
            }
        }
    }
}

fn reap_pipeline(pids: &[u32; pipeline::MAX_STAGES], started: usize, kill: bool) {
    if kill {
        for &pid in &pids[..started] {
            let _ = sdk::kill(pid);
        }
    }
    for &pid in &pids[..started] {
        let _ = sdk::wait_status(pid);
    }
}

fn close_unused_pipes(
    reads: &[u32; pipeline::MAX_STAGES - 1],
    writes: &[u32; pipeline::MAX_STAGES - 1],
    read_used: &[bool; pipeline::MAX_STAGES - 1],
    write_used: &[bool; pipeline::MAX_STAGES - 1],
    count: usize,
) {
    for index in 0..count.saturating_sub(1) {
        if !read_used[index] && reads[index] != 0 {
            let _ = sdk::pipe_close(reads[index]);
        }
        if !write_used[index] && writes[index] != 0 {
            let _ = sdk::pipe_close(writes[index]);
        }
    }
}

fn pipeline_error(error: pipeline::Error) {
    let message = match error {
        pipeline::Error::MissingCommand => "msh: missing command around |\n",
        pipeline::Error::MissingPath => "msh: missing file name after redirection\n",
        pipeline::Error::TooManyStages => "msh: too many pipeline stages\n",
        pipeline::Error::UnexpectedOperator => "msh: unexpected redirection operator\n",
        pipeline::Error::MultipleRedirection => "msh: repeated input or output redirection\n",
        pipeline::Error::UnclosedQuote => "msh: unclosed quote\n",
    };
    sys_write_error_str(message);
}

fn run_pipeline(
    parsed: &pipeline::Pipeline<'_>,
    cwd: &mut [u8; path::PATH_CAPACITY],
    cwd_length: &mut usize,
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) -> i32 {
    let count = parsed.count;
    let mut reads = [0u32; pipeline::MAX_STAGES - 1];
    let mut writes = [0u32; pipeline::MAX_STAGES - 1];
    let mut read_used = [false; pipeline::MAX_STAGES - 1];
    let mut write_used = [false; pipeline::MAX_STAGES - 1];
    let mut pids = [0u32; pipeline::MAX_STAGES];
    let mut started = 0usize;
    let mut group = 0u32;
    let mut failed = false;
    for index in 0..count {
        if index + 1 < count {
            let Some((read, write)) = sdk::pipe_create() else {
                sys_write_error_str("msh: could not create pipe\n");
                failed = true;
                break;
            };
            reads[index] = read;
            writes[index] = write;
        }
        let stage = &parsed.stages[index];
        let command_buffer = unsafe { &mut STAGE_COMMANDS[index] };
        if stage.command.len() >= command_buffer.len() {
            sys_write_error_str("msh: command is too long\n");
            failed = true;
            break;
        }
        command_buffer[..stage.command.len()].copy_from_slice(stage.command);
        command_buffer[stage.command.len()] = 0;
        let Some(command) = path_text(command_buffer) else {
            failed = true;
            break;
        };
        let input_file = if let Some(path) = stage.input {
            let buffer = unsafe { &mut REDIRECT_PATHS[index * 2] };
            match path::resolve(&cwd[..*cwd_length], path, buffer) {
                Some(length) => path_text(&buffer[..length]),
                None => {
                    sys_write_error_str("msh: input path is too long\n");
                    failed = true;
                    break;
                }
            }
        } else {
            None
        };
        let output_file = if let Some(path) = stage.output {
            let buffer = unsafe { &mut REDIRECT_PATHS[index * 2 + 1] };
            match path::resolve(&cwd[..*cwd_length], path, buffer) {
                Some(length) => path_text(&buffer[..length]),
                None => {
                    sys_write_error_str("msh: output path is too long\n");
                    failed = true;
                    break;
                }
            }
        } else {
            None
        };
        let Some(cwd_text) = path_text(&cwd[..*cwd_length]) else {
            failed = true;
            break;
        };
        let Some(search_text) = path_text(&search_path[..*search_path_length]) else {
            failed = true;
            break;
        };
        let input = if index != 0 {
            sdk::Stream::Pipe(reads[index - 1])
        } else if let Some(path) = input_file {
            sdk::Stream::File(path, sdk::STREAM_FILE_INPUT)
        } else {
            sdk::Stream::Console
        };
        let output = if index + 1 < count {
            sdk::Stream::Pipe(writes[index])
        } else if let Some(path) = output_file {
            let mode = if stage.append { sdk::STREAM_FILE_APPEND } else { sdk::STREAM_FILE_OUTPUT };
            sdk::Stream::File(path, mode)
        } else {
            sdk::Stream::Console
        };
        let args = ["__msh_stage__", command, cwd_text, search_text];
        match sdk::run_stream("/bin/msh", &args, input, output, group) {
            Ok(info) => {
                if index != 0 {
                    read_used[index - 1] = true;
                }
                if index + 1 < count {
                    write_used[index] = true;
                }
                pids[started] = info.pid;
                started += 1;
                group = info.group;
            }
            Err(_) => {
                sys_write_error_str("msh: could not start pipeline stage\n");
                if index != 0 {
                    let _ = sdk::pipe_close(reads[index - 1]);
                    read_used[index - 1] = true;
                }
                if index + 1 < count {
                    let _ = sdk::pipe_close(writes[index]);
                    write_used[index] = true;
                }
                failed = true;
                break;
            }
        }
    }
    if failed || started != count {
        reap_pipeline(&pids, started, true);
        close_unused_pipes(&reads, &writes, &read_used, &write_used, count);
        return 1;
    }
    let last = started - 1;
    let ended = match sdk::wait_status(pids[last]) {
        Ok(ended) => ended,
        Err(_) => {
            reap_pipeline(&pids, started, true);
            return 1;
        }
    };
    let status = ended.status;
    // If the last program stops reading, upstream writers must not remain blocked.
    for &pid in &pids[..last] {
        let _ = sdk::kill(pid);
    }
    for &pid in &pids[..last] {
        let _ = sdk::wait_status(pid);
    }
    if ended.reason == sdk::END_INTERRUPT {
        sys_write_str("^C\n");
    }
    status
}

fn handle_command(
    command: &[u8],
    cwd: &mut [u8; path::PATH_CAPACITY],
    cwd_length: &mut usize,
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) -> bool {
    let parsed = match pipeline::parse(command) {
        Ok(parsed) => parsed,
        Err(error) => {
            pipeline_error(error);
            unsafe { LAST_STATUS = 1 };
            return false;
        }
    };
    if parsed.count == 0 {
        return false;
    }
    if !parsed.operators {
        return handle_simple_command(command, cwd, cwd_length, search_path, search_path_length);
    }
    let status = run_pipeline(&parsed, cwd, cwd_length, search_path, search_path_length);
    unsafe { LAST_STATUS = status };
    false
}

fn run_stage() -> Option<u64> {
    let mut mode = [0u8; 32];
    let length = sdk::argument(0, &mut mode)?;
    if length != 13 || &mode[..length] != b"__msh_stage__" {
        return None;
    }
    let mut command = [0u8; path::PATH_CAPACITY];
    let command_length = sdk::argument(1, &mut command)?;
    let mut cwd = [0u8; path::PATH_CAPACITY];
    let cwd_length = sdk::argument(2, &mut cwd)?;
    let mut search_path = [0u8; path::PATH_CAPACITY];
    let search_length = sdk::argument(3, &mut search_path)?;
    let mut cwd_length = cwd_length;
    let mut search_length = search_length;
    let exit = handle_simple_command(
        &command[..command_length],
        &mut cwd,
        &mut cwd_length,
        &mut search_path,
        &mut search_length,
    );
    Some(if exit { 0 } else { unsafe { LAST_STATUS as u64 } })
}

fn handle_simple_command(
    command: &[u8],
    cwd: &mut [u8; path::PATH_CAPACITY],
    cwd_length: &mut usize,
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) -> bool {
    unsafe { LAST_STATUS = 0 };
    if command.is_empty() {
        return false;
    }
    if command_equals(command, b"exit") {
        return true;
    }
    if command_equals(command, b"help") {
        sys_write_str("Commands: help, exit, date, battery, ip, ls [path], cat <path>, rm ENTRY..., mkdir DIRECTORY, mv FROM TO, cp FROM TO, edit [file], nano [file], cd [path], pwd, path [dirs], layout, log [-f], restart, [executable], spawn <executable>, wait <pid>, ps, kill <pid>, module [start NAME|stop NAME|replace NAME PATH], kernel [status|version|install FILE|rollback|reload FILE [SHA256]], settings [list [START]|info NAME|get NAME|set NAME VALUE...|reset NAME...]\n");
        sys_write_str("PC storage: sata mount PORT [PARTITION] [--rw], sata unmount\n");
        sys_write_str("Tablet SD: sd flash FILE SERIAL CAPACITY (serial decimal/0x hex, capacity sectors)\n");
        return false;
    }
    if command_equals(command, b"sd") || command.starts_with(b"sd ") {
        sd_command(command.get(3..).unwrap_or_default(), &cwd[..*cwd_length]);
        return false;
    }
    if command_equals(command, b"sata") || command.starts_with(b"sata ") {
        sata_command(command.get(5..).unwrap_or_default());
        return false;
    }
    if command_equals(command, b"ip") {
        let mut line = Line::default();
        let ipv4 = core::net::Ipv4Addr::from(sdk::network_info().ip);
        let _ = core::fmt::Write::write_fmt(&mut line, format_args!("IPv4: {ipv4}\n"));
        if let Some(ip) = sdk::address6().filter(|ip| !ip.is_unspecified()) {
            let _ = core::fmt::Write::write_fmt(&mut line, format_args!("IPv6: {ip}/64\n"));
        } else {
            let _ = core::fmt::Write::write_str(&mut line, "IPv6: unavailable\n");
        }
        sys_write_bytes(&line.text[..line.length]);
        return false;
    }
    if command_equals(command, b"battery") {
        print_battery();
        return false;
    }
    if command_equals(command, b"date") {
        print_date();
        return false;
    }
    if command_equals(command, b"restart") {
        sdk::restart();
    }
    if command_equals(command, b"log") {
        print_log(false);
        return false;
    }
    if command_equals(command, b"log -f") {
        print_log(true);
        return false;
    }
    if command_equals(command, b"edit") || command_equals(command, b"nano") {
        editor::run(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"edit ") {
        editor::run(argument, cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"nano ") {
        editor::run(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"layout") {
        if let Some(layout) = sdk::reload_layout() {
            if layout == 1 {
                sys_write_str("Keyboard layout: German\n");
            } else {
                sys_write_str("Keyboard layout: English\n");
            }
        } else {
            sys_write_error_str("Could not reload keyboard layout\n");
        }
        return false;
    }
    if command_equals(command, b"pwd") {
        let mut output = [0u8; path::PATH_CAPACITY + 1];
        output[..*cwd_length].copy_from_slice(&cwd[..*cwd_length]);
        output[*cwd_length] = b'\n';
        sys_write_bytes(&output[..*cwd_length + 1]);
        return false;
    }
    if command_equals(command, b"path") || command_equals(command, b"PATH") {
        let mut output = [0u8; path::PATH_CAPACITY + 1];
        output[..*search_path_length].copy_from_slice(&search_path[..*search_path_length]);
        output[*search_path_length] = b'\n';
        sys_write_bytes(&output[..*search_path_length + 1]);
        return false;
    }
    if command_equals(command, b"path ")
        || command_equals(command, b"PATH ")
        || command_equals(command, b"path=")
        || command_equals(command, b"PATH=")
    {
        set_search_path(b"", search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"path ") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"PATH ") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"PATH=") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"path=") {
        set_search_path(argument, search_path, search_path_length);
        return false;
    }
    if command_equals(command, b"ls") {
        list_directory(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"ls ") {
        list_directory(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"cd") {
        change_directory(b"/", cwd, cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"cd ") {
        change_directory(argument, cwd, cwd_length);
        return false;
    }
    if command_equals(command, b"cat") {
        unsafe { LAST_STATUS = copy_input() };
        return false;
    }
    if let Some(argument) = command_argument(command, b"cat ") {
        read_file(argument, cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"grep ") {
        if argument.is_empty() {
            sys_write_error_str("Usage: grep TEXT\n");
            unsafe { LAST_STATUS = 1 };
        } else {
            unsafe { LAST_STATUS = grep_input(argument) };
        }
        return false;
    }
    if command_equals(command, b"rm") {
        remove_files(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"rm ") {
        remove_files(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"mkdir") {
        make_directory(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"mkdir ") {
        make_directory(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"mv") {
        move_entry(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"mv ") {
        move_entry(argument, cwd, *cwd_length);
        return false;
    }
    if command_equals(command, b"cp") {
        copy_file(b"", cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"cp ") {
        copy_file(argument, cwd, *cwd_length);
        return false;
    }
    if let Some(argument) = command_argument(command, b"spawn ") {
        spawn_executable(
            argument,
            cwd,
            *cwd_length,
            search_path,
            *search_path_length,
        );
        return false;
    }
    if let Some(argument) = command_argument(command, b"wait ") {
        wait_executable(argument);
        return false;
    }
    if command_equals(command, b"ps") {
        list_processes();
        return false;
    }
    if command_equals(command, b"kernel") {
        kernel_command(b"", cwd);
        return false;
    }
    if let Some(argument) = command_argument(command, b"kernel ") {
        kernel_command(argument, &cwd[..*cwd_length]);
        return false;
    }
    if command_equals(command, b"settings") {
        unsafe { LAST_STATUS = settings::run(b"") };
        return false;
    }
    if let Some(argument) = command_argument(command, b"settings ") {
        unsafe { LAST_STATUS = settings::run(argument) };
        return false;
    }
    if command_equals(command, b"module") {
        list_modules();
        return false;
    }
    if let Some(argument) = command_argument(command, b"module ") {
        module_command(argument, &cwd[..*cwd_length]);
        return false;
    }
    if let Some(argument) = command_argument(command, b"kill ") {
        kill_process(argument);
        return false;
    }
    run_executable(
        command,
        cwd,
        *cwd_length,
        search_path,
        *search_path_length,
    );
    false
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    if let Some(status) = run_stage() {
        return status;
    }
    if !initialize_terminal() {
        return 0;
    }
    let mut line = [0u8; path::MAX_PATH];
    let mut length = 0usize;
    let mut cwd = [0u8; path::PATH_CAPACITY];
    cwd[0] = b'/';
    let mut cwd_length = 1usize;
    let mut search_path = [0u8; path::PATH_CAPACITY];
    search_path[..DEFAULT_SEARCH_PATH.len()].copy_from_slice(DEFAULT_SEARCH_PATH);
    let mut search_path_length = DEFAULT_SEARCH_PATH.len();
    let mut shift = false;
    let mut control = false;
    sys_write_str("msh> ");
    if let Some(first) = sdk::argument(1, &mut line) {
        sys_write_bytes(&line[..first]);
        sys_write_char(b'\n');
        if handle_command(
            &line[..first],
            &mut cwd,
            &mut cwd_length,
            &mut search_path,
            &mut search_path_length,
        ) {
            return 0;
        }
        sys_write_str("msh> ");
    }

    loop {
        let scancode = sys_read_char();
        if scancode == 0 {
            sdk::wait_event_kind(u32::MAX, sdk::EVENT_KEY);
            continue;
        }

        match scancode {
            0x2a | 0x36 => shift = true,
            0xaa | 0xb6 => shift = false,
            0x1d => control = true,
            0x9d => control = false,
            0x2e if control => {
                sys_write_str("^C\nmsh> ");
                length = 0;
            }
            _ if control => {}
            0x1c => {
                sys_write_char(b'\n');
                if handle_command(
                    &line[..length],
                    &mut cwd,
                    &mut cwd_length,
                    &mut search_path,
                    &mut search_path_length,
                ) {
                    return 0;
                }
                length = 0;
                shift = false;
                sys_write_str("msh> ");
            }
            0x0e => {
                if length > 0 {
                    remove_last_character(&line, &mut length);
                    sys_write_char(0x08);
                }
            }
            _ => {
                if let Some(character) = sys_translate(scancode, shift) {
                    if append_character(&mut line, &mut length, character) {
                        sys_write_unicode(character);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{kernel_install_message, path_text};

    #[test]
    fn kernel_install_uses_the_target_success_confirmation() {
        assert_eq!(
            kernel_install_message(0, false),
            Ok("kernel staged for one trial at next restart\n")
        );
        assert_eq!(kernel_install_message(0, true), Ok(
            "kernel: written to the card. It gets one trial start at the next boot from recovery.\n"
        ));
        assert_eq!(
            kernel_install_message(1, true),
            Err("kernel: installation failed: disk error\n")
        );
    }

    #[test]
    fn kernel_install_preserves_error_messages() {
        for result in [-1, -3, -5, -6, -7, 2] {
            assert!(kernel_install_message(result, false).is_err());
            assert!(kernel_install_message(result, true).is_err());
        }
        assert_eq!(
            kernel_install_message(-7, true),
            Err("kernel: installation failed: the card has no prepared kernel files\n")
        );
    }

    #[test]
    fn path_text_stops_at_the_terminator_and_rejects_invalid_utf8() {
        assert_eq!(path_text(b"/bin/msh\0stale"), Some("/bin/msh"));
        assert_eq!(path_text(b"/bin"), Some("/bin"));
        assert_eq!(path_text(b"/\xff\0"), None);
    }
}
