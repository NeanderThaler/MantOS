//! The tablet as a serial port on its micro-USB connector: the log of the RAM
//! console goes to the PC, and what the PC types goes to a shell of its own in a
//! terminal. A thread of the kernel does both and polls the controller, so
//! nothing else depends on USB. `tools/trials/tablet/usb_console.py` is the PC side.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use mantos_core::keyboard_layout;
use mantos_core::runtime::{self, Target};
use mantos_core::terminal::Terminals;

use super::ram_console::{self, Reader};
use super::usb_cdc::Cdc;
use super::usb_dwc3::Dwc3;
use super::charger::Charger;
use super::usb_power::{self, micros};
use crate::console::Console;
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::platform::window_address;
use crate::process::Pi;
use crate::sched;

/// Turns the bytes of the PC into the scancodes that a shell reads, as for telnet.
#[path = "../../../../../programs/telnetd/src/keys.rs"]
mod keys;

use keys::{Decoder, Event, Key, Keymap, Scancodes};

/// Owner of the shell's terminal. No process gets this ID, so the end of no
/// process closes the terminal; IDs of kernel threads and processes overlap.
const OWNER: u32 = u32::MAX;
const SHELL_NAMES: [&str; 4] = ["1", "2", "3", "4"];
const FLUSH_MICROS: u32 = 2_000_000;

struct Shell {
    terminal: u64,
    process: u32,
}

struct Port {
    usb: Dwc3,
    cdc: Cdc,
    log: Reader,
    open: bool,
    shell: Option<Shell>,
    /// Do not start a shell before this time.
    retry_at: u32,
    input: [u8; 512],
    input_start: usize,
    input_end: usize,
    decoder: Decoder,
    /// Scancodes which did not fit into the terminal yet.
    keys: Option<(Scancodes, usize)>,
    packets: u32,
}

static mut PORT: Option<Port> = None;
/// Set while the port is used, so that a crash inside does not use it again.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Runs `action` with interrupts disabled, so that no other thread runs meanwhile.
fn with_port<R>(action: impl FnOnce(&mut Port) -> R) -> Option<R> {
    let status = interrupt_save();
    let mut result = None;
    if !BUSY.swap(true, Relaxed) {
        // SAFETY: `BUSY` keeps this the only reference.
        result = unsafe { (*addr_of_mut!(PORT)).as_mut() }.map(action);
        BUSY.store(false, Relaxed);
    }
    interrupt_restore(status);
    result
}

/// Runs one operation on the terminals and tells waiting threads about it.
fn terminals<R>(operation: impl FnOnce(&mut Terminals) -> R) -> R {
    // SAFETY: Interrupts are disabled.
    let terminals = unsafe { &mut *Pi::terminals() };
    let result = operation(terminals);
    if terminals.take_changed() {
        sched::notify(mantos_core::sched::EVENT_KEY);
    }
    result
}

impl Port {
    fn new(usb: Dwc3) -> Self {
        Self {
            usb,
            cdc: Cdc::new(),
            log: Reader::new(),
            open: false,
            shell: None,
            retry_at: micros(),
            input: [0; 512],
            input_start: 0,
            input_end: 0,
            decoder: Decoder::new(),
            keys: None,
            packets: 0,
        }
    }

    /// Does whatever is possible without waiting. Returns whether there was
    /// something from the bus.
    fn step(&mut self) -> bool {
        let busy = self.usb.poll(&mut self.cdc);
        if self.cdc.port_open() != self.open {
            self.open = !self.open;
            let _ = writeln!(Console, "USB: port {}", if self.open { "open" } else { "closed" });
        }
        if self.open {
            self.keep_shell();
            self.type_input();
            self.send();
        }
        busy
    }

    fn keep_shell(&mut self) {
        let terminal = match &self.shell {
            Some(shell) if runtime::is_running::<Pi>(shell.process) => return,
            Some(shell) => Some(shell.terminal),
            None => None,
        };
        if (micros().wrapping_sub(self.retry_at) as i32) < 0 {
            return;
        }
        self.retry_at = micros().wrapping_add(2_000_000);
        let Some(terminal) = terminal.or_else(|| terminals(|terminals| terminals.create(OWNER)))
        else {
            let _ = writeln!(Console, "USB: no terminal for a shell");
            return;
        };
        let name = SHELL_NAMES[(terminal as usize - 1) % SHELL_NAMES.len()];
        match runtime::start::<Pi>("/bin/msh", &[name]) {
            Ok(process) => {
                let _ = writeln!(Console, "USB: shell in terminal {terminal}, process {process}");
                self.shell = Some(Shell { terminal, process });
            }
            Err(error) => {
                let _ = writeln!(Console, "USB: msh did not start: {error}");
                // Keep the terminal for the next try.
                self.shell = Some(Shell { terminal, process: 0 });
            }
        }
    }

