//! Buttons, touch screen and on-screen keyboard of the tablet, polled. What is
//! typed goes into the system's keyboard queue, so the programs are the same as
//! on the Pi. The shell is `/bin/console` in the shell view.
//!
//! Home returns to LineageOS, Power switches between the shell and the log view,
//! and the volume buttons scroll the shell. So does a long time without input.
//!
//! All lines in the log start with `UI:`. A device which does not answer is
//! reported there and left alone; the rest goes on.

use core::fmt::Write;

use mantos_core::hid::KeyEvent;
use mantos_core::keyboard_layout::layout_name;
use mantos_core::runtime;

use super::buttons::{self, Buttons};
use super::i2c::{self, BitBang, Controller, I2c};
use super::keyboard::{Keyboard, Output};
use super::touch::{self, Finger, RawReport, Touch, MAX_FINGERS};
use super::{screen, Mmio, Registers};
use crate::console::Console;
use crate::hid::InputEvent;
use crate::interrupts::{interrupt_restore, interrupt_save, TICKS_PER_SECOND};
use crate::platform::{self, window_address};
use crate::process::Pi;
use crate::screen as picture;
use crate::{input, sched};

const SECOND: u64 = TICKS_PER_SECOND as u64;
/// [`Ui::poll`] wants to be called this often: 50 times a second.
pub const POLL_TICKS: u32 = 2;
/// Without a touch or a button for this long, the tablet returns to LineageOS.
const IDLE_TICKS: u64 = 300 * SECOND;
const SHELL_STARTS: u32 = 5;
const DETECT_TRIES: u32 = 10;
/// Failed reports in a row before the controller is looked for again.
const READ_FAILURES: u32 = 25;
/// Touches which the log describes.
const LOGGED_TOUCHES: u32 = 200;
/// Banks of the alive block: the buttons, and the touch controller's attention
/// line on GPX1.6, which is low while it has something to tell.
const BANKS: [(&str, usize); 3] = [("GPX0", 0xc00), ("GPX1", 0xc20), ("GPX2", 0xc40)];
const GPX0_DAT: usize = 0xc04;
const GPX1_DAT: usize = 0xc24;
const GPX2_DAT: usize = 0xc44;
const ATTENTION: u32 = 1 << 6;
/// SDA and SCL of the touch controller.
const GPB3: usize = 0x0c0;

/// The buttons as bits.
const VOLUME_UP: u8 = 1 << 0;
const VOLUME_DOWN: u8 = 1 << 1;
const HOME: u8 = 1 << 2;
const POWER: u8 = 1 << 3;

macro_rules! log {
    ($($argument:tt)*) => {{
        let _ = writeln!(Console, "UI: {}", format_args!($($argument)*));
    }};
}

fn delay(micros: u32) {
    let start = platform::now();
    while platform::now().wrapping_sub(start) < micros {}
}

// SAFETY for every `Mmio::new`: device registers are mapped at their physical
// addresses, with and without memory protection.

fn alive_pins() -> Mmio {
    unsafe { Mmio::new(buttons::BASE) }
}

fn bus_pins() -> Mmio {
    unsafe { Mmio::new(i2c::PINS_BASE) }
}

type Bus = Controller<Mmio, fn(u32)>;

fn bus() -> Bus {
    Controller::new(unsafe { Mmio::new(i2c::I2C0_BASE) }, delay)
}

fn connect(bus: &mut Bus) {
    let mut gate = unsafe { Mmio::new(i2c::CLOCK_GATE) };
    let result = bus.init(&mut gate, &mut bus_pins());
    log!("I2C0 init {result:?}, clock gate {:#010x}", gate.read(0));
    log_bank("GPB3", bus_pins(), GPB3);
}

fn log_bank(name: &str, pins: Mmio, bank: usize) {
    log!(
        "{name} con={:#010x} dat={:#04x} pud={:#06x}",
        pins.read(bank),
        pins.read(bank + 4),
        pins.read(bank + 8)
    );
}

