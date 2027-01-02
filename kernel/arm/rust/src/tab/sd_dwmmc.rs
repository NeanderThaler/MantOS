//! The DesignWare Mobile Storage controllers of the Exynos 5420 ("dw_mmc"),
//! polled, without DMA or interrupts: reset, clocks, commands and data through
//! the FIFO. What the commands mean is up to the driver above, for the SD memory
//! card [`super`], later SDIO.
//!
//! The internal eMMC sits behind a controller of the same kind. [`Slot`] names
//! the only two which can be driven, and outside tests [`DwMmc::new`] is the
//! only constructor, so the eMMC's registers are out of reach.
//!
//! Nothing is expected from the bootloader: the controller is clocked from the
//! 24 MHz crystal, halved in the controller, so the card clock is at most
//! 12 MHz. Only [`DwMmc::set_fast_clock`] uses the MPLL, if it is running. Pins
//! and power of the slot are the caller's business.

use super::super::{Mmio, Registers};

/// The controllers which may be driven. The eMMC's, at 0x1220_0000, is not one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slot {
    /// `mmc_2`, the microSD card.
    MicroSd,
    /// `mmc_1`, the SDIO slot of the Wi-Fi chip.
    Wifi,
}

impl Slot {
    const fn base(self) -> usize {
        match self {
            Slot::MicroSd => 0x1222_0000,
            Slot::Wifi => 0x1221_0000,
        }
    }

    const fn channel(self) -> u32 {
        match self {
            Slot::MicroSd => 2,
            Slot::Wifi => 1,
        }
    }
}

const CMU_BASE: usize = 0x1001_0000;
// Clock management unit. Only the fields of the slot's controller are changed.
pub(super) const SRC_FSYS: usize = 0x1_0244;
pub(super) const SRC_MASK_FSYS: usize = 0x1_0340;
pub(super) const DIV_FSYS1: usize = 0x1_054c;
pub(super) const GATE_TOP_SCLK_FSYS: usize = 0x1_0840;
pub(super) const GATE_IP_FSYS: usize = 0x1_0944;
pub(super) const MPLL_CON0: usize = 0x1_0180;
pub(super) const SRC_TOP6: usize = 0x1_0218;
/// The MPLL is switched on and locked.
pub(super) const PLL_RUNNING: u32 = 1 << 31 | 1 << 29;
/// The clock source of MMC controllers in `SRC_FSYS` which is the MPLL.
const SOURCE_MPLL: u32 = 3;

pub(super) const CTRL: usize = 0x00;
const PWREN: usize = 0x04;
pub(super) const CLKDIV: usize = 0x08;
const CLKSRC: usize = 0x0c;
const CLKENA: usize = 0x10;
const TMOUT: usize = 0x14;
pub(super) const CTYPE: usize = 0x18;
const BLKSIZ: usize = 0x1c;
const BYTCNT: usize = 0x20;
const INTMASK: usize = 0x24;
pub(super) const CMDARG: usize = 0x28;
pub(super) const CMD: usize = 0x2c;
pub(super) const RESP0: usize = 0x30;
pub(super) const RINTSTS: usize = 0x44;
pub(super) const STATUS: usize = 0x48;
const TCBCNT: usize = 0x5c;
const TBBCNT: usize = 0x60;
pub(super) const VERID: usize = 0x6c;
pub(super) const HCON: usize = 0x70;
const UHS_REG: usize = 0x74;
const BMOD: usize = 0x80;
const CLKSEL: usize = 0x9c;
const CDTHRCTL: usize = 0x100;
// The memory protection unit, which only the Wi-Fi slot's controller has.
const MPSBEGIN0: usize = 0x1200;
const MPSEND0: usize = 0x1204;
const MPSCTRL0: usize = 0x120c;
/// Valid; secure and non-secure read and write, as Samsung's kernel sets it.
const MPSCTRL_OPEN: u32 = 0xf1;

