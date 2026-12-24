//! I²C for the touch screen and the PMIC, polled.
//!
//! The touch controller is on I2C0, one of the classic controllers, not a
//! high-speed one: SDA GPB3.0, SCL GPB3.1, function 2. [`Controller`] drives it.
//! The S2MPS11 PMIC is on the high-speed controller HSI2C7 (SDA GPB2.2, SCL
//! GPB2.3); for its few bytes [`BitBang`] moves the pins itself and gives them
//! back afterwards.
//!
//! The pins, I2C0's clock gate (bit 6 of CLK_GATE_IP_PERIC), 400 kHz and the
//! SDA delay are those of Samsung's kernel. Assumption: the controller's clock
//! (aclk_66_peric) runs at 66 MHz as that kernel sets it, which gives 375 kHz.
//! A slower clock only slows the bus.
//!
//! Both take a `delay` which waits for the given number of microseconds.

use super::Registers;

pub const I2C0_BASE: usize = 0x12c6_0000;
/// CLK_GATE_IP_PERIC of the clock controller.
pub const CLOCK_GATE: usize = 0x1002_0950;
/// The pin controller of the GPB banks.
pub const PINS_BASE: usize = 0x1401_0000;

const GPB0: usize = 0x060;
const GPB2: usize = 0x0a0;
const GPB3: usize = 0x0c0;
/// Offsets in a GPIO bank.
const CON: usize = 0x0;
const DAT: usize = 0x4;
const PUD: usize = 0x8;
pub(super) const INPUT: u32 = 0;
const OUTPUT: u32 = 1;
pub(super) const PULL_UP: u32 = 3;

const CLOCK_GATE_I2C0: u32 = 1 << 6;

const IICCON: usize = 0x00;
const IICSTAT: usize = 0x04;
const IICADD: usize = 0x08;
const IICDS: usize = 0x0c;
const IICLC: usize = 0x10;

const CON_ACKNOWLEDGE: u32 = 1 << 7;
/// Without it, the pending bit does not work. The GIC need not enable the line.
const CON_INTERRUPT: u32 = 1 << 5;
/// Set when a byte is done; the bus waits until it is cleared.
const CON_PENDING: u32 = 1 << 4;
/// The clock divided by 16, then by 11.
const CON_BASE: u32 = CON_INTERRUPT | 10;
const STAT_MASTER_RECEIVE: u32 = 2 << 6;
const STAT_MASTER_TRANSMIT: u32 = 3 << 6;
/// Written: start (1) or stop (0). Read: bus busy.
const STAT_START_BUSY: u32 = 1 << 5;
const STAT_OUTPUT: u32 = 1 << 4;
const STAT_ARBITRATION_LOST: u32 = 1 << 3;
const STAT_NOT_ACKNOWLEDGED: u32 = 1 << 0;
/// The line filter and an SDA delay of 2.
const LINE_CONTROL: u32 = 0x06;

/// Longer than any byte or clock stretching should take.
const TIMEOUT_US: u32 = 10_000;
/// Half a period of the bit-banged clock: at most 100 kHz.
const HALF_PERIOD_US: u32 = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// No device answered, or it refused a byte.
    NoAcknowledge,
    Timeout,
    /// Something else holds the bus.
    ArbitrationLost,
}

