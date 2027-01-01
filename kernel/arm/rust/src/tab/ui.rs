//! Buttons, touch screen and on-screen keyboard of the tablet, polled. What is
//! typed goes into the system's keyboard queue and, in the desktop view, fingers
//! into its mouse queue, so the programs are the same as on the Pi and the PC.
//!
//! A short press of Home shows or hides the keyboard over the desktop; held for
//! a while it returns to LineageOS, as does a long time without input. Volume
//! Down and Power switch between the desktop and the log view.
//!
//! All lines in the log start with `UI:`. A device which does not answer is
//! reported there and left alone; the rest goes on.

use core::fmt::Write;

use mantos_core::hid::MouseEvent;
use mantos_core::keyboard_layout::layout_name;
use mantos_core::runtime;

use super::buttons::{self, Buttons};
use super::display::{self, Blank};
use super::i2c::{self, BitBang, Controller, I2c};
use super::keyboard::{self, Keyboard, Output};
use super::pointer::Pointer;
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
/// Set with `tablet_build.py --system --idle`; 0 turns it off.
const IDLE_TICKS: u64 = match option_env!("MANTOS_TAB_IDLE_SECONDS") {
    None => 300 * SECOND,
    Some(text) => match u64::from_str_radix(text, 10) {
        Ok(0) => u64::MAX,
        Ok(seconds) => seconds * SECOND,
        Err(_) => panic!("MANTOS_TAB_IDLE_SECONDS is not a number"),
    },
};
/// The colours of this tablet's panel, from `tablet_build.py --system --gamma`.
const GAMMA: Option<display::Gamma> = match option_env!("MANTOS_TAB_GAMMA") {
    None => None,
    Some(text) => Some(display::parse_gamma(text)),
};
/// Without input for this long, the screen goes off. Set with
/// `tablet_build.py --system --screen-off`; 0 leaves it on. It stays on as well
/// without [`GAMMA`], as it would come back in wrong colours.
const SCREEN_OFF_TICKS: u64 = match option_env!("MANTOS_TAB_SCREEN_OFF_SECONDS") {
    _ if GAMMA.is_none() => 0,
    None => 30 * SECOND,
    Some(text) => match u64::from_str_radix(text, 10) {
        Ok(seconds) => seconds * SECOND,
        Err(_) => panic!("MANTOS_TAB_SCREEN_OFF_SECONDS is not a number"),
    },
};
/// Home held this long returns to LineageOS.
const HOME_LONG_TICKS: u64 = 3 * SECOND / 2;
const DESKTOP_STARTS: u32 = 5;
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

fn pointer() -> Pointer {
    Pointer::new(
        picture::DESKTOP_WIDTH as i32,
        picture::DESKTOP_HEIGHT as i32,
    )
}

fn push_mouse(event: MouseEvent) {
    input::push(InputEvent::Mouse(event));
    sched::notify(mantos_core::sched::EVENT_KEY);
}

/// Switches the panel, and returns whether that worked.
pub fn switch_screen(on: bool) -> bool {
    let mut dsim = unsafe { Mmio::new(display::BASE) };
    let mut pins = unsafe { Mmio::new(display::PINS_BASE) };
    let done = if on {
        // Without values the screen never went off, and only "on" is sent.
        let gamma = GAMMA.unwrap_or([0; 34]);
        let done = display::switch_on(&mut dsim, &mut pins, &gamma, delay);
        // A panel which lost its power needs the picture again.
        screen::keep_refreshing(&mut unsafe { Mmio::new(screen::TRIGCON) });
        done
    } else {
        display::switch_off(&mut dsim, &mut pins, delay)
    };
    log!("screen {}: {}", if on { "on" } else { "off" }, if done { "ok" } else { "failed" });
    done
}

/// How long the desktop took to draw and the screen to show it.
fn log_timing() {
    let (drawing, showing, repainting) = picture::take_timing();
    for (what, timing) in [
        ("drawn", drawing),
        ("shown", showing),
        ("repainted", repainting),
    ] {
        if timing.calls != 0 {
            log!(
                "desktop {what}: {} times, {} ms in total, at most {} us",
                timing.calls,
                timing.total / 1000,
                timing.longest
            );
        }
    }
}

