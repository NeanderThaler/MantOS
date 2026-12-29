//! Switches the AMOLED off and on again, to save energy while nobody uses the
//! tablet.
//!
//! The panel (S6TNMR7) hangs on the MIPI DSI controller 1, which the bootloader
//! leaves running, and its power is switched by the pin GPG1(2). Off means the
//! command "display off", no power and the lanes of the link off. "Display on" alone
//! does not bring the picture back: the panel must lose its power, and the link
//! to it must be started again, as Samsung's kernel does it: power on, the
//! lanes on, then the fast clock, a reset of the controller's data path and
//! "display on". The panel then has its own default colours and brightness, so
//! the values which Samsung's driver sends follow: the gamma values, which are
//! computed for each single panel, and the share of the time the pixels are lit.

use super::Registers;

/// DSIM1, the controller of the panel.
pub const BASE: usize = 0x1450_0000;
/// The pin controller of the bank GPG1.
pub const PINS_BASE: usize = 0x1400_0000;
const GPG1_DAT: usize = 0xa4;
const POWER: u32 = 1 << 2;
const SWRST: usize = 0x04;
/// Resets the data path and keeps the settings.
const FUNCTION_RESET: u32 = 1 << 16;
const CLKCTRL: usize = 0x08;
/// Asks for the fast clock on the link.
const HS_CLOCK: u32 = 1 << 31;
/// The byte clock and its lanes.
const CLOCK_LANES: u32 = 0x01f8_0000;
const CONFIG: usize = 0x10;
/// The clock lane and the four data lanes.
const LANES: u32 = 0x1f;
/// Writing it sends a short packet.
const PKTHDR: usize = 0x34;
/// Takes the bytes of a long packet before its header.
const PAYLOAD: usize = 0x38;
const FIFOCTRL: usize = 0x44;
const HEADER_FIFO_EMPTY: u32 = 1 << 22;
const PAYLOAD_FIFO_EMPTY: u32 = 1 << 20;
/// The data type of a DCS command without a parameter.
const DCS_SHORT_WRITE: u32 = 0x05;
/// The data type of a DCS command with parameters.
const DCS_LONG_WRITE: u32 = 0x39;
const DISPLAY_OFF: u32 = 0x28;
const DISPLAY_ON: u32 = 0x29;
/// Reads of the status until the controller counts as stuck.
const TRIES: u32 = 100_000;
/// Microseconds from "display off" until the power goes.
const BLANKING: u32 = 200_000;
/// Microseconds without power and link until the panel can start again. Spent
/// when switching off, so that nobody waits for it. 100 ms were not enough.
const DISCHARGE: u32 = 1_000_000;
/// Microseconds for the steps of switching on: from power to the lanes, the
/// panel's start, and before and after the reset. The user waits for their sum.
const LANES_AFTER_POWER: u32 = 20_000;
const START: u32 = 200_000;
const SETTLE: u32 = 100_000;
/// Between two long commands.
const BETWEEN: u32 = 2_000;

/// The register of the gamma values and its 33 bytes, for 162 cd/m2.
pub type Gamma = [u8; 34];
/// Let the panel take the values.
const UNLOCK: [[u8; 3]; 3] = [[0xf0, 0x5a, 0x5a], [0xf1, 0x5a, 0x5a], [0xfc, 0x5a, 0x5a]];
/// The time the pixels are lit which goes with those gamma values.
const DUTY: [u8; 3] = [0x85, 0x96, 0x00];
/// Make the gamma values count.
const UPDATE: [[u8; 2]; 2] = [[0xb0, 0x2e], [0xbb, 0x01]];

/// Reads the 68 hexadecimal digits of [`Gamma`], at compile time.
pub const fn parse_gamma(text: &str) -> Gamma {
    const fn digit(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("not a hexadecimal digit"),
        }
    }
    let text = text.as_bytes();
    assert!(text.len() == 68, "the gamma values are 68 digits");
    let mut gamma = [0; 34];
    let mut index = 0;
    while index < 34 {
        gamma[index] = digit(text[2 * index]) << 4 | digit(text[2 * index + 1]);
        index += 1;
    }
    gamma
}

fn wait_until_sent<R: Registers>(dsim: &R) -> bool {
    (0..TRIES).any(|_| dsim.read(FIFOCTRL) & HEADER_FIFO_EMPTY != 0)
}

/// Returns whether the command left the controller.
fn send<R: Registers>(dsim: &mut R, command: u32) -> bool {
    if !wait_until_sent(dsim) {
        return false;
    }
    dsim.write(PKTHDR, command << 8 | DCS_SHORT_WRITE);
    dsim.sync();
    wait_until_sent(dsim)
}

