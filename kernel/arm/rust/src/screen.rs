//! The 240x240 ST7789 display as the screen of the system.
//!
//! Programs draw into a picture in memory. The connection is slow: a full picture
//! takes a quarter of a second. So only the pixels that changed are sent, and
//! interrupts can happen after every row.

use core::cell::RefCell;
use core::ptr::{addr_of, addr_of_mut};

use mantos_core::graphics::{Canvas, GraphicsInfo};
use mantos_core::hid::MouseEvent;
use mantos_core::screen::{Claim, Owners, Screen};

use crate::board;
use crate::driver::{DriverError, TimeSource};
use crate::gpio::{GpioDriver, SharedGpio};
use crate::interrupts;
use crate::mmio::Mmio;
use crate::spi::{configure_spi0_pins, SpiBus, SpiDriver};
use crate::st7789::{rgb565, Config, Pins, Rect, Rotation, St7789Driver};

pub const SIZE: usize = 240;

const SPI_CORE_CLOCK_HZ: u32 = 250_000_000;
const SPI_MAX_POLLS: usize = 100_000;
const SPI_SPEED_HZ: u32 = 4_000_000;
const CHIP_SELECT: u8 = 8;
/// No backlight pin: the output stage of GPIO18 on this board no longer works
/// and nothing measurable is connected to it. The backlight needs its own supply.
const PINS: Pins = Pins {
    dc: 25,
    reset: Some(27),
    backlight: None,
};

type Gpio = SharedGpio<'static, Option<GpioDriver<Mmio>>>;
pub type Panel = St7789Driver<SpiDriver<Mmio, Gpio>, Gpio, Timer>;

static mut GPIO: RefCell<Option<GpioDriver<Mmio>>> = RefCell::new(None);
static mut PANEL: Option<Panel> = None;
static mut CANVAS: Canvas = Canvas::EMPTY;
static mut PIXELS: [u32; SIZE * SIZE] = [0; SIZE * SIZE];
/// What the display shows, in its own format.
#[no_mangle]
pub static mut SCREEN_SHOWN: [u16; SIZE * SIZE] = [0; SIZE * SIZE];
/// Not zero while [`SCREEN_SHOWN`] changes from one picture to the next.
#[no_mangle]
pub static mut SCREEN_SENDING: u32 = 0;
/// The process that draws.
static OWNER: Owners<1> = Owners::new();
static mut PICTURES: u32 = 0;

pub struct Timer;

impl TimeSource for Timer {
    fn now(&mut self) -> Result<u32, DriverError> {
        Ok(board::now())
    }

    fn delay_us(&mut self, duration: u32) -> Result<(), DriverError> {
        let start = board::now();
        // A stopped timer must fail instead of spinning forever. The watchdog
        // remains independent of this bound.
        let limit = duration.saturating_mul(16).saturating_add(1024);
        for _ in 0..limit {
            if board::now().wrapping_sub(start) >= duration {
                return Ok(());
            }
        }
        Err(DriverError::Timeout)
    }
}

/// The orientation of the Python library that showed a picture from Linux.
pub fn panel_config() -> Result<Config, DriverError> {
    let mut config = Config::new(SIZE as u16, SIZE as u16)?;
    config.rotation = Rotation::R90;
    Ok(config)
}

/// Resets the display and turns it on, which takes 0.7 seconds. It shows what is
/// left in its memory.
///
/// # Safety
/// Call once. Nothing else may use the pins of the display or SPI0.
pub unsafe fn open_panel() -> Result<Panel, DriverError> {
    let registers = Mmio::gpio().map_err(|_| DriverError::Io)?;
    let spi = Mmio::spi().map_err(|_| DriverError::Io)?;
    GPIO = RefCell::new(Some(GpioDriver::new(registers)));
    let gpio = &*addr_of!(GPIO);
    let mut bus = SpiDriver::new(
        spi,
        SharedGpio::new(gpio),
        CHIP_SELECT,
        false,
        SPI_CORE_CLOCK_HZ,
        SPI_MAX_POLLS,
    )?;
    configure_spi0_pins(bus.gpio_mut(), CHIP_SELECT)?;
    bus.set_chip_select(false)?;
    let mut panel = St7789Driver::new(bus, SharedGpio::new(gpio), Timer, panel_config()?, PINS)?;
    panel.initialize(SPI_SPEED_HZ)?;
    Ok(panel)
}

/// Prepares the display for programs. It is black afterwards.
///
/// # Safety
/// As for [`open_panel`].
#[export_name = "screen_initialize"]
#[inline(never)]
pub unsafe fn initialize() -> Result<(), DriverError> {
    let mut panel = open_panel()?;
    panel.clear(0)?;
    let info = GraphicsInfo::rgb(SIZE as u32, SIZE as u32);
    CANVAS = Canvas::new(info, addr_of!(PIXELS) as usize);
    PANEL = Some(panel);
    Ok(())
}

/// Gives the screen to a process, unless another one has it or there is none.
pub fn acquire(process: u32) -> Option<&'static Canvas> {
    // SAFETY: Only `initialize` writes them, before the first program starts.
    unsafe {
        if (*addr_of!(PANEL)).is_some() && OWNER.claim(0, process) == Claim::New {
            let canvas = &*addr_of!(CANVAS);
            // The last owner may have been stopped while its picture was sent.
            canvas.mark_dirty(canvas.bounds());
        }
    }
    canvas_of(process)
}

