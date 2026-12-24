//! The 2D accelerator of the Exynos 5420 (FIMG2D 4.x): it fills rectangles and
//! copies images, also scaled, without the processor. Register facts follow
//! Samsung's kernel driver.
//!
//! Reading its registers while its clock is off hangs the bus, so
//! [`G2d::start`] switches the clock on before anything else.

use super::{cpu, Registers};

/// The registers of the accelerator, its clock gates and the two memory
/// management units in front of it.
pub const BASE: usize = 0x1085_0000;
pub const CLOCK_GATE: usize = 0x1001_8800;
pub const MMUS: [usize; 2] = [0x10a6_0000, 0x10a7_0000];

/// The clocks of the accelerator and of its memory management units.
const CLOCKS: u32 = 1 << 3 | 1 << 7;
const MMU_ENABLED: u32 = 1;

const SOFT_RESET: usize = 0x000;
const INTERRUPT_ENABLE: usize = 0x004;
const INTERRUPT_PENDING: usize = 0x00c;
const FIFO_STATUS: usize = 0x010;
const AXI_MODE: usize = 0x01c;
const START: usize = 0x100;
const COMMAND: usize = 0x104;
const BLEND_FUNCTION: usize = 0x108;
const SOURCE: usize = 0x300;
const DESTINATION: usize = 0x400;
const REPEAT_MODE: usize = 0x31c;
const SCALE_CONTROL: usize = 0x328;
const X_SCALE: usize = 0x32c;
const Y_SCALE: usize = 0x330;
const ROP4: usize = 0x614;
const FOREGROUND: usize = 0x700;

// Offsets in the source and destination blocks of registers.
const SELECT: usize = 0x00;
const ADDRESS: usize = 0x04;
const STRIDE: usize = 0x08;
const COLOR_MODE: usize = 0x0c;
const LEFT_TOP: usize = 0x10;
const RIGHT_BOTTOM: usize = 0x14;

const RESET_REGISTERS: u32 = 1 << 1;
const RESET_ENGINE: u32 = 1 << 0;
const SELECT_MEMORY: u32 = 0;
const SELECT_COLOR: u32 = 1;
const XRGB8888: u32 = 0;
const COPY_SOURCE: u32 = 0xcccc;
const REPEAT_CLAMP: u32 = 3;
const NEAREST: u32 = 1;
const BURST_16: u32 = 3 << 24;
const DONE: u32 = 1;
/// The widest and highest that the accelerator can do.
const MAX_SIZE: u32 = 8000;
/// Far longer than a full screen takes.
const TIMEOUT_MICROS: u32 = 100_000;

/// Pixels of 4 bytes (x8r8g8b8) in memory, at a physical address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Image {
    pub base: usize,
    /// Bytes from one row to the next.
    pub stride: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn fits(self) -> bool {
        let ends = (self.x.checked_add(self.width), self.y.checked_add(self.height));
        self.width > 0
            && self.height > 0
            && matches!(ends, (Some(right), Some(bottom)) if right <= MAX_SIZE && bottom <= MAX_SIZE)
    }

    fn corners(self) -> (u32, u32) {
        (
            self.y << 16 | self.x,
            (self.y + self.height) << 16 | (self.x + self.width),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// A rectangle is empty or too large.
    Size,
    /// The accelerator did not finish, with its flags and FIFO status. It has
    /// been reset.
    Timeout { pending: u32, fifo: u32 },
}

/// What [`G2d::start`] found.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub clock_gates: u32,
    /// Control registers of the memory management units.
    pub mmus: [u32; 2],
}

pub struct G2d<R: Registers, T: FnMut() -> u32> {
    registers: R,
    clock_gate: R,
    mmus: [R; 2],
    micros: T,
}

impl<R: Registers, T: FnMut() -> u32> G2d<R, T> {
    /// `registers` at [`BASE`], `clock_gate` at [`CLOCK_GATE`] and `mmus` at
    /// [`MMUS`]; `micros` counts microseconds.
    pub fn new(registers: R, clock_gate: R, mmus: [R; 2], micros: T) -> Self {
        Self {
            registers,
            clock_gate,
            mmus,
            micros,
        }
    }

