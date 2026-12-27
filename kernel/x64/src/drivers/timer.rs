use core::sync::atomic::{AtomicU64, Ordering};

use mantos_core::time::{scale, Monotonic};

use crate::drivers::port::{inb, outb};

const PIT_CHANNEL_0: u16 = 0x40;
const PIT_CHANNEL_2: u16 = 0x42;
const PIT_COMMAND: u16 = 0x43;
const PIT_GATE: u16 = 0x61;
const PIT_INPUT_HZ: u32 = 1_193_182;
const FREQUENCY_HZ: u32 = 100;
const PIT_DIVISOR: u16 = (PIT_INPUT_HZ / FREQUENCY_HZ) as u16;
const CALIBRATION_DIVISOR: u16 = (PIT_INPUT_HZ / 50) as u16;
const CALIBRATION_POLLS: usize = 1_000_000;
const HARDWARE: bool = cfg!(all(not(test), target_os = "none"));

static TICKS: AtomicU64 = AtomicU64::new(0);
static mut START_TSC: u64 = 0;
static mut TSC_HZ: u64 = 0;
static mut FALLBACK: Monotonic = Monotonic::new();
static mut INVARIANT_TSC: bool = false;

fn tsc() -> u64 {
    let low: u32;
    let high: u32;
    unsafe {
        core::arch::asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack));
    }
    u64::from(low) | u64::from(high) << 32
}

fn has_invariant_tsc() -> bool {
    let maximum = core::arch::x86_64::__cpuid(0).eax;
    if maximum < 1 {
        return false;
    }
    let tsc = core::arch::x86_64::__cpuid(1);
    if tsc.edx & (1 << 4) == 0 {
        return false;
    }
    let extended = core::arch::x86_64::__cpuid(0x8000_0000).eax;
    if extended < 0x8000_0007 {
        return false;
    }
    core::arch::x86_64::__cpuid(0x8000_0007).edx & (1 << 8) != 0
}

/// Measures one approximately 20 ms PIT channel-2 one-shot with interrupts off.
fn measure_tsc() -> Option<u64> {
    let saved = inb(PIT_GATE);
    outb(PIT_GATE, saved & !0x03);
    outb(PIT_COMMAND, 0xb0);
    outb(PIT_CHANNEL_2, (CALIBRATION_DIVISOR & 0xff) as u8);
    outb(PIT_CHANNEL_2, (CALIBRATION_DIVISOR >> 8) as u8);
    outb(PIT_GATE, (saved & !0x02) | 0x01);
    let start = tsc();
    let mut elapsed = None;
    for _ in 0..CALIBRATION_POLLS {
        if inb(PIT_GATE) & 0x20 != 0 {
            elapsed = Some(tsc().wrapping_sub(start));
            break;
        }
    }
    outb(PIT_GATE, saved & !0x01);
    elapsed
}

/// Uses the smaller of two frequency measurements to avoid overestimating the TSC.
fn calibrate_tsc() -> Option<u64> {
    let saved = inb(PIT_GATE);
    let first = measure_tsc();
    let second = measure_tsc();
    outb(PIT_GATE, saved);
    let frequency = |elapsed: u64| {
        (elapsed != 0)
            .then(|| scale(elapsed, u64::from(PIT_INPUT_HZ), u64::from(CALIBRATION_DIVISOR)).max(1))
    };
    match (first.and_then(frequency), second.and_then(frequency)) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (Some(frequency), None) | (None, Some(frequency)) => Some(frequency),
        (None, None) => None,
    }
}

fn pit_fraction() -> u64 {
    outb(PIT_COMMAND, 0);
    let low = u32::from(inb(PIT_CHANNEL_0));
    let high = u32::from(inb(PIT_CHANNEL_0));
    let counter = low | high << 8;
    if counter == 0 || counter > u32::from(PIT_DIVISOR) {
        return 0;
    }
    scale(u64::from(PIT_DIVISOR - counter as u16), 1_000_000, u64::from(PIT_INPUT_HZ))
}

fn delay_20ms() {
    let saved = inb(PIT_GATE);
    outb(PIT_GATE, saved & !0x03);
    outb(PIT_COMMAND, 0xb0);
    outb(PIT_CHANNEL_2, (CALIBRATION_DIVISOR & 0xff) as u8);
    outb(PIT_CHANNEL_2, (CALIBRATION_DIVISOR >> 8) as u8);
    outb(PIT_GATE, (saved & !0x02) | 0x01);
    for _ in 0..CALIBRATION_POLLS {
        if inb(PIT_GATE) & 0x20 != 0 {
            break;
        }
    }
    outb(PIT_GATE, saved & !0x01);
}

/// Delays without depending on timer interrupts, for fatal-error messages.
pub fn delay_milliseconds(milliseconds: u64) {
    for _ in 0..milliseconds / 20 {
        delay_20ms();
    }
}

pub fn init() {
    TICKS.store(0, Ordering::Relaxed);
    let flags = crate::sched::interrupt_save();
    if HARDWARE {
        let invariant = has_invariant_tsc();
        let start = if invariant { tsc() } else { 0 };
        let hz = if invariant { calibrate_tsc() } else { None };
        unsafe {
            INVARIANT_TSC = invariant && hz.is_some();
            TSC_HZ = hz.unwrap_or(0);
            START_TSC = start;
            FALLBACK = Monotonic::new();
        }
        // Mode 2 gives one interrupt per divisor and a counter that can refine it.
        outb(PIT_COMMAND, 0x34);
        outb(PIT_CHANNEL_0, (PIT_DIVISOR & 0xff) as u8);
        outb(PIT_CHANNEL_0, (PIT_DIVISOR >> 8) as u8);
    }
    crate::sched::interrupt_restore(flags);
}

pub fn on_irq() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Microseconds since timer initialization, never earlier than the last answer.
pub fn clock_us() -> u64 {
    let flags = crate::sched::interrupt_save();
    let result = if HARDWARE {
        unsafe {
            if INVARIANT_TSC {
                scale(tsc().wrapping_sub(START_TSC), 1_000_000, TSC_HZ)
            } else {
                // A pending tick can make ticks one too low; Monotonic pauses briefly.
                let sample = scale(ticks(), 10_000, 1).saturating_add(pit_fraction());
                (*core::ptr::addr_of_mut!(FALLBACK)).update(sample)
            }
        }
    } else {
        scale(ticks(), 10_000, 1)
    };
    crate::sched::interrupt_restore(flags);
    result
}
