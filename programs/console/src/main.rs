//! A full-screen terminal for msh, made for the Pi's 240x240 display.
#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(test)]
extern crate std;

use mantos_sdk as sdk;

mod keys;
mod view;

use keys::{Action, Keys, SendResult};
use sdk::terminal_screen::{TerminalScreen, Text, LINES, MAX_COLUMNS, MAX_ROWS};
use view::{Cells, View, BATCH, EMPTY_COMMAND};

const READ_CAPACITY: usize = 1024;
/// The terminal holds 8192 bytes; drain that much before one picture.
const OUTPUT_LIMIT: usize = 8192;
const RESTART_DELAY: u64 = 100;
const WAIT_TICKS: u32 = 10;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("console panic\n");
    sdk::exit(1)
}

// Large buffers start at zero and therefore take no space in the executable.
static mut TEXT: Text = [[0; MAX_COLUMNS]; LINES];
static mut CELLS: Cells = [[view::Cell::EMPTY; MAX_COLUMNS]; MAX_ROWS];
static mut COMMANDS: [sdk::DrawCommand; BATCH] = [EMPTY_COMMAND; BATCH];
static mut INPUT: [u8; READ_CAPACITY] = [0; READ_CAPACITY];
static mut KEYS: Keys = Keys::new();

fn text() -> &'static mut Text {
    unsafe { &mut *core::ptr::addr_of_mut!(TEXT) }
}

fn cells() -> &'static mut Cells {
    unsafe { &mut *core::ptr::addr_of_mut!(CELLS) }
}

fn commands() -> &'static mut [sdk::DrawCommand; BATCH] {
    unsafe { &mut *core::ptr::addr_of_mut!(COMMANDS) }
}

fn input() -> &'static mut [u8; READ_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(INPUT) }
}

fn keys() -> &'static mut Keys {
    unsafe { &mut *core::ptr::addr_of_mut!(KEYS) }
}

fn shell_ended(pid: u32) -> bool {
    sdk::find_process(u64::from(pid)).is_none_or(|process| {
        !matches!(
            process.state,
            sdk::PROCESS_READY | sdk::PROCESS_RUNNING | sdk::PROCESS_BLOCKED
        )
    })
}

struct Shell {
    terminal: u64,
    pid: u32,
}

impl Shell {
    fn start() -> Option<Self> {
        let terminal = sdk::terminal_create();
        if terminal <= 0 {
            return None;
        }
        let name = match terminal {
            1 => "1",
            2 => "2",
            3 => "3",
            _ => "4",
        };
        let pid = sdk::run_with_args("/bin/msh", &[name]);
        if pid <= 0 {
            let _ = sdk::terminal_close(terminal as u64);
            return None;
        }
        Some(Self {
            terminal: terminal as u64,
            pid: pid as u32,
        })
    }

    fn stop(self) {
        let _ = sdk::kill(self.pid);
        let _ = sdk::wait(self.pid);
        let _ = sdk::terminal_close(self.terminal);
    }
}

/// Reads a bounded amount, then returns so keys and drawing are not starved.
fn read_output(shell: &Shell, screen: &mut TerminalScreen) -> usize {
    let mut total = 0;
    while total < OUTPUT_LIMIT {
        let length = sdk::terminal_recv(shell.terminal, input());
        if length <= 0 {
            break;
        }
        let length = (length as usize).min(READ_CAPACITY);
        screen.write(&input()[..length]);
        total += length;
    }
    total
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum InputResult {
    Idle,
    Active,
    Blocked,
    Failed,
}

/// Sends queued bytes before reading more, so a full terminal stops input.
fn read_keys(shell: &Shell, keys: &mut Keys, screen: &mut TerminalScreen) -> InputResult {
    let mut result = InputResult::Idle;
    loop {
        match keys.action() {
            Action::Empty | Action::NeedMore => {
                let scancode = sdk::read_char();
                if scancode == 0 {
                    break;
                }
                if !keys.push(scancode) {
                    return InputResult::Blocked;
                }
            }
            Action::PageUp => {
                keys.consume(2);
                screen.scroll((screen.visible_rows().max(2) - 1) as isize);
                result = InputResult::Active;
            }
            Action::PageDown => {
                keys.consume(2);
                screen.scroll(-((screen.visible_rows().max(2) - 1) as isize));
                result = InputResult::Active;
            }
            Action::PageUpRelease | Action::PageDownRelease => {
                keys.consume(2);
            }
            Action::Key(_) => {
                screen.scroll_to_end();
                match keys.send_one(|byte| sdk::terminal_send(shell.terminal, byte)) {
                    SendResult::Sent => result = InputResult::Active,
                    SendResult::Full => return InputResult::Blocked,
                    SendResult::Failed => return InputResult::Failed,
                }
            }
        }
    }
    result
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut info = sdk::GraphicsInfo::EMPTY;
    if !sdk::graphics_info(&mut info) || info.width < 240 || info.height < 240 {
        sdk::write_str("console: graphics are not available at 240x240 or larger\n");
        return 1;
    }
    let columns = (info.width / 8) as usize;
    let rows = (info.height / 16) as usize;
    if columns == 0 || rows == 0 || columns > MAX_COLUMNS || rows > MAX_ROWS {
        sdk::write_str("console: display is too large for the fixed screen buffer\n");
        return 1;
    }

    let mut screen = TerminalScreen::new(text());
    screen.resize(columns, rows);
    let mut view = View::new(info, cells(), commands());
    let mut shell = match Shell::start() {
        Some(shell) => Some(shell),
        None => {
            sdk::write_str("console: could not start /bin/msh\n");
            return 1;
        }
    };
    let keys = keys();
    if let Some(shell) = &shell {
        let _ = sdk::terminal_resize(shell.terminal, columns, rows);
    }
    let mut restart_at = None;

    loop {
        let mut input_result = InputResult::Idle;
        if let Some(current) = &shell {
            let _ = read_output(current, &mut screen);
            input_result = read_keys(current, keys, &mut screen);
            if input_result == InputResult::Failed {
                sdk::write_str("console: terminal input failed\n");
                return 1;
            }
            if shell_ended(current.pid) {
                read_output(current, &mut screen);
                // The shell has ended; its terminal and children are closed now.
                let ended = shell.take().unwrap();
                ended.stop();
                keys.clear();
                screen.scroll_to_end();
                screen.write(b"\nShell ended. Starting a new one...\n");
                restart_at = Some(sdk::ticks() + RESTART_DELAY);
            }
        }

        if shell.is_none() && restart_at.is_some_and(|time| sdk::ticks() >= time) {
            // The message was visible during the delay; start with a clean screen.
            screen.clear();
            shell = match Shell::start() {
                Some(shell) => Some(shell),
                None => {
                    sdk::write_str("console: could not restart /bin/msh\n");
                    return 1;
                }
            };
            let current = shell.as_ref().unwrap();
            let _ = sdk::terminal_resize(current.terminal, columns, rows);
            restart_at = None;
        }

        if !view.draw(&mut screen) {
            sdk::write_str("console: could not draw\n");
            return 1;
        }
        if view.changed() && !sdk::graphics_present() {
            sdk::write_str("console: the display does not answer\n");
            return 1;
        }
        if input_result == InputResult::Blocked
            || restart_at.is_some()
            || (!view.changed() && input_result == InputResult::Idle)
        {
            sdk::wait_event_kind(WAIT_TICKS, sdk::EVENT_KEY | sdk::EVENT_PROCESS);
        }
    }
}