pub trait I2c {
    /// Writes `out` to the 7-bit `address`, then reads `input` after a repeated
    /// start. Either may be empty; with both empty only the address is sent.
    fn transfer(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error>;
}

/// The S2MPS11 PMIC on the bus of [`BitBang::pmic`].
pub const PMIC_ADDRESS: u8 = 0x66;
const PMIC_RTC_CONTROL: u8 = 0x0b;
const PMIC_BT_CLOCK: u8 = 1 << 2;

/// Reads a register of the PMIC and writes what `change` makes of it, unless that
/// is the value it has. Returns whether it wrote.
pub fn pmic_update<I: I2c>(
    pmic: &mut I,
    register: u8,
    change: impl FnOnce(u8) -> u8,
) -> Result<bool, Error> {
    let mut old = [0];
    pmic.transfer(PMIC_ADDRESS, &[register], &mut old)?;
    let new = change(old[0]);
    if new == old[0] {
        return Ok(false);
    }
    pmic.transfer(PMIC_ADDRESS, &[register, new], &mut [])?;
    Ok(true)
}

/// Turns on the PMIC's 32 kHz output "BT" (clock 2 in the device tree), which the
/// Wi-Fi chip's power sequence needs: bit 2 of RTC_CTRL (0x0B), as in Samsung's
/// kernel and mainline. Returns whether it was off.
pub fn enable_wifi_clock<I: I2c>(pmic: &mut I) -> Result<bool, Error> {
    pmic_update(pmic, PMIC_RTC_CONTROL, |old| old | PMIC_BT_CLOCK)
}

pub(super) fn configure_pin<R: Registers>(
    registers: &mut R,
    bank: usize,
    pin: u32,
    function: u32,
    pull: u32,
) {
    set_field(registers, bank + PUD, pin * 2, 0x3, pull);
    set_field(registers, bank + CON, pin * 4, 0xf, function);
}

fn set_field<R: Registers>(registers: &mut R, offset: usize, shift: u32, mask: u32, value: u32) {
    let old = registers.read(offset);
    registers.write(offset, old & !(mask << shift) | value << shift);
}

/// The classic controller I2C0.
pub struct Controller<R, D> {
    registers: R,
    delay: D,
}

impl<R: Registers, D: FnMut(u32)> Controller<R, D> {
    /// Nothing is touched before [`Controller::init`].
    pub fn new(registers: R, delay: D) -> Self {
        Self { registers, delay }
    }

    /// Turns on the clock, frees a bus which a device still holds, connects the
    /// pins and sets the controller up. `clock_gate` starts at [`CLOCK_GATE`],
    /// `pins` at [`PINS_BASE`]. Power the touch controller first: unpowered, it
    /// may hold the bus lines low, and this then times out.
    pub fn init<C: Registers, P: Registers>(
        &mut self,
        clock_gate: &mut C,
        pins: &mut P,
    ) -> Result<(), Error> {
        let gates = clock_gate.read(0);
        clock_gate.write(0, gates | CLOCK_GATE_I2C0);
        clock_gate.sync();

        for pin in [0, 1] {
            configure_pin(pins, GPB3, pin, INPUT, PULL_UP);
        }
        let mut wire = Wire {
            pins: &mut *pins,
            delay: &mut self.delay,
            bank: GPB3,
            sda: 0,
            scl: 1,
        };
        let freed = wire.recover();
        for pin in [0, 1] {
            configure_pin(pins, GPB3, pin, 2, PULL_UP);
        }
        pins.sync();

        self.registers.write(IICSTAT, 0);
        self.registers.write(IICCON, CON_BASE | CON_ACKNOWLEDGE);
        self.registers.write(IICADD, 0x10);
        self.registers.write(IICLC, LINE_CONTROL);
        self.registers.sync();
        freed
    }

    fn message(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
        let writes = !out.is_empty() || input.is_empty();
        if writes {
            self.start(STAT_MASTER_TRANSMIT, address << 1, false)?;
            for &byte in out {
                self.registers.write(IICDS, u32::from(byte));
                self.resume(CON_BASE | CON_ACKNOWLEDGE)?;
                self.acknowledged()?;
            }
        }
        if !input.is_empty() {
            self.start(STAT_MASTER_RECEIVE, address << 1 | 1, writes)?;
            let count = input.len();
            for (index, slot) in input.iter_mut().enumerate() {
                // The last byte is not acknowledged, so that the device lets go.
                let acknowledge = if index + 1 < count {
                    CON_ACKNOWLEDGE
                } else {
                    0
                };
                self.resume(CON_BASE | acknowledge)?;
                *slot = self.registers.read(IICDS) as u8;
            }
        }
        Ok(())
    }

