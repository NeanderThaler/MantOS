//! The inside of the chip: its backplane bus as function 1 shows it, the cores
//! listed in its EROM, and loading and starting the firmware.
//!
//! Adapted from Linux's `brcmfmac` (`chip.c`, `bcmsdh.c`, `sdio.c`):
//! Copyright (c) 2010, 2014 Broadcom Corporation
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
//! SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
//! OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
//! CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

use core::fmt::Write;

use super::super::sdio::{Host, Sdio};
use super::Error;

pub const CHIPCOMMON: u32 = 0x1800_0000;
const EROM_POINTER: u32 = 0xfc;
/// The registers which move the window of function 1.
const WINDOW_LOW: u32 = 0x1_000a;
const WINDOW_SIZE: u32 = 0x8000;
/// Makes an access 32 bits wide inside the chip.
pub const WIDE_ACCESS: u32 = 0x8000;

const RADIO: u32 = 0x812;
const PMU: u32 = 0x827;
const SDIO_DEVICE: u32 = 0x829;
const GCI: u32 = 0x840;
const ARM_CR4: u32 = 0x83e;

// Wrapper registers of a core and their bits.
const IOCTL: u32 = 0x408;
const RESET_CTL: u32 = 0x800;
const CLOCK: u32 = 1;
const FORCE_GATED_CLOCK: u32 = 2;
const RESET: u32 = 1;
const CPU_HALT: u32 = 0x20;
const PHY_CLOCK: u32 = 4;
const PHY_RESET: u32 = 8;
// Registers of the ARM CR4 core.
const CAPABILITY: u32 = 0x04;
const BANK_INDEX: u32 = 0x40;
const BANK_INFO: u32 = 0x44;
/// Interrupt status of the SDIO core.
pub const INT_STATUS: u32 = 0x20;

/// Function 1's view of the chip's bus, a window of 32 KiB.
pub struct Backplane<H> {
    pub sdio: Sdio<H>,
    /// Where the window is; no address at first.
    window: u32,
}

impl<H: Host> Backplane<H> {
    pub fn new(sdio: Sdio<H>) -> Self {
        Self {
            sdio,
            window: u32::MAX,
        }
    }

    pub fn set_window(&mut self, address: u32) -> Result<(), Error> {
        let window = address & !(WINDOW_SIZE - 1);
        if window != self.window {
            self.window = u32::MAX;
            for (byte, shift) in [8, 16, 24].into_iter().enumerate() {
                self.sdio
                    .write_byte(1, WINDOW_LOW + byte as u32, (window >> shift) as u8)?;
            }
            self.window = window;
        }
        Ok(())
    }

    /// Moves the window to `address` and returns where it is in function 1.
    fn map(&mut self, address: u32) -> Result<u32, Error> {
        self.set_window(address)?;
        Ok(address & (WINDOW_SIZE - 1) | WIDE_ACCESS)
    }

    /// A 32-bit register on the chip's bus.
    pub fn read32(&mut self, address: u32) -> Result<u32, Error> {
        let mut value = [0; 4];
        let at = self.map(address)?;
        self.sdio.read(1, at, &mut value)?;
        Ok(u32::from_le_bytes(value))
    }

    pub fn write32(&mut self, address: u32, value: u32) -> Result<(), Error> {
        let at = self.map(address)?;
        Ok(self.sdio.write(1, at, &value.to_le_bytes())?)
    }

    /// Bytes until the end of the window at `address`.
    fn room(address: u32) -> usize {
        (WINDOW_SIZE - (address & (WINDOW_SIZE - 1))) as usize
    }

    /// Reads memory; the length of `data` is a multiple of 4.
    pub fn read(&mut self, mut address: u32, mut data: &mut [u8]) -> Result<(), Error> {
        while !data.is_empty() {
            let length = data.len().min(Self::room(address));
            let (part, rest) = data.split_at_mut(length);
            let at = self.map(address)?;
            self.sdio.read(1, at, part)?;
            data = rest;
            address += length as u32;
        }
        Ok(())
    }

    /// Writes memory from a multiple of 4, padding the last word with zeros.
    pub fn write(&mut self, mut address: u32, data: &[u8]) -> Result<(), Error> {
        let (mut words, rest) = data.split_at(data.len() & !3);
        while !words.is_empty() {
            let length = words.len().min(Self::room(address));
            let at = self.map(address)?;
            self.sdio.write(1, at, &words[..length])?;
            words = &words[length..];
            address += length as u32;
        }
        if !rest.is_empty() {
            let mut last = [0; 4];
            last[..rest.len()].copy_from_slice(rest);
            let at = self.map(address)?;
            self.sdio.write(1, at, &last)?;
        }
        Ok(())
    }