/// Controller, FIFO and DMA reset.
pub(super) const CTRL_RESETS: u32 = 7;
const CTRL_FIFO_RESET: u32 = 1 << 1;
/// Divides the 24 MHz by two and drives the card's lines 180 degrees late.
const CLKSEL_HALF: u32 = 0x0102_0000;
/// The clock which the card clock divider gets.
pub(super) const INPUT_HZ: u32 = 12_000_000;

const CMD_RESPONSE: u32 = 1 << 6;
const CMD_LONG: u32 = 1 << 7;
const CMD_CHECK_CRC: u32 = 1 << 8;
const CMD_DATA: u32 = 1 << 9;
pub(super) const CMD_WRITE: u32 = 1 << 10;
const CMD_WAIT_DATA: u32 = 1 << 13;
const CMD_STOP: u32 = 1 << 14;
pub(super) const CMD_SEND_INIT: u32 = 1 << 15;
pub(super) const CMD_UPDATE_CLOCK: u32 = 1 << 21;
const CMD_USE_HOLD: u32 = 1 << 29;
pub(super) const CMD_START: u32 = 1 << 31;

const INT_RESPONSE_ERROR: u32 = 1 << 1;
pub(super) const INT_COMMAND_DONE: u32 = 1 << 2;
pub(super) const INT_DATA_OVER: u32 = 1 << 3;
const INT_RESPONSE_CRC: u32 = 1 << 6;
pub(super) const INT_DATA_CRC: u32 = 1 << 7;
pub(super) const INT_RESPONSE_TIMEOUT: u32 = 1 << 8;
const INT_DATA_TIMEOUT: u32 = 1 << 9;
const INT_HOST_TIMEOUT: u32 = 1 << 10;
const INT_FIFO_OVERRUN: u32 = 1 << 11;
const INT_LOCKED_WRITE: u32 = 1 << 12;
const INT_START_BIT: u32 = 1 << 13;
const INT_END_BIT: u32 = 1 << 15;
const COMMAND_ERRORS: u32 =
    INT_RESPONSE_ERROR | INT_RESPONSE_CRC | INT_RESPONSE_TIMEOUT | INT_LOCKED_WRITE;
const DATA_ERRORS: u32 = INT_DATA_CRC
    | INT_DATA_TIMEOUT
    | INT_HOST_TIMEOUT
    | INT_FIFO_OVERRUN
    | INT_LOCKED_WRITE
    | INT_START_BIT
    | INT_END_BIT;

const STATUS_FIFO_EMPTY: u32 = 1 << 2;
const STATUS_FIFO_FULL: u32 = 1 << 3;
const STATUS_BUSY: u32 = 1 << 9;

// Microseconds.
const CONTROLLER_TIMEOUT: u32 = 100_000;
const BUSY_TIMEOUT: u32 = 1_000_000;
const DATA_TIMEOUT: u32 = 500_000;

/// What did not happen in time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wait {
    Reset,
    ClockUpdate,
    Command,
    /// The card held its data line 0 low.
    Busy,
    Data,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MmcError {
    Timeout(Wait),
    /// No or a broken response; `status` holds the controller's error bits.
    Command {
        command: u8,
        status: u32,
    },
    /// The caller did not accept the response which precedes the data.
    Response {
        command: u8,
        response: u32,
    },
    /// The data transfer failed, with these bits of the raw interrupt status.
    Data(u32),
    /// A controller or a transfer size which this driver cannot handle.
    Unsupported,
}