    /// Switches the clocks on, turns off address translation, so that the
    /// accelerator takes physical addresses, and resets it.
    pub fn start(&mut self) -> Found {
        let gates = self.clock_gate.read(0);
        self.clock_gate.write(0, gates | CLOCKS);
        self.clock_gate.sync();
        let mmus = self.mmus.each_mut().map(|mmu| {
            let control = mmu.read(0);
            if control & MMU_ENABLED != 0 {
                // Control and configuration.
                mmu.write(0, 0);
                mmu.write(4, 0);
                mmu.sync();
            }
            control
        });
        self.registers.write(SOFT_RESET, RESET_REGISTERS);
        self.registers.sync();
        Found {
            clock_gates: gates,
            mmus,
        }
    }

    /// Fills a rectangle with one color.
    pub fn fill(&mut self, destination: Image, area: Rect, color: u32) -> Result<(), Error> {
        if !area.fits() {
            return Err(Error::Size);
        }
        self.prepare(destination, area);
        self.registers.write(SOURCE + SELECT, SELECT_COLOR);
        self.registers.write(FOREGROUND, color);
        self.run()
    }

    /// Copies `from` of `source` to `to` of `destination`, scaled if their sizes
    /// differ. The source must be what the processor wrote: its cache lines are
    /// written back first, for which it must be mapped at its physical address.
    pub fn copy(
        &mut self,
        source: Image,
        from: Rect,
        destination: Image,
        to: Rect,
    ) -> Result<(), Error> {
        if !from.fits() || !to.fits() {
            return Err(Error::Size);
        }
        for row in from.y..from.y + from.height {
            let line = source.base + row as usize * source.stride + from.x as usize * 4;
            cpu::clean_data_cache(line, from.width as usize * 4);
        }
        cpu::dsb();
        self.prepare(destination, to);
        let registers = &mut self.registers;
        registers.write(SOURCE + SELECT, SELECT_MEMORY);
        registers.write(SOURCE + ADDRESS, source.base as u32);
        registers.write(SOURCE + STRIDE, source.stride as u32);
        registers.write(SOURCE + COLOR_MODE, XRGB8888);
        let (left_top, right_bottom) = from.corners();
        registers.write(SOURCE + LEFT_TOP, left_top);
        registers.write(SOURCE + RIGHT_BOTTOM, right_bottom);
        registers.write(REPEAT_MODE, REPEAT_CLAMP);
        if (from.width, from.height) != (to.width, to.height) {
            // Source pixels per destination pixel, with 16 fraction bits.
            let scale = |from: u32, to: u32| (u64::from(from) << 16) / u64::from(to);
            registers.write(X_SCALE, scale(from.width, to.width) as u32);
            registers.write(Y_SCALE, scale(from.height, to.height) as u32);
            registers.write(SCALE_CONTROL, NEAREST);
        }
        self.run()
    }

    /// Resets the settings and sets the destination, which is not read.
    fn prepare(&mut self, destination: Image, area: Rect) {
        let registers = &mut self.registers;
        registers.write(SOFT_RESET, RESET_REGISTERS);
        registers.write(BLEND_FUNCTION, 0);
        registers.write(COMMAND, 0);
        registers.write(ROP4, COPY_SOURCE);
        let mode = registers.read(AXI_MODE);
        registers.write(AXI_MODE, mode | BURST_16);
        registers.write(DESTINATION + SELECT, SELECT_COLOR);
        registers.write(DESTINATION + ADDRESS, destination.base as u32);
        registers.write(DESTINATION + STRIDE, destination.stride as u32);
        registers.write(DESTINATION + COLOR_MODE, XRGB8888);
        let (left_top, right_bottom) = area.corners();
        registers.write(DESTINATION + LEFT_TOP, left_top);
        registers.write(DESTINATION + RIGHT_BOTTOM, right_bottom);
    }