fn toggle_view() {
    let desktop = picture::toggle_view();
    log!("view: {}", if desktop { "desktop" } else { "log" });
}

/// The desktop, started again if it ends.
struct Desktop {
    id: u32,
    starts: u32,
    next: u64,
}

impl Desktop {
    /// Returns whether a new desktop started.
    fn keep(&mut self, now: u64) -> bool {
        if self.id != 0 && !runtime::is_running::<Pi>(self.id) {
            let status = runtime::wait::<Pi>(self.id);
            log!("desktop ended: {status:?}");
            self.id = 0;
            self.next = now + SECOND;
        }
        if self.id != 0 || self.starts == DESKTOP_STARTS || now < self.next {
            return false;
        }
        self.starts += 1;
        // It must not run before it is known as the desktop.
        let status = interrupt_save();
        let started = runtime::start::<Pi>("/bin/desktop", &[]);
        if let Ok(id) = started {
            picture::reserve_desktop(id);
            self.id = id;
        }
        interrupt_restore(status);
        log!("desktop started: {started:?}");
        self.next = now + SECOND;
        started.is_ok()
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
    desktop: Desktop,
    touch_screen: TouchScreen,
    keyboard: Keyboard,
    pointer: Pointer,
    /// The keyboard covers the lower part of the desktop.
    keyboard_shown: bool,
    /// The view when the keyboard was last drawn.
    desktop_view: bool,
    /// The fingers which are down, one bit per ID, and those which came down on
    /// the keyboard.
    fingers_down: u32,
    keyboard_fingers: u32,
    counts: Counts,
    /// The last sample of the buttons, and the state after debouncing.
    sample: u8,
    held: u8,
    /// Since when Home has been held.
    home_since: Option<u64>,
    /// When the tablet was last used.
    used: u64,
    blank: Blank,
    /// What the panel was last told.
    screen_off: bool,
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
            "keyboard layout {}; Home shows the keyboard, held returns to LineageOS, \
             Volume Down switches the view",
            layout_name()
        );
        Self {
            desktop: Desktop {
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
            pointer: pointer(),
            keyboard_shown: false,
            desktop_view: false,
            fingers_down: 0,
            keyboard_fingers: 0,
            counts: Counts::default(),
            // Everything counts as pressed at first, so that a button which is
            // held from the start does nothing.
            sample: 0xf,
            held: 0xf,
            home_since: None,
            used: now,
            blank: Blank::new(SCREEN_OFF_TICKS, now),
            screen_off: false,
            next_poll: now,
            next_counts: now + 10 * SECOND,
            next_report: now,
            reports: 0,
        }
    }

    /// Reads the buttons and the touch screen. Returns whether the tablet should
    /// return to LineageOS.
    /// Shows the screen, so that a warning on it is seen.
    pub fn wake(&mut self, now: u64) {
        self.blank.wake(now);
    }

    pub fn poll(&mut self, now: u64) -> bool {
        if now < self.next_poll {
            return false;
        }
        self.next_poll = now + u64::from(POLL_TICKS);
        self.counts.polls += 1;
        if self.desktop.keep(now) {
            self.pointer = pointer();
        }
        let mut leave = self.poll_buttons(now);
        self.poll_touch(now);
        self.draw_keyboard();
        self.blank.tick(now);
        let off = self.blank.is_off();
        // A failed "on" is tried again, so that the screen does not stay dark.
        if off != self.screen_off && (switch_screen(!off) || off) {
            self.screen_off = off;
        }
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
            log_timing();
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
        if stable && self.blank.input(display::BUTTONS, next != 0, now) {
            // It only woke the screen.
            self.held = next;
            self.used = now;
            self.home_since = None;
        }
        if stable && next != self.held {
            let (down, up) = (next & !self.held, self.held & !next);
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
            if down & HOME != 0 {
                self.home_since = Some(now);
            }
            // A short press of Home shows or hides the keyboard over the desktop,
            // and leads there from the log.
            if up & HOME != 0 && self.home_since.take().is_some() {
                if picture::desktop_shown() {
                    self.keyboard_shown = !self.keyboard_shown;
                    picture::set_keyboard(self.keyboard_shown);
                    self.keyboard.redraw_all();
                    log!("keyboard shown: {}", self.keyboard_shown);
                } else {
                    toggle_view();
                }
            }
            if down & (VOLUME_DOWN | POWER) != 0 {
                toggle_view();
            }
        }
        // A long one returns to LineageOS.
        let leave = self
            .home_since
            .is_some_and(|since| now - since >= HOME_LONG_TICKS);
        if leave {
            log!("Home held: returning to LineageOS");
        }
        leave
    }