    fn start(&mut self, mode: u32, byte: u8, repeated: bool) -> Result<(), Error> {
        let control = CON_BASE | CON_ACKNOWLEDGE;
        self.registers.write(IICSTAT, mode | STAT_OUTPUT);
        self.registers.write(IICDS, u32::from(byte));
        // A repeated start waits until the pending bit is cleared. A first start
        // runs at once, so the bit must not be cleared after it.
        if !repeated {
            self.registers.write(IICCON, control);
        }
        self.registers
            .write(IICSTAT, mode | STAT_OUTPUT | STAT_START_BUSY);
        if repeated {
            self.registers.write(IICCON, control);
        }
        self.wait(IICCON, CON_PENDING, CON_PENDING)?;
        if self.registers.read(IICSTAT) & STAT_ARBITRATION_LOST != 0 {
            return Err(Error::ArbitrationLost);
        }
        self.acknowledged()
    }

    /// Clears the pending bit and waits for the next byte.
    fn resume(&mut self, control: u32) -> Result<(), Error> {
        self.registers.write(IICCON, control);
        self.wait(IICCON, CON_PENDING, CON_PENDING)
    }

    fn acknowledged(&self) -> Result<(), Error> {
        if self.registers.read(IICSTAT) & STAT_NOT_ACKNOWLEDGED != 0 {
            return Err(Error::NoAcknowledge);
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), Error> {
        let status = self.registers.read(IICSTAT);
        self.registers.write(IICSTAT, status & !STAT_START_BUSY);
        self.registers.write(IICCON, CON_BASE | CON_ACKNOWLEDGE);
        let stopped = self.wait(IICSTAT, STAT_START_BUSY, 0);
        if stopped.is_err() {
            self.registers.write(IICSTAT, 0);
        }
        stopped
    }

    fn wait(&mut self, register: usize, mask: u32, value: u32) -> Result<(), Error> {
        for _ in 0..TIMEOUT_US {
            if self.registers.read(register) & mask == value {
                return Ok(());
            }
            (self.delay)(1);
        }
        Err(Error::Timeout)
    }
}

impl<R: Registers, D: FnMut(u32)> I2c for Controller<R, D> {
    fn transfer(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
        self.wait(IICSTAT, STAT_START_BUSY, 0)?;
        let result = self.message(address, out, input);
        let stopped = self.stop();
        result.and(stopped)
    }
}

/// An I²C master on two GPIOs.
pub struct BitBang<P, D> {
    pins: P,
    delay: D,
    bank: usize,
    sda: u32,
    scl: u32,
}

impl<P: Registers, D: FnMut(u32)> BitBang<P, D> {
    /// The PMIC's bus. `pins` starts at [`PINS_BASE`].
    pub fn pmic(pins: P, delay: D) -> Self {
        Self { pins, delay, bank: GPB2, sda: 2, scl: 3 }
    }

    /// The bus of the MAX77803, with the USB switch: SDA GPB3.6, SCL GPB3.7, as in
    /// Samsung's kernel. `pins` starts at [`PINS_BASE`].
    pub fn max77803(pins: P, delay: D) -> Self {
        Self { pins, delay, bank: GPB3, sda: 6, scl: 7 }
    }

