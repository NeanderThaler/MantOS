//! Standalone ST7789 image: draws a test picture, reads it back from the
//! panel and reports the result through the LEDs and the reset time.
//! It contains no SD card code.
#![no_std]
#![no_main]

use core::cell::RefCell;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use mantos_arm_smoke::driver::{DriverError, TimeSource};
use mantos_arm_smoke::gpio::{Gpio, GpioDriver, SharedGpio};
use mantos_arm_smoke::mmio::Mmio;
use mantos_arm_smoke::native_card::{native_log_feed_watchdog, Report};
use mantos_arm_smoke::spi::{configure_spi0_pins, SpiBus, SpiDriver};
use mantos_arm_smoke::st7789::{
    madctl_value, rgb565_from_read, Config, Pins, Rect, Rotation, SharedDataLine, St7789Driver,
    RAMRD, RDDCOLMOD, RDDID, RDDMADCTL, RDDPM,
};

const SPI_CORE_CLOCK_HZ: u32 = 250_000_000;
const SPI_MAX_POLLS: usize = 100_000;
const SPI_SPEED_HZ: u32 = 4_000_000;

/// No backlight pin: the output stage of GPIO18 on this board no longer works
/// and nothing measurable is connected to it. The backlight needs its own supply.
const PINS: Pins = Pins {
    dc: 25,
    reset: Some(27),
    backlight: None,
};
const CHIP_SELECT: u8 = 8;
const LINE: SharedDataLine = SharedDataLine {
    clock: 11,
    data: 10,
    spi_function: 0,
};

const SIZE: u16 = 240;
/// Awake, display on, normal mode, booster on.
const POWER_MODE_ON: u8 = 0x9c;
const VERIFY_ROW_STEP: usize = 8;
/// The watchdog is not refreshed later than this after entry. Only the final
/// report, which has its own deadline, may extend the run further.
const WORK_DEADLINE_MICROS: u32 = 36_000_000;

const WHITE: u16 = 0xffff;
const BLACK: u16 = 0x0000;
const RED: u16 = 0xf800;
const GREEN: u16 = 0x07e0;
const BLUE: u16 = 0x001f;
const YELLOW: u16 = 0xffe0;
const CYAN: u16 = 0x07ff;
const MAGENTA: u16 = 0xf81f;
/// Color, its letter and the ink of the letter, from left to right.
const BARS: [(u16, u8, u16); 6] = [
    (RED, b'R', WHITE),
    (GREEN, b'G', BLACK),
    (BLUE, b'B', WHITE),
    (YELLOW, b'Y', BLACK),
    (CYAN, b'C', BLACK),
    (MAGENTA, b'M', WHITE),
];

/// 8x16 glyphs for characters from 0x20, shared with the PC desktop.
static FONT: &[u8; 3072] = include_bytes!("../../../x64/assets/spleen-8x16.dat");

static mut GPIO_CELL: RefCell<Option<GpioDriver<Mmio>>> = RefCell::new(None);
#[no_mangle]
pub static mut DISPLAY_RESULT: u32 = 0;