impl MmcError {
    /// Whether the card did not answer at all, as to a command it does not know.
    pub fn is_no_response(self) -> bool {
        matches!(self, MmcError::Command { status, .. } if status == INT_RESPONSE_TIMEOUT)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Response {
    None,
    /// 48 bits with a CRC: R1, R5, R6, R7.
    Short,
    /// 48 bits without: R3, R4.
    Unchecked,
    /// 136 bits: R2.
    Long,
}

impl Response {
    const fn flags(self) -> u32 {
        match self {
            Response::None => 0,
            Response::Short => CMD_RESPONSE | CMD_CHECK_CRC,
            Response::Unchecked => CMD_RESPONSE,
            Response::Long => CMD_RESPONSE | CMD_LONG | CMD_CHECK_CRC,
        }
    }
}

/// The bytes of a data transfer.
pub enum Data<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

impl<'a> Data<'a> {
    pub fn len(&self) -> usize {
        match self {
            Data::Read(buffer) => buffer.len(),
            Data::Write(buffer) => buffer.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The first `middle` bytes and the rest.
    pub fn split_at(self, middle: usize) -> (Data<'a>, Data<'a>) {
        match self {
            Data::Read(buffer) => {
                let (first, rest) = buffer.split_at_mut(middle);
                (Data::Read(first), Data::Read(rest))
            }
            Data::Write(buffer) => {
                let (first, rest) = buffer.split_at(middle);
                (Data::Write(first), Data::Write(rest))
            }
        }
    }
}

pub struct DwMmc<R, C> {
    host: R,
    cmu: R,
    /// Microseconds, wrapping at 2^32.
    now: C,
    slot: Slot,
    /// Offset of the FIFO and the 32-bit words per FIFO entry.
    fifo: usize,
    lanes: usize,
    /// The clock which the card clock divider gets.
    input_hz: u32,
    /// The next command is preceded by the 80 initialization clocks.
    send_init: bool,
}

impl<C: FnMut() -> u32> DwMmc<Mmio, C> {
    /// Touches nothing. `now` counts microseconds and may wrap.
    ///
    /// # Safety
    /// The device registers must be mapped at their physical addresses, and
    /// nothing else may use the slot's controller or its clock fields.
    pub unsafe fn new(slot: Slot, now: C) -> Self {
        // SAFETY: Promised by the caller.
        let (host, cmu) = unsafe { (Mmio::new(slot.base()), Mmio::new(CMU_BASE)) };
        Self::with(host, cmu, slot, now)
    }
}

impl<R: Registers, C: FnMut() -> u32> DwMmc<R, C> {
    /// Private, so that no other controller can be passed in.
    fn with(host: R, cmu: R, slot: Slot, now: C) -> Self {
        Self {
            host,
            cmu,
            now,
            slot,
            fifo: 0x200,
            lanes: 1,
            input_hz: INPUT_HZ,
            send_init: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn mock(host: R, cmu: R, slot: Slot, now: C) -> Self {
        Self::with(host, cmu, slot, now)
    }

    #[cfg(test)]
    pub(crate) fn registers(&mut self) -> (&mut R, &mut R) {
        (&mut self.host, &mut self.cmu)
    }

    pub fn micros(&mut self) -> u32 {
        (self.now)()
    }

    pub fn delay(&mut self, micros: u32) {
        let start = self.micros();
        while self.micros().wrapping_sub(start) < micros {
            core::hint::spin_loop();
        }
    }

    /// Starts the clocks and brings the controller to a known state: one data
    /// line, card clock off.
    pub fn reset(&mut self) -> Result<(), MmcError> {
        self.start_clocks();
        self.host.write(CTRL, CTRL_RESETS);
        self.host.sync();
        self.wait(CONTROLLER_TIMEOUT, Wait::Reset, |host| {
            host.read(CTRL) & CTRL_RESETS == 0
        })?;
        for (register, value) in [
            (CTRL, 0),
            (INTMASK, 0),
            (BMOD, 1),
            (RINTSTS, u32::MAX),
            (TMOUT, u32::MAX),
            (CTYPE, 0),
            (UHS_REG, 0),
            (CLKSEL, CLKSEL_HALF),
            (CLKENA, 0),
            (CLKSRC, 0),
            (PWREN, 1),
        ] {
            self.host.write(register, value);
        }
        // Without this, data does not pass from the non-secure world.
        if self.slot == Slot::Wifi {
            self.host.write(MPSBEGIN0, 0);
            self.host.write(MPSEND0, u32::MAX);
            self.host.write(MPSCTRL0, MPSCTRL_OPEN);
        }
        self.lanes = match self.host.read(HCON) >> 7 & 7 {
            1 => 1,
            2 => 2,
            _ => return Err(MmcError::Unsupported),
        };
        // The FIFO moved in version 2.40a of the controller.
        if self.host.read(VERID) & 0xffff >= 0x240a {
            self.fifo = 0x200;
            self.host.write(CDTHRCTL, 0);
        } else {
            self.fifo = 0x100;
        }
        self.send_init = true;
        Ok(())
    }

    /// Sets the card clock to at most `hertz` and returns what it is now.
    pub fn set_clock(&mut self, hertz: u32) -> Result<u32, MmcError> {
        let input = self.input_hz;
        let divider = if hertz >= input {
            0
        } else {
            input.div_ceil(2 * hertz.max(1)).min(255)
        };
        for (register, value) in [(CLKENA, 0), (CLKDIV, divider), (CLKENA, 1)] {
            self.update_clock(register, value)?;
        }
        Ok(input / (2 * divider).max(1))
    }

    /// Like [`set_clock`](Self::set_clock), but divides the MPLL instead of the
    /// crystal. Without a running MPLL it stays with the crystal.
    pub fn set_fast_clock(&mut self, hertz: u32) -> Result<u32, MmcError> {
        let pll = self.cmu.read(MPLL_CON0);
        let (m, p, s) = (pll >> 16 & 0x3ff, pll >> 8 & 0x3f, pll & 7);
        if pll & PLL_RUNNING != PLL_RUNNING || p == 0 || self.cmu.read(SRC_TOP6) & 1 == 0 {
            return self.set_clock(hertz);
        }
        let pll_hz = 24_000_000 * u64::from(m) / u64::from(p << s);
        // CLKSEL halves the result once more.
        let divider = pll_hz.div_ceil(2 * u64::from(hertz.max(1))).clamp(1, 1024) as u32;
        self.update_clock(CLKENA, 0)?;
        let channel = self.slot.channel();
        let source = 8 + 4 * channel;
        let shift = 10 * channel;
        update(&mut self.cmu, DIV_FSYS1, 0x3ff << shift, (divider - 1) << shift);
        update(&mut self.cmu, SRC_FSYS, 7 << source, SOURCE_MPLL << source);
        self.cmu.sync();
        self.delay(10);
        self.input_hz = (pll_hz / u64::from(2 * divider)) as u32;
        self.set_clock(hertz)
    }

    /// Goes back to the crystal after [`set_fast_clock`](Self::set_fast_clock)
    /// and sets the card clock to at most `hertz`.
    pub fn set_crystal_clock(&mut self, hertz: u32) -> Result<u32, MmcError> {
        self.update_clock(CLKENA, 0)?;
        self.start_clocks();
        self.set_clock(hertz)
    }

    fn update_clock(&mut self, register: usize, value: u32) -> Result<(), MmcError> {
        self.host.write(register, value);
        self.host.write(CMDARG, 0);
        self.start(CMD_UPDATE_CLOCK | CMD_WAIT_DATA)
    }

    /// Uses four data lines. Tell the card first.
    pub fn use_four_lines(&mut self) {
        self.host.write(CTYPE, 1);
    }

    /// Sends a command without data, once the card is not busy, and returns the
    /// first word of the response.
    pub fn command(
        &mut self,
        command: u8,
        argument: u32,
        response: Response,
    ) -> Result<u32, MmcError> {
        self.wait_not_busy()?;
        self.issue(command, argument, response.flags() | CMD_WAIT_DATA)
    }

    /// Like [`command`](Self::command), for a command which ends a transfer: it
    /// waits neither for the card nor for the data.
    pub fn abort(
        &mut self,
        command: u8,
        argument: u32,
        response: Response,
    ) -> Result<u32, MmcError> {
        self.issue(command, argument, response.flags() | CMD_STOP)
    }

    /// The whole response to the last command with [`Response::Long`], lowest
    /// bits first.
    pub fn long_response(&self) -> [u32; 4] {
        [0, 4, 8, 12].map(|offset| self.host.read(RESP0 + offset))
    }

    /// The raw interrupt status, the status and the data byte counts of the
    /// card and of the FIFO, to see where a transfer stopped.
    pub fn state(&self) -> [u32; 4] {
        [RINTSTS, STATUS, TCBCNT, TBBCNT].map(|offset| self.host.read(offset))
    }

    /// Sends a command with a 48-bit response and moves `data` in blocks of
    /// `block_size` bytes, of which the length must be a multiple. The data
    /// moves only if `accept` takes the response. Returns the response.
    ///
    /// After an error, `data` may be changed in part and the card may still be
    /// in the transfer; end it with [`abort`](Self::abort).
    pub fn transfer(
        &mut self,
        command: u8,
        argument: u32,
        block_size: usize,
        data: Data<'_>,
        accept: impl FnOnce(u32) -> bool,
    ) -> Result<u32, MmcError> {
        let length = data.len();
        let direction = match data {
            Data::Read(_) => 0,
            Data::Write(_) => CMD_WRITE,
        };
        if block_size == 0 || block_size > 0xffff || length == 0 || length % block_size != 0 {
            return Err(MmcError::Unsupported);
        }
        let bytes = u32::try_from(length).map_err(|_| MmcError::Unsupported)?;
        self.host.write(CTRL, CTRL_FIFO_RESET);
        self.wait(CONTROLLER_TIMEOUT, Wait::Reset, |host| {
            host.read(CTRL) & CTRL_FIFO_RESET == 0
        })?;
        self.wait_not_busy()?;
        self.host.write(BLKSIZ, block_size as u32);
        self.host.write(BYTCNT, bytes);
        let flags = Response::Short.flags() | CMD_WAIT_DATA | CMD_DATA | direction;
        let response = self.issue(command, argument, flags)?;
        if !accept(response) {
            return Err(MmcError::Response { command, response });
        }
        self.move_data(data)?;
        Ok(response)
    }

    /// Opens the gates and selects the crystal, undivided.
    fn start_clocks(&mut self) {
        let channel = self.slot.channel();
        let cmu = &mut self.cmu;
        let source = 8 + 4 * channel;
        update(cmu, SRC_MASK_FSYS, 1 << source, 1 << source);
        update(cmu, GATE_IP_FSYS, 1 << (12 + channel), 1 << (12 + channel));
        update(cmu, GATE_TOP_SCLK_FSYS, 1 << channel, 1 << channel);
        update(cmu, SRC_FSYS, 7 << source, 0);
        update(cmu, DIV_FSYS1, 0x3ff << (10 * channel), 0);
        cmu.sync();
        self.input_hz = INPUT_HZ;
        self.delay(10);
    }

    /// Waits until `done` holds for the controller's registers.
    fn wait(&mut self, micros: u32, what: Wait, done: impl Fn(&R) -> bool) -> Result<(), MmcError> {
        let start = self.micros();
        loop {
            // Read the time first, so that a long interruption is not a timeout.
            let late = self.micros().wrapping_sub(start) >= micros;
            if done(&self.host) {
                return Ok(());
            }
            if late {
                return Err(MmcError::Timeout(what));
            }
            core::hint::spin_loop();
        }
    }

    fn wait_not_busy(&mut self) -> Result<(), MmcError> {
        self.wait(BUSY_TIMEOUT, Wait::Busy, |host| {
            host.read(STATUS) & STATUS_BUSY == 0
        })
    }

    /// Writes the command register and waits until the card side has taken it.
    fn start(&mut self, command: u32) -> Result<(), MmcError> {
        self.host.write(CMD, CMD_START | command);
        self.host.sync();
        let what = if command & CMD_UPDATE_CLOCK != 0 {
            Wait::ClockUpdate
        } else {
            Wait::Command
        };
        self.wait(CONTROLLER_TIMEOUT, what, |host| {
            host.read(CMD) & CMD_START == 0
        })
    }

    fn issue(&mut self, command: u8, argument: u32, mut flags: u32) -> Result<u32, MmcError> {
        if core::mem::take(&mut self.send_init) {
            flags |= CMD_SEND_INIT;
        }
        self.host.write(RINTSTS, u32::MAX);
        self.host.write(CMDARG, argument);
        self.start(CMD_USE_HOLD | flags | u32::from(command))?;
        self.wait(CONTROLLER_TIMEOUT, Wait::Command, |host| {
            host.read(RINTSTS) & (INT_COMMAND_DONE | INT_LOCKED_WRITE) != 0
        })?;
        let status = self.host.read(RINTSTS) & COMMAND_ERRORS;
        if status != 0 {
            return Err(MmcError::Command { command, status });
        }
        Ok(self.host.read(RESP0))
    }

    /// Moves the bytes through the FIFO, in whole FIFO entries.
    fn move_data(&mut self, mut data: Data<'_>) -> Result<(), MmcError> {
        let (length, blocked) = match &data {
            Data::Read(buffer) => (buffer.len(), STATUS_FIFO_EMPTY),
            Data::Write(buffer) => (buffer.len(), STATUS_FIFO_FULL),
        };
        let mut moved = 0;
        let start = self.micros();
        loop {
            let late = self.micros().wrapping_sub(start) >= DATA_TIMEOUT;
            let status = self.host.read(RINTSTS);
            if status & DATA_ERRORS != 0 {
                return Err(MmcError::Data(status & DATA_ERRORS));
            }
            while moved < length && self.host.read(STATUS) & blocked == 0 {
                for lane in 0..self.lanes {
                    let offset = self.fifo + 4 * lane;
                    match &mut data {
                        Data::Read(buffer) => {
                            let word = self.host.read(offset).to_le_bytes();
                            for (to, from) in buffer.iter_mut().skip(moved).zip(word) {
                                *to = from;
                            }
                        }
                        Data::Write(buffer) => {
                            let mut word = [0; 4];
                            for (to, from) in word.iter_mut().zip(buffer.iter().skip(moved)) {
                                *to = *from;
                            }
                            self.host.write(offset, u32::from_le_bytes(word));
                        }
                    }
                    moved += 4;
                }
            }
            if status & INT_DATA_OVER != 0 {
                return if moved >= length {
                    Ok(())
                } else {
                    Err(MmcError::Data(status))
                };
            }
            if late {
                return Err(MmcError::Timeout(Wait::Data));
            }
        }
    }
}

pub(super) fn update(registers: &mut impl Registers, offset: usize, mask: u32, value: u32) {
    let old = registers.read(offset);
    registers.write(offset, old & !mask | value);
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::{BTreeMap, VecDeque};
    use std::vec::Vec;

    use super::*;
    use crate::tab::mock::Bank;

    /// Finishes resets, commands and transfers at once.
    fn react(values: &mut BTreeMap<usize, u32>, offset: usize, value: u32) {
        match offset {
            CTRL => {
                values.insert(CTRL, value & !CTRL_RESETS);
            }
            CMD => {
                values.insert(CMD, value & !CMD_START);
                values.insert(RINTSTS, INT_COMMAND_DONE | INT_DATA_OVER);
            }
            _ => {}
        }
    }

    fn controller(slot: Slot) -> DwMmc<Bank, impl FnMut() -> u32> {
        let mut host = Bank::with(&[(HCON, 2 << 7), (VERID, 0x250a)]);
        host.react = Some(react);
        let cmu = Bank::with(&[(SRC_FSYS, u32::MAX), (DIV_FSYS1, u32::MAX)]);
        let mut time = 0;
        DwMmc::mock(host, cmu, slot, move || {
            time += 1;
            time
        })
    }

    #[test]
    fn each_slot_changes_its_own_clocks_and_only_wifi_opens_the_protection() {
        for (slot, source, divider, gate, protected) in [
            (Slot::MicroSd, 16, 20, 14, false),
            (Slot::Wifi, 12, 10, 13, true),
        ] {
            let mut mmc = controller(slot);
            mmc.reset().unwrap();
            let (host, cmu) = mmc.registers();
            assert_eq!(cmu.value(SRC_FSYS), !(7 << source));
            assert_eq!(cmu.value(DIV_FSYS1), !(0x3ff << divider));
            assert_eq!(cmu.value(GATE_IP_FSYS), 1 << gate);
            let opened: Vec<_> = host.writes.iter().filter(|w| w.0 >= 0x1000).collect();
            let expected: &[_] = &[
                &(MPSBEGIN0, 0),
                &(MPSEND0, u32::MAX),
                &(MPSCTRL0, MPSCTRL_OPEN),
            ];
            assert_eq!(opened, if protected { expected } else { &[] });
        }
    }

    #[test]
    fn moves_a_length_which_does_not_fill_the_fifo_entry() {
        let mut mmc = controller(Slot::Wifi);
        mmc.reset().unwrap();
        mmc.registers().0.queued.borrow_mut().extend([
            (0x200, VecDeque::from([0x0403_0201])),
            (0x204, VecDeque::from([0x0807_0605])),
        ]);
        let mut buffer = [0; 5];
        assert_eq!(
            mmc.transfer(53, 0, 5, Data::Read(&mut buffer), |_| true),
            Ok(0)
        );
        assert_eq!(buffer, [1, 2, 3, 4, 5]);

        mmc.registers().0.writes.clear();
        mmc.transfer(53, 0, 5, Data::Write(&buffer), |_| true)
            .unwrap();
        let host = mmc.registers().0;
        let data: Vec<_> = host.writes.iter().filter(|w| w.0 >= 0x200).collect();
        assert_eq!(data, [&(0x200, 0x0403_0201), &(0x204, 5)]);
        assert_eq!((host.value(BLKSIZ), host.value(BYTCNT)), (5, 5));
    }

    #[test]
    fn divides_the_mpll_only_while_it_runs() {
        // 24 MHz * 266 / 3 / 4 = 532 MHz.
        let running = PLL_RUNNING | 266 << 16 | 3 << 8 | 2;
        for (mpll, hertz, source, divider) in [(running, 24_181_818, 3, 10), (0, 12_000_000, 0, 0)] {
            let mut mmc = controller(Slot::Wifi);
            mmc.reset().unwrap();
            let cmu = mmc.registers().1;
            cmu.write(MPLL_CON0, mpll);
            cmu.write(SRC_TOP6, 1);
            assert_eq!(mmc.set_fast_clock(25_000_000), Ok(hertz));
            let cmu = mmc.registers().1;
            assert_eq!(cmu.value(SRC_FSYS) >> 12 & 7, source);
            assert_eq!(cmu.value(DIV_FSYS1) >> 10 & 0x3ff, divider);
            assert_eq!(mmc.registers().0.value(CLKDIV), 0);
        }
    }

    #[test]
    fn rejects_lengths_which_are_no_whole_blocks() {
        let mut mmc = controller(Slot::Wifi);
        for block_size in [0, 3] {
            assert_eq!(
                mmc.transfer(53, 0, block_size, Data::Write(&[0; 4]), |_| true),
                Err(MmcError::Unsupported)
            );
        }
        assert!(mmc.registers().0.writes.is_empty());
    }
}