    /// The MAX17050-type fuel gauge: SDA GPB0.3, SCL GPB0.4. `pins` starts at
    /// [`PINS_BASE`].
    pub fn fuel_gauge(pins: P, delay: D) -> Self {
        Self { pins, delay, bank: GPB0, sda: 3, scl: 4 }
    }
}

impl<P: Registers, D: FnMut(u32)> I2c for BitBang<P, D> {
    fn transfer(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
        let bank = self.bank;
        let functions = self.pins.read(bank + CON);
        let pulls = self.pins.read(bank + PUD);
        let mut wire = Wire {
            pins: &mut self.pins,
            delay: &mut self.delay,
            bank,
            sda: self.sda,
            scl: self.scl,
        };
        for pin in [wire.sda, wire.scl] {
            configure_pin(wire.pins, wire.bank, pin, INPUT, PULL_UP);
        }
        let result = wire
            .recover()
            .and_then(|()| wire.message(address, out, input));
        let stopped = wire.stop();
        self.pins.write(bank + PUD, pulls);
        self.pins.write(bank + CON, functions);
        self.pins.sync();
        result.and(stopped)
    }
}

/// Open-drain lines: a pin is an input to release it and an output of 0 to pull
/// it down. Neither line is ever driven high.
struct Wire<'a, P, D> {
    pins: &'a mut P,
    delay: &'a mut D,
    bank: usize,
    sda: u32,
    scl: u32,
}

impl<P: Registers, D: FnMut(u32)> Wire<'_, P, D> {
    fn release(&mut self, pin: u32) {
        set_field(self.pins, self.bank + CON, pin * 4, 0xf, INPUT);
    }

    fn pull_low(&mut self, pin: u32) {
        // Before and after: the latch may not take a value while an input.
        set_field(self.pins, self.bank + DAT, pin, 1, 0);
        set_field(self.pins, self.bank + CON, pin * 4, 0xf, OUTPUT);
        set_field(self.pins, self.bank + DAT, pin, 1, 0);
        self.pins.sync();
    }

    fn set(&mut self, pin: u32, high: bool) {
        if high {
            self.release(pin);
        } else {
            self.pull_low(pin);
        }
    }

    fn level(&self, pin: u32) -> bool {
        self.pins.read(self.bank + DAT) & 1 << pin != 0
    }

    fn half_period(&mut self) {
        (self.delay)(HALF_PERIOD_US);
    }

    /// Releases SCL and waits while a device stretches the clock.
    fn raise_clock(&mut self) -> Result<(), Error> {
        self.release(self.scl);
        for _ in 0..TIMEOUT_US {
            if self.level(self.scl) {
                self.half_period();
                return Ok(());
            }
            (self.delay)(1);
        }
        Err(Error::Timeout)
    }

    /// Clocks one bit out, or in when `out` is true and the device drives SDA.
    fn bit(&mut self, out: bool) -> Result<bool, Error> {
        self.set(self.sda, out);
        self.half_period();
        self.raise_clock()?;
        let level = self.level(self.sda);
        self.pull_low(self.scl);
        Ok(level)
    }

    /// A start, or a repeated start.
    fn start(&mut self) -> Result<(), Error> {
        self.release(self.sda);
        self.half_period();
        self.raise_clock()?;
        if !self.level(self.sda) {
            return Err(Error::ArbitrationLost);
        }
        self.pull_low(self.sda);
        self.half_period();
        self.pull_low(self.scl);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), Error> {
        self.pull_low(self.scl);
        self.pull_low(self.sda);
        self.half_period();
        let raised = self.raise_clock();
        self.release(self.sda);
        self.half_period();
        raised
    }

    /// Clocks until a device which was interrupted within a byte releases SDA.
    fn recover(&mut self) -> Result<(), Error> {
        self.release(self.sda);
        self.raise_clock()?;
        for _ in 0..9 {
            if self.level(self.sda) {
                return Ok(());
            }
            self.pull_low(self.scl);
            self.half_period();
            self.raise_clock()?;
        }
        self.stop()?;
        if self.level(self.sda) {
            Ok(())
        } else {
            Err(Error::Timeout)
        }
    }

    fn send(&mut self, byte: u8) -> Result<(), Error> {
        for shift in (0..8).rev() {
            self.bit(byte >> shift & 1 != 0)?;
        }
        if self.bit(true)? {
            return Err(Error::NoAcknowledge);
        }
        Ok(())
    }

    fn receive(&mut self, acknowledge: bool) -> Result<u8, Error> {
        let mut byte = 0;
        for _ in 0..8 {
            byte = byte << 1 | u8::from(self.bit(true)?);
        }
        self.bit(!acknowledge)?;
        Ok(byte)
    }