fn drain() {
    unsafe {
        core::arch::asm!("mcr p15, 0, {}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags));
    }
}

fn timer_now() -> u32 {
    drain();
    let value = unsafe { read_volatile(0x2000_3004 as *const u32) };
    drain();
    value
}

fn delay(duration: u32) -> Result<(), DriverError> {
    let start = timer_now();
    // A stopped timer must fail instead of spinning forever. The watchdog
    // remains independent of this bound.
    let limit = duration.saturating_mul(16).saturating_add(1024);
    for _ in 0..limit {
        if timer_now().wrapping_sub(start) >= duration {
            return Ok(());
        }
    }
    Err(DriverError::Timeout)
}

struct Timer;

impl TimeSource for Timer {
    fn now(&mut self) -> Result<u32, DriverError> {
        Ok(timer_now())
    }

    fn delay_us(&mut self, microseconds: u32) -> Result<(), DriverError> {
        delay(microseconds)
    }
}

/// The step that failed: the number of LED flashes, and 30 more seconds each
/// until the reset.
#[derive(Clone, Copy)]
enum Stage {
    Initialize = 1,
    Draw = 2,
    PanelStatus = 3,
    PanelPixels = 4,
}

struct Failure {
    stage: Stage,
    error: DriverError,
}

fn at(stage: Stage) -> impl Fn(DriverError) -> Failure {
    move |error| Failure { stage, error }
}

/// Called once after each completed step, never from a loop.
fn milestone(entered: u32) -> u32 {
    let elapsed = timer_now().wrapping_sub(entered);
    if elapsed < WORK_DEADLINE_MICROS {
        unsafe { native_log_feed_watchdog() };
    }
    elapsed / 1000
}

fn ink(text: &[u8], scale: u16, x: u16, y: u16) -> bool {
    let (column, row) = (x / (8 * scale), y / (16 * scale));
    if row != 0 || column as usize >= text.len() {
        return false;
    }
    let glyph = (text[column as usize] - 0x20) as usize * 16;
    let bits = FONT[glyph + (y / scale) as usize];
    bits & (0x80 >> (x / scale % 8)) != 0
}

/// The test picture. The white frame lies on the outermost pixels, so an
/// offset hides one of its sides. The red square marks the top left corner;
/// text shows mirroring; labeled bars show swapped or inverted colors.
fn pixel(x: u16, y: u16) -> u16 {
    if x < 2 || y < 2 || x >= SIZE - 2 || y >= SIZE - 2 {
        return WHITE;
    }
    if (6..22).contains(&x) && (6..22).contains(&y) {
        return RED;
    }
    if y >= 140 {
        let index = (x / (SIZE / 6)) as usize;
        let (color, letter, ink_color) = BARS[index];
        let left = index as u16 * (SIZE / 6) + 12;
        return if x >= left && y >= 172 && ink(&[letter], 2, x - left, y - 172) {
            ink_color
        } else {
            color
        };
    }
    let lines: [(&[u8], u16, u16, u16); 2] =
        [(b"MantOS", 4, 24, 24), (b"native on Pi 1", 2, 8, 96)];
    for (text, scale, left, top) in lines {
        if x >= left && y >= top && ink(text, scale, x - left, y - top) {
            return WHITE;
        }
    }
    BLACK
}

fn row(y: u16) -> [u16; SIZE as usize] {
    let mut pixels = [0; SIZE as usize];
    for (x, value) in pixels.iter_mut().enumerate() {
        *value = pixel(x as u16, y);
    }
    pixels
}

fn run(entered: u32) -> Result<(), Failure> {
    let start = at(Stage::Initialize);
    let gpio = unsafe { Mmio::gpio() }.map_err(|_| start(DriverError::Io))?;
    let spi = unsafe { Mmio::spi() }.map_err(|_| start(DriverError::Io))?;
    unsafe {
        addr_of_mut!(GPIO_CELL).write(RefCell::new(Some(GpioDriver::new(gpio))));
    }
    let cell = unsafe { &*addr_of_mut!(GPIO_CELL) };
    let mut bus = SpiDriver::new(
        spi,
        SharedGpio::new(cell),
        CHIP_SELECT,
        false,
        SPI_CORE_CLOCK_HZ,
        SPI_MAX_POLLS,
    )
    .map_err(&start)?;
    configure_spi0_pins(bus.gpio_mut(), CHIP_SELECT).map_err(&start)?;
    bus.set_chip_select(false).map_err(&start)?;

    // The orientation of the Python library that showed a picture from Linux.
    let mut config = Config::new(SIZE, SIZE).map_err(&start)?;
    config.rotation = Rotation::R90;
    let mut display =
        St7789Driver::new(bus, SharedGpio::new(cell), Timer, config, PINS).map_err(&start)?;
    display.initialize(SPI_SPEED_HZ).map_err(&start)?;
    let initialized_ms = milestone(entered);

    let draw = at(Stage::Draw);
    for y in 0..SIZE {
        display
            .write_rect(Rect::new(0, y, SIZE - 1, y), &row(y))
            .map_err(&draw)?;
    }
    let drawn_ms = milestone(entered);

    let status = at(Stage::PanelStatus);
    let mut id = [0; 3];
    display.read(LINE, RDDID, 1, &mut id).map_err(&status)?;
    let mut registers = [0; 3];
    for (value, command) in registers.iter_mut().zip([RDDPM, RDDMADCTL, RDDCOLMOD]) {
        display
            .read(LINE, command, 0, core::slice::from_mut(value))
            .map_err(&status)?;
    }
    let released = display.gpio_mut().read(27).map_err(&status)?;

    let pixels = at(Stage::PanelPixels);
    let mut wrong = 0u16;
    for y in (0..SIZE).step_by(VERIFY_ROW_STEP) {
        let mut raw = [0; SIZE as usize * 3];
        display
            .set_address(Rect::new(0, y, SIZE - 1, y))
            .map_err(&pixels)?;
        display.read(LINE, RAMRD, 8, &mut raw).map_err(&pixels)?;
        for (value, expected) in raw.chunks_exact(3).zip(row(y)) {
            if rgb565_from_read([value[0], value[1], value[2]]) != expected {
                wrong = wrong.saturating_add(1);
            }
        }
    }
    let verified_ms = milestone(entered);

    // Linux can read this record after the reset: the panel keeps its memory,
    // and columns 240 to 319 are not visible.
    let mut record = [
        0x4d44,
        0x5350,
        2,
        u16::from_be_bytes([id[0], id[1]]),
        u16::from_be_bytes([id[2], registers[0]]),
        u16::from_be_bytes([registers[1], registers[2]]),
        released as u16,
        wrong,
        initialized_ms as u16,
        drawn_ms as u16,
        verified_ms as u16,
        0,
    ];
    record[11] = record.iter().fold(0u16, |sum, value| sum.wrapping_add(*value));
    let mut hidden = config;
    hidden.offset_top = 80;
    display.set_config(hidden).map_err(&pixels)?;
    let written = display.write_rect(Rect::new(160, 0, 171, 0), &record);
    display.set_config(config).map_err(&pixels)?;
    written.map_err(&pixels)?;

    if registers != [POWER_MODE_ON, madctl_value(&config), 0x05] || !released {
        return Err(status(DriverError::Io));
    }
    if wrong != 0 {
        return Err(pixels(DriverError::Io));
    }
    Ok(())
}

fn error_code(error: DriverError) -> u32 {
    match error {
        DriverError::InvalidArgument => 0x101,
        DriverError::InvalidState => 0x102,
        DriverError::Timeout => 0x103,
        DriverError::Io => 0x104,
    }
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(_dtb: usize) -> ! {
    let entered = timer_now();
    let report = unsafe { Report::start() };
    let (stage, result) = match run(entered) {
        Ok(()) => (0, 1),
        Err(failure) => (
            failure.stage as u32,
            (failure.stage as u32) << 16 | error_code(failure.error),
        ),
    };
    unsafe {
        write_volatile(addr_of_mut!(DISPLAY_RESULT), result);
        drain();
        report.finish(stage)
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