fn log_supplies<I: I2c>(pmic: &mut I, when: &str) {
    for (name, register) in [("LDO24 (3.3 V)", 0x54), ("LDO32 (1.9 V)", 0x5c)] {
        let mut value = [0];
        match pmic.transfer(i2c::PMIC_ADDRESS, &[register], &mut value) {
            Ok(()) => log!("PMIC {name} {when}: {:#04x}", value[0]),
            Err(error) => log!("PMIC {name} {when}: {error:?}"),
        }
    }
}

/// Sets up the pins and powers the touch screen. Call before other threads run,
/// as the Wi-Fi driver uses the PMIC's bus too.
pub fn power_on() {
    for (name, bank) in BANKS {
        log_bank(name, alive_pins(), bank);
    }
    Buttons::new(alive_pins()).init();
    let mut pmic = BitBang::pmic(bus_pins(), delay);
    log_supplies(&mut pmic, "before");
    match touch::power_on(&mut pmic, &mut |micros| delay(micros)) {
        Ok(switched) => log!("touch supplies switched on: {switched}"),
        Err(error) => log!("touch supplies: {error:?}"),
    }
    log_supplies(&mut pmic, "after");
    connect(&mut bus());
}

/// What the log shows when the touch controller is not found.
fn diagnose(bus: &mut Bus) {
    log!(
        "attention line high: {}",
        alive_pins().read(GPX1_DAT) & ATTENTION != 0
    );
    for address in 0x08..0x78 {
        match bus.transfer(address, &[], &mut []) {
            Ok(()) => log!("I2C0 device at {address:#04x}"),
            Err(i2c::Error::NoAcknowledge) => {}
            Err(error) => {
                log!("I2C0 scan stopped at {address:#04x}: {error:?}");
                return;
            }
        }
    }
    log!("I2C0 scan done");
    if bus.transfer(touch::ADDRESS, &[0xff, 0], &mut []).is_err() {
        return;
    }
    for register in [0xe9, 0xe3, 0xdd, 0xd7, 0xd1] {
        let mut entry = [0; 6];
        let result = bus.transfer(touch::ADDRESS, &[register], &mut entry);
        log!("RMI4 table {register:#04x}: {entry:02x?} {result:?}");
        let [query, .., number] = entry;
        // The query registers of the device control and the 2D functions.
        if matches!(number, 0x01 | 0x11 | 0x12) {
            for register in (0..10).map(|offset| query.wrapping_add(offset)) {
                let mut bytes = [0; 8];
                if bus
                    .transfer(touch::ADDRESS, &[register], &mut bytes)
                    .is_ok()
                {
                    log!("RMI4 query {register:#04x}: {bytes:02x?}");
                }
            }
        }
    }
}

fn type_extended(code: u8) {
    for pressed in [true, false] {
        input::push(InputEvent::Key(KeyEvent::new(code, true, pressed)));
    }
    sched::notify();
}

fn toggle_view() {
    let shell = picture::toggle_view();
    log!("view: {}", if shell { "shell" } else { "log" });
}

/// The console in the shell view, started again if it ends.
struct Shell {
    id: u32,
    starts: u32,
    next: u64,
}

impl Shell {
    fn keep(&mut self, now: u64) {
        if self.id != 0 && !runtime::is_running::<Pi>(self.id) {
            let status = runtime::wait::<Pi>(self.id);
            log!("console ended: {status:?}");
            self.id = 0;
            self.next = now + SECOND;
        }
        if self.id != 0 || self.starts == SHELL_STARTS || now < self.next {
            return;
        }
        self.starts += 1;
        // It must not run before it is known as the shell.
        let status = interrupt_save();
        let started = runtime::start::<Pi>("/bin/console", &[]);
        if let Ok(id) = started {
            picture::reserve_shell(id);
            self.id = id;
        }
        interrupt_restore(status);
        log!("console started: {started:?}");
        self.next = now + SECOND;
    }
}

#[derive(Default)]
struct Counts {
    polls: u32,
    touches: u32,
    keys: u32,
    read_errors: u32,
    attention_low: u32,
}