    fn run(&mut self) -> Result<(), Error> {
        let registers = &mut self.registers;
        // The interrupt is not enabled in the controller; this only sets the flag.
        registers.write(INTERRUPT_ENABLE, DONE);
        registers.write(INTERRUPT_PENDING, DONE);
        registers.sync();
        registers.write(START, 1);
        let start = (self.micros)();
        while registers.read(INTERRUPT_PENDING) & DONE == 0 {
            if (self.micros)().wrapping_sub(start) > TIMEOUT_MICROS {
                let error = Error::Timeout {
                    pending: registers.read(INTERRUPT_PENDING),
                    fifo: registers.read(FIFO_STATUS),
                };
                registers.write(SOFT_RESET, RESET_ENGINE);
                registers.write(INTERRUPT_ENABLE, 0);
                return Err(error);
            }
        }
        registers.write(INTERRUPT_PENDING, DONE);
        registers.write(INTERRUPT_ENABLE, 0);
        // Its writes are in memory before the processor goes on.
        cpu::dsb();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::mock::Bank;
    use super::*;

    /// A bank where writing to the pending flags clears them, and which finishes
    /// at once if `finishes`.
    fn bank(finishes: bool) -> Bank {
        let mut bank = Bank::default();
        bank.react = Some(if finishes {
            |values, offset, _| {
                if offset == INTERRUPT_PENDING {
                    values.insert(offset, 0);
                } else if offset == START {
                    values.insert(INTERRUPT_PENDING, DONE);
                }
            }
        } else {
            |values, offset, _| {
                if offset == INTERRUPT_PENDING {
                    values.insert(offset, 0);
                }
            }
        });
        bank
    }

    fn accelerator(registers: Bank) -> G2d<Bank, impl FnMut() -> u32> {
        let mut now = 0;
        let clock_gate = Bank::with(&[(0, 0x10)]);
        let mmus = [Bank::with(&[(0, 1)]), Bank::default()];
        G2d::new(registers, clock_gate, mmus, move || {
            now += 1000;
            now
        })
    }

    const SCREEN: Image = Image {
        base: 0x6700_0000,
        stride: 10240,
    };

    #[test]
    fn starting_switches_the_clocks_on_and_translation_off() {
        let mut g2d = accelerator(Bank::default());
        let found = g2d.start();
        assert_eq!((found.clock_gates, found.mmus), (0x10, [1, 0]));
        assert_eq!(g2d.clock_gate.value(0), 0x10 | CLOCKS);
        assert_eq!(g2d.mmus[0].value(0), 0);
        assert!(g2d.mmus[1].writes.is_empty());
    }

    #[test]
    fn a_doubling_copy_takes_half_a_source_pixel_per_pixel() {
        let mut g2d = accelerator(bank(true));
        let picture = Image {
            base: 0x2080_0000,
            stride: 5120,
        };
        let from = Rect {
            x: 101,
            y: 53,
            width: 33,
            height: 17,
        };
        let to = Rect {
            x: 202,
            y: 106,
            width: 66,
            height: 34,
        };
        assert_eq!(g2d.copy(picture, from, SCREEN, to), Ok(()));
        let registers = &g2d.registers;
        assert_eq!(registers.value(X_SCALE), 0x8000);
        assert_eq!(registers.value(Y_SCALE), 0x8000);
        assert_eq!(registers.value(SOURCE + LEFT_TOP), 53 << 16 | 101);
        assert_eq!(registers.value(SOURCE + RIGHT_BOTTOM), 70 << 16 | 134);
        assert_eq!(registers.value(DESTINATION + RIGHT_BOTTOM), 140 << 16 | 268);
    }

    #[test]
    fn a_stuck_accelerator_is_reset() {
        let mut g2d = accelerator(bank(false));
        let area = Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
        };
        assert_eq!(
            g2d.fill(SCREEN, area, 0xff0000),
            Err(Error::Timeout { pending: 0, fifo: 0 })
        );
        assert!(g2d.registers.writes.contains(&(SOFT_RESET, RESET_ENGINE)));
        assert_eq!(
            g2d.fill(SCREEN, Rect { width: 0, ..area }, 0),
            Err(Error::Size)
        );
    }
}