/// Sends a command with its parameters.
fn send_long<R: Registers>(dsim: &mut R, bytes: &[u8], delay: fn(u32)) -> bool {
    for chunk in bytes.chunks(4) {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        dsim.write(PAYLOAD, u32::from_le_bytes(word));
    }
    dsim.write(PKTHDR, (bytes.len() as u32) << 8 | DCS_LONG_WRITE);
    dsim.sync();
    delay(BETWEEN);
    let empty = HEADER_FIFO_EMPTY | PAYLOAD_FIFO_EMPTY;
    (0..TRIES).any(|_| dsim.read(FIFOCTRL) & empty == empty)
}

fn restore_colours<R: Registers>(dsim: &mut R, gamma: &Gamma, delay: fn(u32)) -> bool {
    let values: [&[u8]; 7] = [
        &UNLOCK[0],
        &UNLOCK[1],
        &UNLOCK[2],
        gamma,
        &DUTY,
        &UPDATE[0],
        &UPDATE[1],
    ];
    values.iter().all(|bytes| send_long(dsim, bytes, delay))
}

fn set_power<R: Registers>(pins: &mut R, on: bool) {
    let others = pins.read(GPG1_DAT) & !POWER;
    pins.write(GPG1_DAT, others | if on { POWER } else { 0 });
    pins.sync();
}

/// Blanks the panel and takes its power and its link. `dsim` starts at [`BASE`], `pins` at
/// [`PINS_BASE`], and `delay` waits for microseconds. Leaves the power on if the
/// controller is stuck.
pub fn switch_off<R: Registers>(dsim: &mut R, pins: &mut R, delay: fn(u32)) -> bool {
    if !send(dsim, DISPLAY_OFF) {
        return false;
    }
    delay(BLANKING);
    set_power(pins, false);
    change(dsim, CLKCTRL, HS_CLOCK, 0);
    change(dsim, CLKCTRL, CLOCK_LANES, 0);
    change(dsim, CONFIG, LANES, 0);
    delay(DISCHARGE);
    true
}

fn change<R: Registers>(dsim: &mut R, offset: usize, clear: u32, set: u32) {
    let value = dsim.read(offset) & !clear;
    dsim.write(offset, value | set);
    dsim.sync();
}

/// Gives the panel its power back and shows the picture in the colours of
/// `gamma`, which takes about 0.4 s. A panel which has power only gets
/// "display on".
pub fn switch_on<R: Registers>(
    dsim: &mut R,
    pins: &mut R,
    gamma: &Gamma,
    delay: fn(u32),
) -> bool {
    let lost_power = pins.read(GPG1_DAT) & POWER == 0;
    if lost_power {
        // Not read back: a kernel which was reloaded while the screen was off
        // finds them off.
        set_power(pins, true);
        delay(LANES_AFTER_POWER);
        change(dsim, CONFIG, LANES, LANES);
        change(dsim, CLKCTRL, CLOCK_LANES, CLOCK_LANES);
        delay(START);
        change(dsim, CLKCTRL, HS_CLOCK, HS_CLOCK);
        delay(SETTLE);
        dsim.write(SWRST, FUNCTION_RESET);
        dsim.sync();
        delay(SETTLE);
    }
    send(dsim, DISPLAY_ON) && (!lost_power || restore_colours(dsim, gamma, delay))
}

/// The kinds of input, which are pressed and released independently.
pub const BUTTONS: u8 = 1 << 0;
pub const TOUCH: u8 = 1 << 1;

/// Decides when the screen is off.
pub struct Blank {
    /// Ticks without input, or 0 to leave the screen on.
    after: u64,
    used: u64,
    off: bool,
    /// The sources whose input only woke the screen and is still held.
    waking: u8,
}

impl Blank {
    pub const fn new(after: u64, now: u64) -> Self {
        Self {
            after,
            used: now,
            off: false,
            waking: 0,
        }
    }

    pub fn is_off(&self) -> bool {
        self.off
    }

    /// Takes the state of one source, `active` while something is pressed.
    /// Returns whether to ignore it, because it wakes or woke the screen; that
    /// includes letting go.
    pub fn input(&mut self, source: u8, active: bool, now: u64) -> bool {
        if active {
            self.used = now;
            if self.off {
                self.off = false;
                self.waking |= source;
            }
        }
        let ignore = self.waking & source != 0;
        if !active {
            self.waking &= !source;
        }
        ignore
    }

    /// Switches the screen on, as an input does.
    pub fn wake(&mut self, now: u64) {
        self.off = false;
        self.used = now;
    }