    /// Draws the keyboard where it is visible.
    fn draw_keyboard(&mut self) {
        let desktop = picture::desktop_shown();
        if desktop != self.desktop_view {
            self.desktop_view = desktop;
            self.keyboard.redraw_all();
            self.pointer.cancel(&mut push_mouse);
        }
        if desktop && !self.keyboard_shown {
            return;
        }
        let pixels = window_address(screen::FRAMEBUFFER_PHYSICAL) as *mut u32;
        // SAFETY: Only this draws the keyboard's part of the screen.
        unsafe { self.keyboard.draw(pixels, screen::STRIDE / 4) };
        if picture::desktop_shown() != desktop {
            // The view changed while drawing, so the keys lie over the desktop.
            picture::repaint();
        }
    }

    /// Turns the fingers on the desktop into mouse events.
    fn poll_pointer(&mut self, fingers: &[Finger], millis: u64) {
        // Before the desktop drew its pointer, it throws events away.
        let Some((x, y)) = picture::cursor_position() else {
            return;
        };
        // Between gestures the desktop has taken all events, and its pointer
        // says where it really is.
        if self.pointer.is_idle() && !fingers.is_empty() && !input::has_mouse() {
            self.pointer.set_position(x, y);
        }
        self.pointer.update(fingers, millis, &mut push_mouse);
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
        // A touch which wakes the screen reaches no program.
        let ignore = self.blank.input(display::TOUCH, count != 0, now);
        let count = if ignore { 0 } else { count };
        if self.counts.touches == 0 && count == 0 && self.reports < 5 && now >= self.next_report {
            self.next_report = now + SECOND / 2;
            self.reports += u32::from(self.touch_screen.log_unread_report());
        }
        // Where a finger came down decides until it lifts, so that dragging over
        // the keyboard types nothing and the key which changes the view does not
        // click.
        let desktop = picture::desktop_shown();
        let mut keys = [Finger::default(); MAX_FINGERS];
        let mut mouse = [Finger::default(); MAX_FINGERS];
        let (mut key_count, mut mouse_count) = (0, 0);
        let mut down_now = 0;
        for &finger in &fingers[..count] {
            let bit = 1u32 << (finger.id % 32);
            down_now |= bit;
            if self.fingers_down & bit == 0 {
                let on_keyboard =
                    !desktop || self.keyboard_shown && usize::from(finger.y) >= keyboard::TOP;
                self.keyboard_fingers &= !bit;
                self.keyboard_fingers |= if on_keyboard { bit } else { 0 };
            }
            if self.keyboard_fingers & bit != 0 {
                keys[key_count] = finger;
                key_count += 1;
            } else {
                mouse[mouse_count] = finger;
                mouse_count += 1;
            }
        }
        self.fingers_down = down_now;
        if desktop {
            self.poll_pointer(&mouse[..mouse_count], now * 1000 / SECOND);
        }
        let counts = &mut self.counts;
        let (mut typed, mut view, mut down) = (false, false, None);
        let millis = now * 1000 / SECOND;
        self.keyboard
            .update(&keys[..key_count], millis, &mut |output| match output {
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
        // The desktop waits for events.
        if typed {
            sched::notify(mantos_core::sched::EVENT_KEY);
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