/// The picture, if this process has the screen.
pub fn canvas_of(process: u32) -> Option<&'static Canvas> {
    // SAFETY: As for `acquire`.
    OWNER.owns(0, process).then(|| unsafe { &*addr_of!(CANVAS) })
}

/// Matches the PC console rule: with no owner, input is available; otherwise
/// only the owner may read it.
pub fn st7789_input_allowed(process: u32) -> bool {
    OWNER.input_open(0, process)
}

/// Keyboard input belongs to the desktop only while it owns the HDMI picture.
/// Otherwise the existing ST7789 rule remains unchanged.
pub fn input_allowed(process: u32) -> bool {
    #[cfg(all(target_arch = "arm", feature = "hdmi"))]
    if crate::hdmi::desktop_active() {
        return crate::hdmi::input_allowed(process);
    }
    st7789_input_allowed(process)
}

/// The last picture stays visible on either display.
pub fn release(process: u32) {
    #[cfg(all(target_arch = "arm", feature = "hdmi"))]
    crate::hdmi::release(process);
    OWNER.release(process);
}

/// The screen, as the graphics calls of programs see it. It has no images of
/// palette numbers, no other sizes and no pointer.
pub struct Display;

impl Screen for Display {
    const IMAGES: bool = false;

    fn acquire(process: u32) -> Option<&'static Canvas> {
        acquire(process)
    }

    fn canvas_of(process: u32) -> Option<&'static Canvas> {
        canvas_of(process)
    }

    fn present(canvas: &'static Canvas) -> bool {
        present(canvas)
    }

    fn read_mouse() -> Option<MouseEvent> {
        crate::input::read_mouse()
    }
}

/// How many pictures were shown completely.
pub fn pictures() -> u32 {
    unsafe { addr_of!(PICTURES).read_volatile() }
}

/// The first and last column that differ from what the display shows.
fn changed_columns(row: &[u32], shown: &[u16]) -> Option<(usize, usize)> {
    let differs = |column: &usize| color(row[*column]) != shown[*column];
    let first = (0..row.len()).find(differs)?;
    Some((first, (first..row.len()).rfind(differs)?))
}

fn color(rgb: u32) -> u16 {
    rgb565((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

unsafe fn show_row(y: usize) -> Result<(), DriverError> {
    let row = y * SIZE..(y + 1) * SIZE;
    let pixels = &(&*addr_of!(PIXELS))[row.clone()];
    let shown = &mut (&mut *addr_of_mut!(SCREEN_SHOWN))[row];
    let Some((first, last)) = changed_columns(pixels, shown) else {
        return Ok(());
    };
    let changed = &mut shown[first..=last];
    for (target, &rgb) in changed.iter_mut().zip(&pixels[first..=last]) {
        *target = color(rgb);
    }
    let rect = Rect::new(first as u16, y as u16, last as u16, y as u16);
    let panel = (*addr_of_mut!(PANEL)).as_mut();
    panel
        .ok_or(DriverError::InvalidState)?
        .write_rect(rect, changed)
}

#[cfg(feature = "usb-diagnosis")]
/// Shows the latest USB diagnostic lines without requiring a process to own the screen.
pub fn usb_diagnosis(text: &[u8]) {
    static FONT: &[u8; 3072] = include_bytes!("../../../shared/assets/spleen-8x16.dat");
    let canvas = unsafe { &*addr_of!(CANVAS) };
    canvas.fill(canvas.bounds(), 0);
    let pixels = unsafe { &mut *addr_of_mut!(PIXELS) };
    let mut lines = text.split(|byte| *byte == b'\n').rev();
    for (row, line) in lines.by_ref().take(14).enumerate() {
        let y0 = (13 - row) * 16;
        for (column, byte) in line.iter().take(29).enumerate() {
            if !(0x20..=0x7e).contains(byte) {
                continue;
            }
            let glyph = (usize::from(*byte - 0x20)) * 16;
            for y in 0..16 {
                let bits = FONT[glyph + y];
                for x in 0..8 {
                    if bits & (0x80 >> x) != 0 {
                        pixels[(y0 + y) * SIZE + 8 + column * 8 + x] = 0x00ff_ffff;
                    }
                }
            }
        }
    }
    canvas.mark_dirty(canvas.bounds());
    present(canvas);
}

/// Sends the picture of the running process. The process may be interrupted, or
/// even stopped, after each row. The checks replace this function and
/// [`initialize`] to simulate a broken display.
#[export_name = "screen_present"]
#[inline(never)]
pub fn present(canvas: &Canvas) -> bool {
    unsafe { addr_of_mut!(SCREEN_SENDING).write_volatile(1) };
    for y in canvas.dirty_region().rows() {
        if unsafe { show_row(y) }.is_err() {
            return false;
        }
        interrupts::handle_pending();
    }
    canvas.clear_dirty();
    unsafe {
        addr_of_mut!(SCREEN_SENDING).write_volatile(0);
        PICTURES = PICTURES.wrapping_add(1);
    }
    true
}
