//! Saves the VGA text screen before a graphics mode replaces it.
//!
//! The graphics mode shares its memory with the text and its font, and changes
//! several VGA registers, so leaving it needs all three to be put back.

use crate::arch::x86_64::idt::{irq_restore, irq_save};
use crate::drivers::port::{inb, outb};

/// Covers the visible text and the first font in the interleaved VGA planes.
pub const MEMORY_SIZE: usize = 64 * 1024;

const SEQUENCER: u16 = 0x3c4;
const GRAPHICS: u16 = 0x3ce;
const CRTC: u16 = 0x3d4;
const CRTC_CURSOR: core::ops::RangeInclusive<usize> = 0x0e..=0x0f;
const CRTC_PROTECT: u8 = 0x11;

struct Registers {
    sequencer: [u8; 5],
    graphics: [u8; 9],
    crtc: [u8; 25],
}

static mut SAVED: Registers = Registers {
    sequencer: [0; 5],
    graphics: [0; 9],
    crtc: [0; 25],
};

fn read(port: u16, values: &mut [u8]) {
    for (index, value) in values.iter_mut().enumerate() {
        outb(port, index as u8);
        *value = inb(port + 1);
    }
}

fn write(port: u16, index: usize, value: u8) {
    outb(port, index as u8);
    outb(port + 1, value);
}

/// # Safety
/// `video` and `storage` must each be mapped for `MEMORY_SIZE` bytes.
pub unsafe fn save(video: u64, storage: u64) {
    let flags = irq_save();
    let saved = &mut *core::ptr::addr_of_mut!(SAVED);
    read(SEQUENCER, &mut saved.sequencer);
    read(GRAPHICS, &mut saved.graphics);
    read(CRTC, &mut saved.crtc);
    core::ptr::copy_nonoverlapping(video as *const u8, storage as *mut u8, MEMORY_SIZE);
    irq_restore(flags);
}

/// Call this after turning the graphics mode off.
///
/// # Safety
/// `video` and `storage` must be those of an earlier `save`.
pub unsafe fn restore(video: u64, storage: u64) {
    let flags = irq_save();
    let saved = &*core::ptr::addr_of!(SAVED);
    core::ptr::copy_nonoverlapping(storage as *const u8, video as *mut u8, MEMORY_SIZE);
    for (index, value) in saved.sequencer.iter().enumerate() {
        write(SEQUENCER, index, *value);
    }
    // The first eight timing registers are read-only while protected.
    outb(CRTC, CRTC_PROTECT);
    let protect = inb(CRTC + 1);
    outb(CRTC + 1, protect & 0x7f);
    for (index, value) in saved.crtc.iter().enumerate() {
        // The text driver kept moving the cursor in the meantime.
        if index != usize::from(CRTC_PROTECT) && !CRTC_CURSOR.contains(&index) {
            write(CRTC, index, *value);
        }
    }
    write(CRTC, usize::from(CRTC_PROTECT), saved.crtc[usize::from(CRTC_PROTECT)]);
    for (index, value) in saved.graphics.iter().enumerate() {
        write(GRAPHICS, index, *value);
    }
    irq_restore(flags);
}