impl Counts {
    fn log(&self) {
        log!(
            "polls={} touches={} keys={} read errors={} attention low={}",
            self.polls,
            self.touches,
            self.keys,
            self.read_errors,
            self.attention_low
        );
    }
}

struct TouchScreen {
    bus: Bus,
    touch: Option<Touch>,
    tries: u32,
    next_try: u64,
    failures: u32,
}

impl TouchScreen {
    fn find(&mut self, now: u64) {
        if self.tries == DETECT_TRIES || now < self.next_try {
            return;
        }
        self.tries += 1;
        match Touch::detect(&mut self.bus) {
            Ok(found) => {
                let id = found.product_id.split(|&byte| byte == 0).next();
                let id = id.and_then(|id| core::str::from_utf8(id).ok());
                log!("touch controller {id:?}: {found:?}");
                self.touch = Some(found);
            }
            Err(error) => {
                log!("touch controller, try {}: {error:?}", self.tries);
                if self.tries == 1 {
                    diagnose(&mut self.bus);
                }
                connect(&mut self.bus);
                self.next_try = now + 3 * SECOND;
            }
        }
    }

    /// Puts the fingers which are down into `fingers` and returns their number,
    /// or `None` if that is not known.
    fn read(&mut self, now: u64, fingers: &mut [Finger], counts: &mut Counts) -> Option<usize> {
        let Some(found) = &self.touch else {
            self.find(now);
            return None;
        };
        match found.read(&mut self.bus, fingers) {
            Ok(count) => {
                self.failures = 0;
                Some(count)
            }
            Err(error) => {
                counts.read_errors += 1;
                self.failures += 1;
                if counts.read_errors <= 5 {
                    log!("touch report: {error:?}");
                }
                if self.failures < READ_FAILURES {
                    return None;
                }
                log!("touch controller lost");
                self.touch = None;
                self.failures = 0;
                connect(&mut self.bus);
                Some(0)
            }
        }
    }

    fn log_report(&mut self) {
        let Some(found) = &self.touch else { return };
        let mut report: RawReport = [0; MAX_FINGERS * 8];
        match found.report(&mut self.bus, &mut report) {
            Ok(length) => log!("raw report: {:02x?}", &report[..length.min(24)]),
            Err(error) => log!("raw report: {error:?}"),
        }
    }

    /// Logs a report which is not empty, although it may hold no finger for the
    /// driver. Returns whether it did.
    fn log_unread_report(&mut self) -> bool {
        let Some(found) = &self.touch else {
            return false;
        };
        let mut report: RawReport = [0; MAX_FINGERS * 8];
        let filled = found.report(&mut self.bus, &mut report).is_ok() && report != [0; 80];
        if filled {
            log!("report before any touch: {:02x?}", &report[..24]);
        }
        filled
    }
}

pub struct Ui {
    shell: Shell,
    touch_screen: TouchScreen,
    keyboard: Keyboard,
    counts: Counts,
    /// The last sample of the buttons, and the state after debouncing.
    sample: u8,
    held: u8,
    /// When the tablet was last used.
    used: u64,
    next_poll: u64,
    next_counts: u64,
    /// Looks for reports which the driver does not understand.
    next_report: u64,
    reports: u32,
}

impl Ui {
    /// Call after the screen was initialized, `now` in ticks.
    pub fn new(now: u64) -> Self {
        log!(
            "keyboard layout {}; Home returns, Power switches the view, volume scrolls",
            layout_name()
        );
        Self {
            shell: Shell {
                id: 0,
                starts: 0,
                next: 0,
            },
            touch_screen: TouchScreen {
                bus: bus(),
                touch: None,
                tries: 0,
                next_try: 0,
                failures: 0,
            },
            keyboard: Keyboard::new(),
            counts: Counts::default(),
            // Everything counts as pressed at first, so that a button which is
            // held from the start does nothing.
            sample: 0xf,
            held: 0xf,
            used: now,
            next_poll: now,
            next_counts: now + 10 * SECOND,
            next_report: now,
            reports: 0,
        }
    }

