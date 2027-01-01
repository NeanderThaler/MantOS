//! Tries the 2D accelerator on the tablet: fills, a copy of a test picture
//! scaled to the whole screen and a small copy, all checked pixel by pixel and
//! timed against the processor. Built with `tablet_build.py --system --g2d`.

use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};

use super::g2d::{self, G2d, Image, Rect};
use super::{mct, screen, Mmio};
use crate::console::Console;
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::platform::{self, window_address, TAB_PICTURE};

const WIDTH: usize = screen::WIDTH / 2;
const HEIGHT: usize = screen::HEIGHT / 2;

macro_rules! say {
    ($($text:tt)*) => {
        let _ = writeln!(Console, "G2D: {}", format_args!($($text)*));
    };
}

fn micros() -> u32 {
    // SAFETY: The timer's registers are mapped at their physical address.
    mct::Mct::new(unsafe { Mmio::new(mct::BASE) }).micros() as u32
}

/// A color which tells the source pixel it came from.
fn pattern(x: usize, y: usize) -> u32 {
    ((x & 0xff) << 16 | (y & 0xff) << 8 | (x >> 8) << 4 | (y >> 8)) as u32
}

fn pixel(x: usize, y: usize) -> u32 {
    let address = window_address(screen::FRAMEBUFFER_PHYSICAL) + y * screen::STRIDE + x * 4;
    // SAFETY: Inside the screen, which the kernel sees uncached.
    unsafe { read_volatile(address as *const u32) & 0x00ff_ffff }
}

/// Screen pixels in `area` which differ from the picture doubled, and the first
/// of them. Logs nothing: that would draw over the screen.
fn differences(area: Rect) -> (u32, [(usize, usize, u32); 4]) {
    let (left, top) = (area.x as usize, area.y as usize);
    let mut wrong = 0;
    let mut first = [(0, 0, 0); 4];
    for y in top..top + area.height as usize {
        for x in left..left + area.width as usize {
            let found = pixel(x, y);
            if found != pattern(x / 2, y / 2) {
                if let Some(place) = first.get_mut(wrong as usize) {
                    *place = (x, y, found);
                }
                wrong += 1;
            }
        }
        if y % 64 == 0 {
            // SAFETY: Nothing else uses the watchdog meanwhile.
            unsafe { platform::feed_watchdog() };
        }
    }
    (wrong, first)
}

fn report(what: &str, (wrong, first): (u32, [(usize, usize, u32); 4])) {
    say!("{wrong} wrong pixels {what}");
    for &(x, y, found) in first.iter().take(wrong as usize) {
        let expected = pattern(x / 2, y / 2);
        say!("pixel {x},{y} is {found:06x}, not {expected:06x}");
    }
}

/// The picture doubled on the screen by the processor.
fn copy_with_processor() {
    let picture = TAB_PICTURE as *const u32;
    let pixels = window_address(screen::FRAMEBUFFER_PHYSICAL) as *mut u32;
    let stride = screen::STRIDE / 4;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            // SAFETY: Both are inside their pictures.
            unsafe {
                let color = read_volatile(picture.add(y * WIDTH + x));
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    write_volatile(pixels.add((2 * y + dy) * stride + 2 * x + dx), color);
                }
            }
        }
        if y % 64 == 0 {
            // SAFETY: Nothing else uses the watchdog meanwhile.
            unsafe { platform::feed_watchdog() };
        }
    }
}

pub fn run() {
    say!("switching on the clock");
    // SAFETY: These are device registers, mapped at their physical addresses.
    let mut g2d = unsafe {
        G2d::new(
            Mmio::new(g2d::BASE),
            Mmio::new(g2d::CLOCK_GATE),
            g2d::MMUS.map(|base| Mmio::new(base)),
            micros,
        )
    };
    let found = g2d.start();
    say!(
        "clock gates were {:#010x}, memory management units {:#x} {:#x}",
        found.clock_gates,
        found.mmus[0],
        found.mmus[1]
    );
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            // SAFETY: The picture's memory is reserved for this.
            unsafe { write_volatile((TAB_PICTURE as *mut u32).add(y * WIDTH + x), pattern(x, y)) };
        }
    }
    let on_screen = Image {
        base: screen::FRAMEBUFFER_PHYSICAL,
        stride: screen::STRIDE,
    };
    let picture = Image {
        base: TAB_PICTURE,
        stride: WIDTH * 4,
    };
    let full = Rect {
        x: 0,
        y: 0,
        width: screen::WIDTH as u32,
        height: screen::HEIGHT as u32,
    };

    let start = micros();
    let result = g2d.fill(on_screen, full, 0x0000_2040);
    let took = micros().wrapping_sub(start);
    say!("fill of the screen: {result:?} in {took} us, pixel {:06x}", pixel(1280, 800));
    if result.is_err() {
        return;
    }

    let start = micros();
    copy_with_processor();
    let took = micros().wrapping_sub(start);
    say!("processor: doubled 1280x800 in {took} us");
    let _ = g2d.fill(on_screen, full, 0);

    let source = Rect {
        x: 0,
        y: 0,
        width: WIDTH as u32,
        height: HEIGHT as u32,
    };
    // No other thread may draw its log lines over the picture while it is
    // checked.
    let interrupts = interrupt_save();
    let start = micros();
    let result = g2d.copy(picture, source, on_screen, full);
    let took = micros().wrapping_sub(start);
    let found = differences(full);
    interrupt_restore(interrupts);
    say!("doubled 1280x800: {result:?} in {took} us");
    report("of the full copy", found);

    let part = Rect {
        x: 101,
        y: 53,
        width: 33,
        height: 17,
    };
    let doubled = Rect {
        x: 202,
        y: 106,
        width: 66,
        height: 34,
    };
    let _ = g2d.fill(on_screen, full, 0);
    let interrupts = interrupt_save();
    let start = micros();
    let result = g2d.copy(picture, part, on_screen, doubled);
    let took = micros().wrapping_sub(start);
    let outside = [(201, 106), (268, 106), (202, 105), (202, 140)]
        .iter()
        .filter(|&&(x, y)| pixel(x, y) != 0)
        .count();
    let found = differences(doubled);
    interrupt_restore(interrupts);
    say!("small copy: {result:?} in {took} us, {outside} changed outside");
    report("inside it", found);

    // Leave the test picture on the screen for a moment.
    let _ = g2d.copy(picture, source, on_screen, full);
    let start = micros();
    while micros().wrapping_sub(start) < 4_000_000 {
        // SAFETY: Nothing else uses the watchdog meanwhile.
        unsafe { platform::feed_watchdog() };
    }
}