    fn message(&mut self, address: u8, out: &[u8], input: &mut [u8]) -> Result<(), Error> {
        if !out.is_empty() || input.is_empty() {
            self.start()?;
            self.send(address << 1)?;
            for &byte in out {
                self.send(byte)?;
            }
        }
        if !input.is_empty() {
            self.start()?;
            self.send(address << 1 | 1)?;
            let count = input.len();
            for (index, slot) in input.iter_mut().enumerate() {
                *slot = self.receive(index + 1 < count)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::super::mock::Bank;
    use super::*;

    const DEVICE: u8 = 0x20;

    /// I2C0 with one device behind it, which holds the bus while a byte is pending.
    #[derive(Default)]
    struct Hardware {
        control: u32,
        status: u32,
        data: u8,
        pending: bool,
        start: bool,
        stop: bool,
        dead: bool,
        written: Vec<u8>,
        replies: Vec<u8>,
        /// Whether the master acknowledged each byte which it received.
        acknowledged: Vec<bool>,
        events: Vec<&'static str>,
    }

    impl Hardware {
        fn address(&mut self) {
            self.start = false;
            self.events.push("start");
            let absent = self.data >> 1 != DEVICE;
            self.status = self.status & !STAT_NOT_ACKNOWLEDGED | u32::from(absent);
            self.status |= STAT_START_BUSY;
            self.pending = !self.dead;
        }

        fn byte(&mut self) {
            if self.status & (3 << 6) == STAT_MASTER_TRANSMIT {
                self.written.push(self.data);
            } else {
                self.data = self.replies.remove(0);
                self.acknowledged.push(self.control & CON_ACKNOWLEDGE != 0);
            }
            self.pending = true;
        }
    }

    impl Registers for Hardware {
        fn read(&self, offset: usize) -> u32 {
            match offset {
                IICCON => self.control | u32::from(self.pending) * CON_PENDING,
                IICSTAT => self.status,
                IICDS => u32::from(self.data),
                _ => 0,
            }
        }

        fn write(&mut self, offset: usize, value: u32) {
            match offset {
                IICCON => {
                    self.control = value & !CON_PENDING;
                    if value & CON_PENDING == 0 && self.pending {
                        self.pending = false;
                        if self.stop {
                            self.stop = false;
                            self.status &= !STAT_START_BUSY;
                            self.events.push("stop");
                        } else if self.start {
                            self.address();
                        } else {
                            self.byte();
                        }
                    }
                }
                IICSTAT => {
                    let busy = self.status & STAT_START_BUSY;
                    let not_acknowledged = self.status & STAT_NOT_ACKNOWLEDGED;
                    self.status = value & !STAT_START_BUSY | busy | not_acknowledged;
                    if value & STAT_OUTPUT == 0 {
                        self.status = 0;
                    } else if value & STAT_START_BUSY != 0 {
                        (self.start, self.stop) = (true, false);
                        if !self.pending {
                            self.address();
                        }
                    } else if busy != 0 {
                        // What is set when the pending bit is cleared counts.
                        (self.start, self.stop) = (false, true);
                    }
                }
                IICDS => self.data = value as u8,
                _ => {}
            }
        }
    }

    fn controller(hardware: Hardware) -> Controller<Hardware, fn(u32)> {
        Controller::new(hardware, |_| {})
    }

    #[test]
    fn writes_then_reads_after_a_repeated_start() {
        let mut bus = controller(Hardware {
            replies: [1, 2, 3].into(),
            ..Hardware::default()
        });
        let mut input = [0; 3];
        assert_eq!(bus.transfer(DEVICE, &[0xe9, 7], &mut input), Ok(()));
        assert_eq!(input, [1, 2, 3]);
        assert_eq!(bus.registers.written, [0xe9, 7]);
        assert_eq!(bus.registers.acknowledged, [true, true, false]);
        assert_eq!(bus.registers.events, ["start", "start", "stop"]);
        assert_eq!(bus.registers.status & STAT_START_BUSY, 0);
    }

    #[test]
    fn a_missing_device_stops_the_transfer() {
        let mut bus = controller(Hardware::default());
        assert_eq!(
            bus.transfer(0x21, &[0xe9], &mut [0]),
            Err(Error::NoAcknowledge)
        );
        assert!(bus.registers.written.is_empty());
        assert_eq!(bus.registers.events, ["start", "stop"]);
    }

    #[test]
    fn a_byte_which_never_finishes_times_out_and_releases_the_output() {
        let mut bus = controller(Hardware {
            dead: true,
            ..Hardware::default()
        });
        assert_eq!(bus.transfer(DEVICE, &[0], &mut []), Err(Error::Timeout));
        assert_eq!(bus.registers.status, 0);
    }

    #[test]
    fn init_turns_on_the_clock_and_connects_the_pins() {
        let mut bus = Controller::new(Bank::default(), |_| {});
        let mut gate = Bank::with(&[(0, 0x1000)]);
        // Both lines high.
        let mut pins = Bank::with(&[(GPB3 + DAT, 0x3), (GPB3 + CON, 0x2200_0000)]);
        assert_eq!(bus.init(&mut gate, &mut pins), Ok(()));
        assert_eq!(gate.value(0), 0x1040);
        assert_eq!(pins.value(GPB3 + CON), 0x2200_0022);
        assert_eq!(pins.value(GPB3 + PUD), 0xf);
    }

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    enum Phase {
        #[default]
        Idle,
        Address,
        Write,
        Read,
    }

    /// The GPB2 pins with a register device on SDA (2) and SCL (3), 0x66.
    struct Lines {
        functions: u32,
        pulls: u32,
        latch: u32,
        stretched: bool,
        /// The device pulls SDA low.
        holds_data: bool,
        phase: Phase,
        bits: u8,
        shift: u8,
        first_written: bool,
        master_acknowledged: bool,
        pointer: u8,
        memory: [u8; 256],
        stops: u32,
    }

    impl Lines {
        fn new() -> Self {
            Self {
                // HSI2C7, pulled up; the latches are set, to catch a driven 1.
                functions: 0x3300,
                pulls: 0xf0,
                latch: 0xc,
                stretched: false,
                holds_data: false,
                phase: Phase::Idle,
                bits: 0,
                shift: 0,
                first_written: false,
                master_acknowledged: false,
                pointer: 0,
                memory: [0; 256],
                stops: 0,
            }
        }

        fn pulled_low(&self, pin: u32) -> bool {
            self.functions >> (pin * 4) & 0xf == 1 && self.latch & 1 << pin == 0
        }

        fn data(&self) -> bool {
            !self.pulled_low(2) && !self.holds_data
        }

        fn clock(&self) -> bool {
            !self.pulled_low(3) && !self.stretched
        }

        fn drive_reply(&mut self, bit: u8) {
            self.holds_data = self.memory[usize::from(self.pointer)] >> bit & 1 == 0;
        }

        fn rising(&mut self) {
            if self.phase == Phase::Idle {
                return;
            }
            if self.bits < 8 && self.phase != Phase::Read {
                self.shift = self.shift << 1 | u8::from(self.data());
            }
            if self.bits == 8 && self.phase == Phase::Read {
                self.master_acknowledged = !self.data();
            }
            self.bits += 1;
        }

        fn falling(&mut self) {
            match (self.bits, self.phase) {
                (_, Phase::Idle) => {}
                (8, Phase::Address) if self.shift >> 1 != 0x66 => self.phase = Phase::Idle,
                (8, Phase::Address | Phase::Write) => self.holds_data = true,
                (8, Phase::Read) => self.holds_data = false,
                (9, phase) => {
                    self.holds_data = false;
                    self.bits = 0;
                    match phase {
                        Phase::Address if self.shift & 1 != 0 => self.phase = Phase::Read,
                        Phase::Address => {
                            self.phase = Phase::Write;
                            self.first_written = false;
                        }
                        Phase::Write if !self.first_written => {
                            self.pointer = self.shift;
                            self.first_written = true;
                        }
                        Phase::Write => {
                            self.memory[usize::from(self.pointer)] = self.shift;
                            self.pointer += 1;
                        }
                        _ if self.master_acknowledged => self.pointer += 1,
                        _ => self.phase = Phase::Idle,
                    }
                    if self.phase == Phase::Read {
                        self.drive_reply(7);
                    }
                }
                (bits, Phase::Read) if bits > 0 => self.drive_reply(7 - bits),
                _ => {}
            }
        }
    }

    impl Registers for &mut Lines {
        fn read(&self, offset: usize) -> u32 {
            match offset - GPB2 {
                CON => self.functions,
                PUD => self.pulls,
                _ => u32::from(self.data()) << 2 | u32::from(self.clock()) << 3,
            }
        }

        fn write(&mut self, offset: usize, value: u32) {
            let (data, clock) = (self.data(), self.clock());
            match offset - GPB2 {
                CON => self.functions = value,
                PUD => self.pulls = value,
                _ => self.latch = value,
            }
            for pin in [2, 3] {
                let driven_high =
                    self.functions >> (pin * 4) & 0xf == 1 && self.latch & 1 << pin != 0;
                assert!(!driven_high, "an open-drain line was driven high");
            }
            if clock && self.clock() && data != self.data() {
                if data {
                    self.phase = Phase::Address;
                    self.bits = 0;
                    self.holds_data = false;
                } else {
                    self.phase = Phase::Idle;
                    self.stops += 1;
                }
            } else if !clock && self.clock() {
                self.rising();
            } else if clock && !self.clock() {
                self.falling();
            }
        }
    }

    #[test]
    fn bit_bangs_register_writes_and_reads_and_gives_the_pins_back() {
        let mut lines = Lines::new();
        lines.memory[0x54] = 0xa5;
        let mut bus = BitBang::pmic(&mut lines, |_| {});
        let mut input = [0; 2];
        assert_eq!(bus.transfer(0x66, &[0x5c, 0xd6, 0x3c], &mut []), Ok(()));
        assert_eq!(bus.transfer(0x66, &[0x54], &mut input), Ok(()));
        assert_eq!(input, [0xa5, 0]);
        assert_eq!(bus.transfer(0x10, &[0], &mut []), Err(Error::NoAcknowledge));
        assert_eq!((lines.memory[0x5c], lines.memory[0x5d]), (0xd6, 0x3c));
        assert_eq!((lines.functions, lines.pulls), (0x3300, 0xf0));
        assert!(lines.stops >= 3);
    }

    #[test]
    fn turns_on_the_wifi_clock_beside_the_others() {
        let mut lines = Lines::new();
        lines.memory[0x0b] = 0x01;
        let mut bus = BitBang::pmic(&mut lines, |_| {});
        assert_eq!(enable_wifi_clock(&mut bus), Ok(true));
        assert_eq!(enable_wifi_clock(&mut bus), Ok(false));
        assert_eq!(lines.memory[0x0b], 0x05);
    }

    #[test]
    fn bit_bang_frees_a_held_data_line() {
        let mut lines = Lines::new();
        // Reset within a byte of zeros which it was sending.
        lines.phase = Phase::Read;
        lines.bits = 3;
        lines.holds_data = true;
        lines.memory[1] = 9;
        let mut input = [0];
        assert_eq!(
            BitBang::pmic(&mut lines, |_| {}).transfer(0x66, &[1], &mut input),
            Ok(())
        );
        assert_eq!(input, [9]);
    }

    #[test]
    fn a_clock_held_low_times_out() {
        let mut lines = Lines::new();
        lines.stretched = true;
        assert_eq!(
            BitBang::pmic(&mut lines, |_| {}).transfer(0x66, &[1], &mut []),
            Err(Error::Timeout)
        );
        assert_eq!(lines.functions, 0x3300);
    }
}
