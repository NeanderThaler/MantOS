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

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("msh panic\n");
    sdk::exit(1)
}

const MAX_ARGUMENTS: usize = 4;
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
        sys_write_str("The date is not known yet\n");
        return;
    };
    let mut output = [0u8; 23];
    if let Some(length) = sdk::time::format_utc(seconds, &mut output) {
        sys_write_bytes(&output[..length]);
        sys_write_char(b'\n');
    } else {
        sys_write_str("The date is not known yet\n");
    }
}

fn command_argument<'a>(command: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if command.len() <= prefix.len() || command[..prefix.len()] != prefix[..] {
        return None;
    }
    Some(&command[prefix.len()..])
}

fn list_directory(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let _path_length = match path::resolve(&cwd[..cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_str("Path too long\n");
            return;
        }
    };
    let output = list_output();
    let Some(length) = path_text(&resolved).and_then(|path| sdk::list_directory(path, output))
    else {
        sys_write_str("Could not list directory\n");
        return;
    };
    sys_write_bytes(&output[..length]);
}

fn read_file(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let _path_length = match path::resolve(&cwd[..cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_str("Path too long\n");
            return;
        }
    };
    let output = file_output();
    let Some(length) = sys_read_file(&resolved, output) else {
        sys_write_str("Could not read file\n");
        return;
    };
    sys_write_bytes(&output[..length]);
}

fn path_error(command: &[u8], path: &[u8], message: &str) {
    sys_write_bytes(command);
    sys_write_str(": ");
    sys_write_bytes(path);
    sys_write_str(message);
}

fn remove_files(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut arguments = argument
        .split(|byte| *byte == b' ')
        .filter(|part| !part.is_empty());
    let Some(first) = arguments.next() else {
        sys_write_str("Usage: rm FILE...\n");
        return;
    };
    for argument in core::iter::once(first).chain(arguments) {
        let mut resolved = [0u8; path::PATH_CAPACITY];
        if path::resolve(&cwd[..cwd_length], argument, &mut resolved).is_none() {
            path_error(b"rm", argument, ": path too long\n");
            continue;
        }
        if !sys_delete_file(&resolved) {
            path_error(b"rm", argument, ": could not delete file\n");
        }
    }
}

