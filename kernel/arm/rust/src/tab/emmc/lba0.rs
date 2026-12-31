//! Fixed, read-only diagnostic for the SM-T805 bootloader's inherited MMC session.
//! The entry object must already have verified DMA shutdown and CMD13 with RCA 1.

use core::fmt::Write;

use mantos_core::block::Sector;

use crate::console::Console;
use crate::tab::{Mmio, Registers};

pub(super) const HOST: usize = 0x1220_0000;
const CMD: usize = 0x2c;
const RAW: usize = 0x44;
const STATUS: usize = 0x48;
const START: u32 = 1 << 31;
const CMD_DONE: u32 = 1 << 2;
const DATA_OVER: u32 = 1 << 3;
const ERRORS: u32 = 0xbfc2; // DW-MMC command, data, lock and FIFO errors
const FIFO_COUNT: u32 = 0x1fff << 17;
const BUSY: u32 = (1 << 31) | (3 << 9); // DMA request and both data busy bits
const CLOCK_LIMIT: usize = 1_000_000; // also bounded by the already armed watchdog
#[derive(Debug)]
pub enum Failure {
    NotIdle,
    StaleFlags,
    Interrupt(u32),
    Response(u32),
    ExcessFifo,
    ShortRead,
    HardwareCount,
    Timeout,
    Geometry,
}

enum Read {
    ExtCsd,
    #[cfg(feature = "emmc-bootstrap-loader")]
    Scratch(u32),
}

impl Read {
    fn label(&self) -> &'static str {
        match self {
            Self::ExtCsd => "CMD8 EXT_CSD",
            #[cfg(feature = "emmc-bootstrap-loader")]
            Self::Scratch(_) => "CMD17 sector",
        }
    }
}

fn read(host: &mut Mmio, command: Read, output: &mut Sector) -> Result<(), Failure> {
    let _ = writeln!(Console, "\nEMMC {} begin", command.label());
    let mut received = 0;
    let result = transfer(host, &command, output, &mut received);
    let status = host.read(STATUS);
    let _ = writeln!(Console,
        "EMMC {} {result:?}: received={received} card={} host={} fifo={} irq={:08x} status={status:08x} cmd={:08x}",
        command.label(), host.read(0x5c), host.read(0x60), (status & FIFO_COUNT) >> 17,
        host.read(RAW), host.read(CMD));
    result
}

fn transfer(
    host: &mut Mmio,
    command: &Read,
    output: &mut Sector,
    count: &mut usize,
) -> Result<(), Failure> {
    if host.read(CMD) & START != 0
        || host.read(STATUS) & (BUSY | FIFO_COUNT) != 0
        || host.read(0x00) & 0x0200_0037 != 0
        || host.read(0x80) & 0x83 != 0
        || host.read(0x24) != 0
        || host.read(0x90) != 0
    {
        return Err(Failure::NotIdle);
    }
    let clear = ERRORS | CMD_DONE | DATA_OVER | (1 << 5);
    host.write(RAW, clear);
    host.sync();
    if host.read(RAW) & clear != 0 {
        return Err(Failure::StaleFlags);
    }
    host.write(0x1c, 512); // BLKSIZ
    host.write(0x20, 512); // BYTCNT
    let (opcode, argument) = match command {
        Read::ExtCsd => (8, 0),
        #[cfg(feature = "emmc-bootstrap-loader")]
        Read::Scratch(lba) => (17, *lba),
    };
    host.write(0x28, argument);
    host.sync();
    host.write(CMD, 0xa000_2340 | opcode); // START/HOLD/WAIT/DATA/CRC/R1, no write
    host.sync();

    let mut accepted = false;
    for _ in 0..CLOCK_LIMIT {
        let irq = host.read(RAW);
        if irq & ERRORS != 0 {
            return Err(Failure::Interrupt(irq));
        }

        if !accepted && irq & CMD_DONE != 0 {
            let r1 = host.read(0x30);
            if r1 & 0xffff_e0df != 0 || !matches!((r1 >> 9) & 15, 4 | 5) {
                return Err(Failure::Response(r1));
            }
            accepted = true;
        }
        if !accepted {
            continue;
        }
        let status = host.read(STATUS);
        let n = ((status & FIFO_COUNT) >> 17) as usize;
        if n > (output.len() - *count) / 8 {
            return Err(Failure::ExcessFifo);
        }
        for _ in 0..n {
            output[*count..*count + 8].copy_from_slice(&pop_fifo());
            *count += 8;
        }
        // An earlier DATA_OVER sample can race with the final FIFO entry.
        if irq & DATA_OVER != 0 && n == 0 && status & BUSY == 0 {
            let final_irq = host.read(RAW);
            if final_irq & ERRORS != 0 {
                return Err(Failure::Interrupt(final_irq));
            }
            if *count != output.len() {
                return Err(Failure::ShortRead);
            }
            // The vendor PIO read uses DATA_OVER, transfer errors and the FIFO
            // length; it only dumps TCBCNT for diagnostics. Its units in this
            // inherited mode are not established. Do not scale it by DDR mode.
            // Still require the host-side byte count in addition to 64 FIFO pops.
            if host.read(0x60) != 512 {
                return Err(Failure::HardwareCount);
            }

            return Ok(());
        }
    }
    Err(Failure::Timeout)
}

#[cfg(feature = "emmc-bootstrap-loader")]
pub(super) fn read_ext_csd(host: &mut Mmio, data: &mut Sector) -> Result<(), Failure> {
    read(host, Read::ExtCsd, data)
}

#[cfg(feature = "emmc-bootstrap-loader")]
pub(super) fn read_partition_sector(host: &mut Mmio, lba: u32, data: &mut Sector) -> Result<(), Failure> {
    transfer(host, &Read::Scratch(lba), data, &mut 0)
}

fn pop_fifo() -> [u8; 8] {
    let low: u32;
    let high: u32;
    // The SM-T805 vendor driver reads each slot as one volatile u64 at 0x200.
    // An explicit LDRD avoids issuing two independent register reads.
    unsafe {
        core::arch::asm!(
            "ldrd r0, r1, [{fifo}]",
            fifo = in(reg) HOST + 0x200,
            out("r0") low,
            out("r1") high,
            options(nostack, readonly, preserves_flags),
        );
    }
    (u64::from(low) | (u64::from(high) << 32)).to_le_bytes()
}