    /// Returns `false` if the terminal is full; it is tried again later.
    fn send_scancodes(&mut self, terminal: u64) -> bool {
        if let Some((codes, sent)) = &mut self.keys {
            for &code in &codes.as_bytes()[*sent..] {
                if terminals(|terminals| terminals.send(terminal, OWNER, code)).is_err() {
                    return false;
                }
                *sent += 1;
            }
        }
        self.keys = None;
        true
    }

    fn type_input(&mut self) {
        let Some(terminal) = self.shell.as_ref().map(|shell| shell.terminal) else {
            return;
        };
        let mut keymap = None;
        while self.send_scancodes(terminal) {
            let event = if self.input_start < self.input_end {
                self.input_start += 1;
                self.decoder.push(self.input[self.input_start - 1])
            } else if let Some(event) = self.decoder.finish() {
                Some(event)
            } else {
                let Some(data) = self.usb.received() else {
                    return;
                };
                let length = data.len().min(self.input.len());
                self.input[..length].copy_from_slice(&data[..length]);
                (self.input_start, self.input_end) = (0, length);
                self.usb.receive_again();
                self.packets += 1;
                if self.packets <= 5 {
                    let _ = writeln!(Console, "USB: {length} bytes from the PC");
                }
                None
            };
            match event {
                Some(Event::Size(columns, rows)) => {
                    let _ = terminals(|t| t.resize(terminal, OWNER, columns, rows));
                }
                // Ctrl+C ends the running program. The shell sees it if there is none.
                Some(Event::Key(Key::Control('c'))) if interrupt(terminal) => {}
                Some(Event::Key(key)) => {
                    let keymap =
                        keymap.get_or_insert_with(|| Keymap::new(keyboard_layout::translate));
                    self.keys = keymap.scancodes(key).map(|codes| (codes, 0));
                }
                None => {}
            }
        }
    }

    /// Copies new log text and then the shell's output into the send buffer.
    /// Returns whether there was any.
    fn send(&mut self) -> bool {
        let Some(buffer) = self.usb.send_buffer() else {
            return false;
        };
        let log = window_address(ram_console::PHYSICAL_BASE) as *const u8;
        // SAFETY: The log is mapped there and only read.
        let mut length = unsafe { self.log.read(log, buffer) };
        if let Some(shell) = &self.shell {
            let rest = &mut buffer[length..];
            length += terminals(|t| t.read_output(shell.terminal, OWNER, rest)).unwrap_or(0);
        }
        self.usb.send(length);
        length != 0
    }
}

/// Ends the program in the foreground of the shell, as Ctrl+C should. Returns
/// `false` if there is none.
fn interrupt(terminal: u64) -> bool {
    let Ok(shell) = terminals(|t| t.shell_of_owner(terminal, OWNER)) else {
        return false;
    };
    let interrupted = runtime::interrupt_foreground::<Pi>(shell);
    if interrupted {
        terminals(|t| t.clear_input(terminal));
    }
    interrupted
}

/// Sends the rest of the log, waiting at most two seconds. For just before a
/// reset, when the thread no longer runs.
pub fn flush() {
    with_port(|port| {
        // Only the log; a crash may have interrupted the terminals.
        port.shell = None;
        let start = micros();
        while port.cdc.port_open() && micros().wrapping_sub(start) < FLUSH_MICROS {
            port.usb.poll(&mut port.cdc);
            if port.usb.send_buffer().is_some() && !port.send() {
                break;
            }
        }
    });
}

pub extern "C" fn thread() {
    usb_power::prepare();
    let mut charger = Charger::new();
    let mut charged_at = micros();
    let Some(usb) = Dwc3::start() else {
        let _ = writeln!(Console, "USB: not available");
        return;
    };
    let port = Port::new(usb);
    let status = interrupt_save();
    // SAFETY: Nothing uses it before this.
    unsafe { *addr_of_mut!(PORT) = Some(port) };
    interrupt_restore(status);
    let mut report_at = micros();
    let mut reports = 0;
    loop {
        let busy = with_port(Port::step).unwrap_or(false);
        if micros().wrapping_sub(charged_at) >= 1_000_000 {
            charged_at = micros();
            usb_power::charge(&mut charger);
        }
        // While no program on the PC listens, say now and then how far it got.
        if reports < 10 && micros().wrapping_sub(report_at) >= 3_000_000 {
            report_at = micros();
            if with_port(|port| port.open) == Some(false) {
                reports += 1;
                with_port(|port| port.usb.log_state());
                usb_power::log_switch("now");
            }
        }
        if busy {
            sched::yield_now();
        } else {
            sched::wait_event(1);
        }
    }
}