fn make_directory(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut parts = argument.split(|byte| *byte == b' ').filter(|part| !part.is_empty());
    let (Some(path), None) = (parts.next(), parts.next()) else {
        sys_write_str("Usage: mkdir DIRECTORY\n");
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

fn copy_file(argument: &[u8], cwd: &[u8; path::PATH_CAPACITY], cwd_length: usize) {
    let mut arguments = argument
        .split(|byte| *byte == b' ')
        .filter(|part| !part.is_empty());
    let (Some(source), Some(destination), None) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        sys_write_str("Usage: cp FROM TO\n");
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

    let output = file_output();
    let Some(length) = sys_read_file(&source_path, output) else {
        path_error(b"cp", source, ": could not read file\n");
        return;
    };
    if !sys_write_file(&destination_path, &output[..length]) {
        path_error(b"cp", destination, ": could not write file\n");
    }
}

fn change_directory(argument: &[u8], cwd: &mut [u8; path::PATH_CAPACITY], cwd_length: &mut usize) {
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let path_length = match path::resolve(&cwd[..*cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => {
            sys_write_str("Path too long\n");
            return;
        }
    };
    if !sys_path_is_directory(&resolved) {
        sys_write_str("Not a directory\n");
        return;
    }
    cwd[..path_length].copy_from_slice(&resolved[..path_length]);
    cwd[path_length] = 0;
    *cwd_length = path_length;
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
            sys_write_str("Too many arguments\n");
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
            sys_write_str("Executable not found\n");
            return None;
        }
    };
    let path = path_text(&resolved[..length])?;
    let pid = if argument_count == 0 {
        sdk::run(path)
    } else {
        sdk::run_with_args(path, &arguments[..argument_count])
    };
    if pid <= 0 || pid > u32::MAX as i64 {
        const FULL: i64 = -2;
        sys_write_str(if pid == FULL {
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
) {
    let Some(pid) = start_executable(command, cwd, cwd_length, search_path, search_path_length)
    else {
        return;
    };
    let status = sdk::wait(pid);
    if status < 0 {
        sys_write_str("Could not wait for executable\n");
    } else if status == sdk::EXIT_INTERRUPT {
        sys_write_str("^C\n");
    } else if status != 0 {
        sys_write_str("Executable exited with an error\n");
    }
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
        sys_write_str("Usage: wait <pid>\n");
        return;
    };
    let status = sdk::wait(pid);
    if status < 0 {
        sys_write_str("Could not wait for process\n");
    } else {
        let mut line = [0u8; 32];
        line[..12].copy_from_slice(b"exit status=");
        let Some(length) = format_decimal(status as u32, &mut line[12..31]) else {
            return;
        };
        line[12 + length] = b'\n';
        sys_write_bytes(&line[..13 + length]);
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
            sys_write_str("Could not read the kernel log\n");
            return;
        };
        if cursor.lost != 0 {
            sys_write_str("[... text lost ...]\n");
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
                sdk::wait_event(1);
            }
            _ => {}
        }
    }
}

fn kill_process(argument: &[u8]) {
    match parse_pid(argument) {
        None => sys_write_str("Usage: kill <pid>\n"),
        Some(pid) if sdk::kill(pid) == 0 => {}
        Some(_) => sys_write_str("Could not end the process\n"),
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
        sys_write_str("Usage: module [start NAME|stop NAME|replace NAME PATH]\n");
        return;
    };
    let (operation, path) = if operation == b"start" {
        (sdk::module::START, "")
    } else if operation == b"stop" {
        (sdk::module::STOP, "")
    } else if operation == b"replace" {
        let Some(path) = words.next() else {
            sys_write_str("Usage: module replace NAME PATH\n");
            return;
        };
        let Some(length) = path::resolve(cwd, path, &mut resolved) else {
            sys_write_str("module: path too long\n");
            return;
        };
        let Some(path) = path_text(&resolved[..length]) else {
            sys_write_str("module: invalid path\n");
            return;
        };
        (sdk::module::REPLACE, path)
    } else {
        sys_write_str("Usage: module [start NAME|stop NAME|replace NAME PATH]\n");
        return;
    };
    if words.next().is_some() {
        sys_write_str("module: too many arguments\n");
        return;
    }
    let result = sdk::module::control(operation, name, path);
    if result == sdk::message_abi::Error::Busy as i64 {
        sys_write_str("module: request busy; check state (self stop/replace is not allowed)\n");
    } else if result != 0 {
        sys_write_str("module: request failed\n");
    }
}

fn set_search_path(
    argument: &[u8],
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) {
    if argument.len() >= search_path.len() {
        sys_write_str("PATH is too long\n");
        return;
    }
    search_path[..argument.len()].copy_from_slice(argument);
    search_path[argument.len()] = 0;
    *search_path_length = argument.len();
}

fn handle_command(
    command: &[u8],
    cwd: &mut [u8; path::PATH_CAPACITY],
    cwd_length: &mut usize,
    search_path: &mut [u8; path::PATH_CAPACITY],
    search_path_length: &mut usize,
) -> bool {
    if command.is_empty() {
        return false;
    }
    if command_equals(command, b"exit") {
        return true;
    }
    if command_equals(command, b"help") {
        sys_write_str("Commands: help, exit, date, ls [path], cat <path>, rm FILE..., mkdir DIRECTORY, cp FROM TO, edit [file], nano [file], cd [path], pwd, path [dirs], layout, log [-f], restart, [executable], spawn <executable>, wait <pid>, ps, kill <pid>, module [start NAME|stop NAME|replace NAME PATH]\n");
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
            sys_write_str("Could not reload keyboard layout\n");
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
    if let Some(argument) = command_argument(command, b"cat ") {
        read_file(argument, cwd, *cwd_length);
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
            sdk::wait_event(u32::MAX);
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
    use super::path_text;

    #[test]
    fn path_text_stops_at_the_terminator_and_rejects_invalid_utf8() {
        assert_eq!(path_text(b"/bin/msh\0stale"), Some("/bin/msh"));
        assert_eq!(path_text(b"/bin"), Some("/bin"));
        assert_eq!(path_text(b"/\xff\0"), None);
    }
}