    pub fn tick(&mut self, now: u64) {
        if self.after != 0 && now - self.used >= self.after {
            self.off = true;
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::super::mock::Bank;
    use super::*;

    fn no_delay(_: u32) {}

    const GAMMA: Gamma = [0x83; 34];
    const EMPTY: u32 = HEADER_FIFO_EMPTY | PAYLOAD_FIFO_EMPTY;

    #[test]
    fn switches_off_by_command_and_power() {
        let mut dsim = Bank::with(&[
            (FIFOCTRL, HEADER_FIFO_EMPTY),
            (CLKCTRL, 0x91f8_0007),
            (CONFIG, 0x1660_707f),
        ]);
        let mut pins = Bank::with(&[(GPG1_DAT, 0x84)]);
        assert!(switch_off(&mut dsim, &mut pins, no_delay));
        assert_eq!(
            dsim.writes,
            [
                (PKTHDR, 0x2805),
                (CLKCTRL, 0x11f8_0007),
                (CLKCTRL, 0x1000_0007),
                (CONFIG, 0x1660_7060),
            ]
        );
        assert_eq!(pins.writes, [(GPG1_DAT, 0x80)]);
    }

    #[test]
    fn switches_on_with_power_and_a_new_link() {
        let mut dsim = Bank::with(&[
            (FIFOCTRL, EMPTY),
            (CLKCTRL, 0x1000_0007),
            (CONFIG, 0x1660_7060),
        ]);
        let mut pins = Bank::with(&[(GPG1_DAT, 0x80)]);
        assert!(switch_on(&mut dsim, &mut pins, &GAMMA, no_delay));
        assert_eq!(pins.writes, [(GPG1_DAT, 0x84)]);
        assert_eq!(
            dsim.writes[..5],
            [
                (CONFIG, 0x1660_707f),
                (CLKCTRL, 0x11f8_0007),
                (CLKCTRL, 0x91f8_0007),
                (SWRST, FUNCTION_RESET),
                (PKTHDR, 0x2905),
            ]
        );
        // The unlocking, the gamma values in nine words, and the rest.
        let headers: std::vec::Vec<u32> = dsim.writes[5..]
            .iter()
            .filter(|&&(offset, _)| offset == PKTHDR)
            .map(|&(_, header)| header)
            .collect();
        assert_eq!(
            headers,
            [0x339, 0x339, 0x339, 0x2239, 0x339, 0x239, 0x239]
        );
        let sent = dsim.writes.len();
        assert_eq!(sent, 5 + 7 + 3 + 9 + 1 + 2);
        // With power already there, only the command follows.
        assert!(switch_on(&mut dsim, &mut pins, &GAMMA, no_delay));
        assert_eq!((pins.writes.len(), dsim.writes.len()), (1, sent + 1));
    }

    #[test]
    fn reads_the_gamma_digits() {
        let gamma = parse_gamma(
            "83e3b09b989089898989898989898989898989898989898989898989898989898901",
        );
        assert_eq!((gamma[0], gamma[1], gamma[33]), (0x83, 0xe3, 0x01));
    }

    #[test]
    fn keeps_the_power_while_the_controller_is_stuck() {
        let mut dsim = Bank::default();
        let mut pins = Bank::with(&[(GPG1_DAT, 0x84)]);
        assert!(!switch_off(&mut dsim, &mut pins, no_delay));
        assert!(dsim.writes.is_empty() && pins.writes.is_empty());
    }

    #[test]
    fn goes_off_after_the_time_without_input() {
        let mut blank = Blank::new(100, 0);
        blank.tick(99);
        assert!(!blank.is_off());
        assert!(!blank.input(TOUCH, true, 99));
        blank.tick(198);
        assert!(!blank.is_off());
        blank.tick(199);
        assert!(blank.is_off());
    }

    #[test]
    fn the_input_which_wakes_is_ignored_until_let_go() {
        let mut blank = Blank::new(100, 0);
        blank.tick(100);
        assert!(!blank.input(BUTTONS, false, 101));
        assert!(blank.is_off());
        assert!(blank.input(TOUCH, true, 102));
        assert!(!blank.is_off());
        // Another source is not affected, and does not end the ignoring.
        assert!(!blank.input(BUTTONS, false, 103));
        assert!(blank.input(TOUCH, true, 104));
        assert!(blank.input(TOUCH, false, 105));
        assert!(!blank.input(TOUCH, true, 106));
    }

    #[test]
    fn zero_leaves_the_screen_on() {
        let mut blank = Blank::new(0, 0);
        blank.tick(u64::MAX);
        assert!(!blank.is_off());
    }
}