    /// Reads the buttons and the touch screen. Returns whether the tablet should
    /// return to LineageOS.
    pub fn poll(&mut self, now: u64) -> bool {
        if now < self.next_poll {
            return false;
        }
        self.next_poll = now + u64::from(POLL_TICKS);
        self.counts.polls += 1;
        self.shell.keep(now);
        let mut leave = self.poll_buttons(now);
        self.poll_touch(now);
        let pixels = window_address(screen::FRAMEBUFFER_PHYSICAL) as *mut u32;
        // SAFETY: Only this draws below the views.
        unsafe { self.keyboard.draw(pixels, screen::STRIDE / 4) };
        if now - self.used >= IDLE_TICKS {
            log!(
                "no input for {} s: returning to LineageOS",
                IDLE_TICKS / SECOND
            );
            leave = true;
        }
        if leave || now >= self.next_counts {
            self.next_counts = now + 30 * SECOND;
            self.counts.log();
        }
        leave
    }

    /// Returns whether Home was pressed.
    fn poll_buttons(&mut self, now: u64) -> bool {
        let pressed = Buttons::new(alive_pins()).read();
        let next = [
            (pressed.volume_up, VOLUME_UP),
            (pressed.volume_down, VOLUME_DOWN),
            (pressed.home, HOME),
            (pressed.power, POWER),
        ]
        .into_iter()
        .filter(|&(down, _)| down)
        .fold(0, |mask, (_, bit)| mask | bit);
        // Two equal samples make a change, against bouncing.
        let stable = next == self.sample;
        self.sample = next;
        if !stable || next == self.held {
            return false;
        }
        let down = next & !self.held;
        self.held = next;
        self.used = now;
        let bit = |button| u8::from(next & button != 0);
        log!(
            "buttons vol+={} vol-={} home={} power={} (GPX0={:#04x} GPX2={:#04x})",
            bit(VOLUME_UP),
            bit(VOLUME_DOWN),
            bit(HOME),
            bit(POWER),
            alive_pins().read(GPX0_DAT),
            alive_pins().read(GPX2_DAT)
        );
        // Page Up and Page Down, which the console scrolls with.
        if down & VOLUME_UP != 0 {
            type_extended(0x49);
        }
        if down & VOLUME_DOWN != 0 {
            type_extended(0x51);
        }
        if down & POWER != 0 {
            toggle_view();
        }
        if down & HOME != 0 {
            log!("Home: returning to LineageOS");
        }
        down & HOME != 0
    }

    fn poll_touch(&mut self, now: u64) {
        let attention = alive_pins().read(GPX1_DAT) & ATTENTION == 0;
        self.counts.attention_low += u32::from(attention);
        let mut fingers = [Finger::default(); MAX_FINGERS];
        let Some(count) = self.touch_screen.read(now, &mut fingers, &mut self.counts) else {
            return;
        };
        if count != 0 {
            self.used = now;
        }
        if self.counts.touches == 0 && count == 0 && self.reports < 5 && now >= self.next_report {
            self.next_report = now + SECOND / 2;
            self.reports += u32::from(self.touch_screen.log_unread_report());
        }
        let counts = &mut self.counts;
        let (mut typed, mut view, mut down) = (false, false, None);
        let millis = now * 1000 / SECOND;
        self.keyboard
            .update(&fingers[..count], millis, &mut |output| match output {
                Output::Down(finger, key) => {
                    counts.touches += 1;
                    down = Some((finger, key));
                }
                Output::Key(event) => {
                    input::push(InputEvent::Key(event));
                    counts.keys += u32::from(event.pressed);
                    typed = true;
                }
                Output::View => view = true,
            });
        // The console waits for events.
        if typed {
            sched::notify();
        }
        if view {
            toggle_view();
        }
        let touches = self.counts.touches;
        if let Some((finger, key)) = down.filter(|_| touches <= LOGGED_TOUCHES) {
            let mut buffer = [0; 4];
            let name = key.map_or("no key", |key| self.keyboard.label(key, &mut buffer));
            let Finger { id, x, y } = finger;
            log!("touch {id} at {x},{y}: {name} (attention {attention})");
            if touches <= 3 {
                self.touch_screen.log_report();
            }
        }
    }
}