    pub fn delay(&mut self, micros: u32) {
        let start = self.sdio.host.micros();
        while self.sdio.host.micros().wrapping_sub(start) < micros {}
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Core {
    pub base: u32,
    /// The core's reset and clock registers.
    pub wrapper: u32,
    pub revision: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cores {
    pub arm: Core,
    pub sdio: Core,
    pub radio: Core,
}

// EROM descriptors.
const COMPONENT: u32 = 0x1;
const MASTER_PORT: u32 = 0x3;
const ADDRESS: u32 = 0x5;
const END: u32 = 0xf;
/// An address or size has a second word.
const WIDE: u32 = 0x8;

struct Erom {
    at: u32,
    left: u32,
}

impl Erom {
    /// The next descriptor and its kind.
    fn next<H: Host>(&mut self, chip: &mut Backplane<H>) -> Result<(u32, u32), Error> {
        self.left = self
            .left
            .checked_sub(1)
            .ok_or(Error::Invalid("core list without an end"))?;
        let value = chip.read32(self.at)?;
        self.at += 4;
        let kind = value & 0xf;
        Ok((
            value,
            if kind & !WIDE == ADDRESS {
                ADDRESS
            } else {
                kind
            },
        ))
    }

    fn back(&mut self) {
        self.at -= 4;
    }

    /// A core's registers and wrapper, from the descriptors after it.
    fn addresses<H: Host>(&mut self, chip: &mut Backplane<H>) -> Result<Option<(u32, u32)>, Error> {
        let wrapper_type = match self.next(chip)?.1 {
            MASTER_PORT => 3,
            ADDRESS => {
                self.back();
                2
            }
            _ => {
                self.back();
                return Ok(None);
            }
        };
        let (mut base, mut wrapper) = (0, 0);
        while base == 0 || wrapper == 0 {
            let (value, kind) = loop {
                let descriptor = self.next(chip)?;
                match descriptor.1 {
                    END => {
                        self.back();
                        return Ok(None);
                    }
                    ADDRESS | COMPONENT => break descriptor,
                    _ => {}
                }
            };
            if kind == COMPONENT {
                self.back();
                break;
            }
            if value & WIDE != 0 {
                self.next(chip)?;
            }
            let size = value >> 4 & 3;
            if size == 3 && self.next(chip)?.0 & WIDE != 0 {
                self.next(chip)?;
            }
            // Registers and wrappers are 4 or 8 KiB.
            if size > 1 {
                continue;
            }
            let slave = value >> 6 & 3;
            let address = value & 0xffff_f000;
            if base == 0 && slave == 0 {
                base = address;
            }
            if wrapper == 0 && slave == wrapper_type {
                wrapper = address;
            }
        }
        Ok(Some((base, wrapper)))
    }
}

/// Reads the list of the chip's cores.
pub fn find_cores<H: Host>(chip: &mut Backplane<H>, log: &mut impl Write) -> Result<Cores, Error> {
    let at = chip.read32(CHIPCOMMON + EROM_POINTER)?;
    let mut erom = Erom { at, left: 512 };
    let mut cores = Cores::default();
    loop {
        let (value, kind) = erom.next(chip)?;
        if kind == END {
            break;
        }
        if kind != COMPONENT {
            continue;
        }
        let id = value >> 8 & 0xfff;
        let (second, kind) = erom.next(chip)?;
        if kind != COMPONENT {
            return Err(Error::Invalid("broken core list"));
        }
        let wrappers = (second >> 14 & 0x1f) + (second >> 19 & 0x1f);
        if wrappers == 0 && id != PMU && id != GCI {
            continue;
        }
        let Some((base, wrapper)) = erom.addresses(chip)? else {
            continue;
        };
        let core = Core {
            base,
            wrapper,
            revision: (second >> 24) as u8,
        };
        let _ = writeln!(
            log,
            "Wi-Fi: core {id:#05x} rev {} at {base:#010x}, wrapper {wrapper:#010x}",
            core.revision
        );
        match id {
            ARM_CR4 => cores.arm = core,
            SDIO_DEVICE => cores.sdio = core,
            RADIO => cores.radio = core,
            _ => {}
        }
    }
    if cores.arm.wrapper == 0 || cores.sdio.base == 0 || cores.radio.wrapper == 0 {
        return Err(Error::Invalid("ARM CR4, SDIO or 802.11 core missing"));
    }
    Ok(cores)
}

fn disable<H: Host>(
    chip: &mut Backplane<H>,
    core: Core,
    before: u32,
    in_reset: u32,
) -> Result<(), Error> {
    let wrapper = core.wrapper;
    if chip.read32(wrapper + RESET_CTL)? & RESET == 0 {
        chip.write32(wrapper + IOCTL, before | FORCE_GATED_CLOCK | CLOCK)?;
        chip.read32(wrapper + IOCTL)?;
        chip.write32(wrapper + RESET_CTL, RESET)?;
        chip.delay(20);
    }
    chip.write32(wrapper + IOCTL, in_reset | FORCE_GATED_CLOCK | CLOCK)?;
    chip.read32(wrapper + IOCTL)?;
    Ok(())
}

fn reset<H: Host>(
    chip: &mut Backplane<H>,
    core: Core,
    before: u32,
    in_reset: u32,
    after: u32,
) -> Result<(), Error> {
    disable(chip, core, before, in_reset)?;
    let wrapper = core.wrapper;
    for _ in 0..50 {
        if chip.read32(wrapper + RESET_CTL)? & RESET == 0 {
            chip.write32(wrapper + IOCTL, after | CLOCK)?;
            chip.read32(wrapper + IOCTL)?;
            return Ok(());
        }
        chip.write32(wrapper + RESET_CTL, 0)?;
        chip.delay(50);
    }
    Err(Error::Timeout("core stays in reset"))
}

/// Stops the processor, so that its memory can be written, and the radio, which
/// the firmware starts.
pub fn halt<H: Host>(chip: &mut Backplane<H>, cores: &Cores) -> Result<(), Error> {
    let halted = chip.read32(cores.arm.wrapper + IOCTL)? & CPU_HALT;
    reset(chip, cores.arm, halted, CPU_HALT, CPU_HALT)?;
    disable(chip, cores.radio, PHY_RESET | PHY_CLOCK, PHY_CLOCK)
}

/// The size of the processor's tightly coupled memory, its RAM. The processor
/// must be halted.
pub fn ram_size<H: Host>(chip: &mut Backplane<H>, cores: &Cores) -> Result<u32, Error> {
    let capability = chip.read32(cores.arm.base + CAPABILITY)?;
    let mut size = 0;
    for bank in 0..(capability & 0xf) + (capability >> 4 & 0xf) {
        chip.write32(cores.arm.base + BANK_INDEX, bank)?;
        let info = chip.read32(cores.arm.base + BANK_INFO)?;
        let block = if info & 0x200 != 0 { 1024 } else { 8192 };
        size += ((info & 0x7f) + 1) * block;
    }
    if !(1..=4 << 20).contains(&size) {
        return Err(Error::Invalid("RAM size"));
    }
    Ok(size)
}

/// Writes `data` to the chip's memory and reads it back, in pieces of the size
/// of `check`, a multiple of 4.
pub fn load<H: Host>(
    chip: &mut Backplane<H>,
    address: u32,
    data: &[u8],
    check: &mut [u8],
    tick: fn(),
) -> Result<(), Error> {
    let pieces = || {
        (address..)
            .step_by(check.len())
            .zip(data.chunks(check.len()))
    };
    for (at, piece) in pieces() {
        chip.write(at, piece)?;
        tick();
    }
    let size = check.len();
    for (at, piece) in (address..).step_by(size).zip(data.chunks(size)) {
        let back = &mut check[..piece.len().next_multiple_of(4)];
        chip.read(at, back)?;
        if back[..piece.len()] != *piece {
            return Err(Error::Invalid("memory differs from what was written"));
        }
        tick();
    }
    Ok(())
}

/// Puts the firmware's first word at address 0 and lets the processor run.
pub fn start<H: Host>(
    chip: &mut Backplane<H>,
    cores: &Cores,
    reset_vector: [u8; 4],
) -> Result<(), Error> {
    chip.write32(cores.sdio.base + INT_STATUS, u32::MAX)?;
    chip.write(0, &reset_vector)?;
    reset(chip, cores.arm, CPU_HALT, 0, 0)
}
