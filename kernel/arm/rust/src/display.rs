//! Standalone ST7789 bring-up image. Build and emulate only; no deployment.
#![no_std]
#![no_main]

use core::cell::RefCell;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use mantos_arm_smoke::driver::{DriverError, TimeSource};
use mantos_arm_smoke::gpio::{GpioDriver, SharedGpio};
use mantos_arm_smoke::mmio::Mmio;
use mantos_arm_smoke::spi::{configure_spi0_pins, SpiBus, SpiDriver};
use mantos_arm_smoke::st7789::{Config, Pins, St7789Driver};

const SPI_CORE_CLOCK_HZ: u32 = 250_000_000;
const SPI_MAX_POLLS: usize = 100_000;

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

fn run_inner() -> Result<(), DriverError> {
    let gpio = unsafe { Mmio::gpio() }.map_err(|_| DriverError::Io)?;
    let spi = unsafe { Mmio::spi() }.map_err(|_| DriverError::Io)?;
    unsafe {
        addr_of_mut!(GPIO_CELL).write(RefCell::new(Some(GpioDriver::new(gpio))));
    }
    let cell = unsafe { &*addr_of_mut!(GPIO_CELL) };
    let mut spi_driver = SpiDriver::new(
        spi,
        SharedGpio::new(cell),
        8,
        false,
        SPI_CORE_CLOCK_HZ,
        SPI_MAX_POLLS,
    )?;
    configure_spi0_pins(spi_driver.gpio_mut(), 8)?;
    spi_driver.set_chip_select(false)?;

    let config = Config::new(240, 240)?;
    let pins = Pins {
        dc: 25,
        reset: Some(27),
        backlight: Some(18),
    };
    let mut display = St7789Driver::new(
        spi_driver,
        SharedGpio::new(cell),
        Timer,
        config,
        pins,
    )?;
    display.initialize(4_000_000)?;
    display.clear(0xffff)?;
    display.time_mut().delay_us(100_000)?;
    display.color_bars()?;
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
    let result = match run_inner() {
        Ok(()) => 1,
        Err(error) => error_code(error),
    };
    unsafe {
        write_volatile(addr_of_mut!(DISPLAY_RESULT), result);
        drain();
    }
    loop {}
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
