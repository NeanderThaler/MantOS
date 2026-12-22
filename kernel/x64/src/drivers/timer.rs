use core::sync::atomic::{AtomicU64, Ordering};

use crate::drivers::port::outb;

const PIT_CHANNEL_0: u16 = 0x40;
const PIT_COMMAND: u16 = 0x43;
const PIT_INPUT_HZ: u32 = 1_193_182;
const FREQUENCY_HZ: u32 = 100;
const PIT_DIVISOR: u16 = (PIT_INPUT_HZ / FREQUENCY_HZ) as u16;

static TICKS: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    TICKS.store(0, Ordering::Relaxed);

    outb(PIT_COMMAND, 0x36);
    outb(PIT_CHANNEL_0, (PIT_DIVISOR & 0xff) as u8);
    outb(PIT_CHANNEL_0, (PIT_DIVISOR >> 8) as u8);
}

pub fn on_irq() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}
