#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

extern crate alloc;

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

mod app;
mod model;

use app::{Action, App, MAX_CANVAS_COMMANDS};
use mantos_gui::{FrameWriter, InputDecoder, LARGE_FRAME_SIZE};
use mantos_sdk as sdk;
use model::{Termination, PROCESS_PAGE};

const IO_CHUNK: usize = 2048;
const POLL_INTERVAL_TICKS: u64 = 50;

static mut CANVAS: mantos_gui::Canvas<MAX_CANVAS_COMMANDS> = mantos_gui::Canvas::with_capacity();
static mut FRAME: [u8; LARGE_FRAME_SIZE] = [0; LARGE_FRAME_SIZE];
static mut PROCESS_BUFFER: [sdk::ProcessInfo; PROCESS_PAGE] =
    [sdk::ProcessInfo::EMPTY; PROCESS_PAGE];

fn parse_desktop_pid(argument: &[u8]) -> Option<u32> {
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
    (pid != 0).then_some(pid)
}

fn refresh(app: &mut App) {
    app.snapshot.system = sdk::system_info();
    app.snapshot.clear_rows();
    app.snapshot.allocation_failed = false;
    let page = unsafe { &mut *core::ptr::addr_of_mut!(PROCESS_BUFFER) };
    let mut after = 0;
    loop {
        let count = sdk::processes_after(after, page);
        if count == 0 {
            break;
        }
        if count > page.len() {
            app.set_message("Process list returned too many entries");
            break;
        }
        for process in &page[..count] {
            if !matches!(
                process.state,
                sdk::PROCESS_READY | sdk::PROCESS_RUNNING | sdk::PROCESS_BLOCKED
            ) {
                continue;
            }
            let mut name = [0; sdk::PROCESS_NAME_CAPACITY];
            let length = sdk::process_name(process.id, &mut name).unwrap_or(0);
            app.snapshot.push(*process, &name[..length]);
        }
        if app.snapshot.allocation_failed || count < page.len() {
            break;
        }
        after = page[count - 1].id;
    }
    app.after_refresh();
}

fn perform_termination(app: &mut App, target: Termination) {
    let Ok(pid) = u32::try_from(target.pid) else {
        app.set_message("Process PID is invalid");
        return;
    };
    let Some(process) = sdk::find_process(target.pid) else {
        app.set_message("Process already ended");
        refresh(app);
        return;
    };
    if !matches!(
        process.state,
        sdk::PROCESS_READY | sdk::PROCESS_RUNNING | sdk::PROCESS_BLOCKED
    ) {
        app.set_message("Process already ended");
        refresh(app);
        return;
    }
    let mut name = [0; sdk::PROCESS_NAME_CAPACITY];
    let Some(length) = sdk::process_name(target.pid, &mut name) else {
        app.set_message("Process name is unavailable");
        refresh(app);
        return;
    };
    if !app::termination_allowed(&target, &name[..length], app.self_pid, app.desktop_pid) {
        app.set_message("Process changed or is protected");
        refresh(app);
        return;
    }
    match sdk::kill(pid) {
        0 => app.set_message("Termination requested"),
        -5 => app.set_message("Process is busy or protected"),
        _ => app.set_message("Process ended or termination failed"),
    }
    refresh(app);
}

fn initialize_terminal() -> Option<u64> {
    if sdk::argument_count() < 1 {
        return None;
    }
    let mut buffer = [0u8; 32];
    match sdk::argument(0, &mut buffer).map(|length| &buffer[..length]) {
        Some([digit @ b'1'..=b'4']) => {
            let id = u64::from(digit - b'0');
            (sdk::terminal_bind(id) == 0).then_some(id)
        }
        _ => None,
    }
}

fn desktop_pid() -> Option<u32> {
    match sdk::argument_count() {
        1 => Some(0),
        2 => {
            let mut buffer = [0u8; 10];
            let length = sdk::argument(1, &mut buffer)?;
            parse_desktop_pid(&buffer[..length])
        }
        _ => None,
    }
}

fn send_frame(id: u64, bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        let count = rest.len().min(IO_CHUNK);
        let written = sdk::terminal_write(id, &rest[..count]);
        if written > 0 {
            rest = &rest[written as usize..];
        } else if written < 0 {
            return false;
        } else {
            sdk::wait_event(1);
        }
    }
    true
}

fn run(id: u64, self_pid: u32, desktop_pid: u32) -> ! {
    let mut app = App::new(self_pid, desktop_pid);
    let mut decoder = InputDecoder::new();
    let mut dirty = true;
    let mut next_poll = 0;
    loop {
        let mut input = [0u8; 128];
        let count = sdk::terminal_read(id, &mut input);
        if count < 0 {
            sdk::exit(1);
        }
        for &byte in &input[..count as usize] {
            if let Some(event) = decoder.push(byte) {
                if let Some(action) = app.handle(event) {
                    match action {
                        Action::Refresh => refresh(&mut app),
                        Action::Terminate(target) => perform_termination(&mut app, target),
                    }
                    dirty = true;
                } else if app.dirty {
                    dirty = true;
                }
            }
        }
        let now = sdk::ticks();
        if now.wrapping_sub(next_poll) < (1u64 << 63) {
            refresh(&mut app);
            next_poll = now.wrapping_add(POLL_INTERVAL_TICKS);
            dirty = true;
        }
        if dirty || app.dirty {
            let canvas = unsafe { &mut *core::ptr::addr_of_mut!(CANVAS) };
            let frame = unsafe { &mut *core::ptr::addr_of_mut!(FRAME) };
            if !app.draw(canvas) {
                sdk::exit(1);
            }
            let mut writer = FrameWriter::new(frame);
            if !writer.canvas(canvas) {
                sdk::exit(1);
            }
            let Some(length) = writer.finish() else {
                sdk::exit(1);
            };
            if !send_frame(id, &frame[..length]) {
                sdk::exit(1);
            }
            dirty = false;
            app.dirty = false;
        }
        let remaining = next_poll.wrapping_sub(sdk::ticks());
        let timeout = if remaining == 0 || remaining >= POLL_INTERVAL_TICKS {
            POLL_INTERVAL_TICKS as u32
        } else {
            remaining as u32
        };
        sdk::wait_event(timeout.max(1));
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let Some(desktop_pid) = desktop_pid() else {
        return 1;
    };
    let Some(id) = initialize_terminal() else {
        return 1;
    };
    run(id, sdk::getpid(), desktop_pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_pid_argument_is_strict_and_checked_for_overflow() {
        assert_eq!(parse_desktop_pid(b"1"), Some(1));
        assert_eq!(parse_desktop_pid(b"4294967295"), Some(u32::MAX));
        for invalid in [
            b"".as_slice(),
            b"0",
            b"12x",
            b"-1",
            b"4294967296",
            b"00000000000",
        ] {
            assert_eq!(parse_desktop_pid(invalid), None);
        }
    }
}
