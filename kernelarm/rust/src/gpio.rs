//! BCM2835 GPIO contracts and a mockable register-level driver.

use core::cell::RefCell;

use crate::driver::DriverError;

pub const GPIO_COUNT: u8 = 54;
pub const GPIO_BASE: u32 = 0x2020_0000;
/// Registers through GPLEV1, the highest register used by this driver.
pub const GPIO_WINDOW_SIZE: u32 = 0x3c;

const GPFSEL_BASE: u32 = 0x00;
const GPSET_BASE: u32 = 0x20;
const GPCLR_BASE: u32 = 0x2c;
const GPLEV_BASE: u32 = 0x34;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinMode {
    Input,
    Output,
    Alternate(u8),
}

impl PinMode {
    pub fn validate(self) -> Result<(), DriverError> {
        match self {
            Self::Alternate(function) if function > 5 => Err(DriverError::InvalidArgument),
            _ => Ok(()),
        }
    }
}

pub fn validate_pin(pin: u8) -> Result<(), DriverError> {
    if pin >= GPIO_COUNT {
        Err(DriverError::InvalidArgument)
    } else {
        Ok(())
    }
}

/// Register access supplied by the platform. Implementations must return
/// rather than wait indefinitely for hardware.
pub trait RegisterIo {
    fn read(&mut self, address: u32) -> Result<u32, DriverError>;
    fn write(&mut self, address: u32, value: u32) -> Result<(), DriverError>;
}

/// Platform GPIO operations. Implementations own their pin mappings and must
/// preserve unrelated pins during read-modify-write register updates.
pub trait Gpio {
    fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError>;
    fn read(&mut self, pin: u8) -> Result<bool, DriverError>;
    fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError>;
}

/// Shares one GPIO owner between SPI chip select and display control pins.
/// Borrowing is synchronous and never spans a hardware wait.
pub struct SharedGpio<'a, G>(pub &'a RefCell<G>);

impl<'a, G> SharedGpio<'a, G> {
    pub const fn new(gpio: &'a RefCell<G>) -> Self {
        Self(gpio)
    }
}

impl<'a, G: Gpio> Gpio for SharedGpio<'a, G> {
    fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError> {
        self.0
            .try_borrow_mut()
            .map_err(|_| DriverError::InvalidState)?
            .set_mode(pin, mode)
    }

    fn read(&mut self, pin: u8) -> Result<bool, DriverError> {
        self.0
            .try_borrow_mut()
            .map_err(|_| DriverError::InvalidState)?
            .read(pin)
    }

    fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
        self.0
            .try_borrow_mut()
            .map_err(|_| DriverError::InvalidState)?
            .write(pin, high)
    }
}

impl<T: Gpio> Gpio for Option<T> {
    fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError> {
        self.as_mut()
            .ok_or(DriverError::InvalidState)?
            .set_mode(pin, mode)
    }

    fn read(&mut self, pin: u8) -> Result<bool, DriverError> {
        self.as_mut()
            .ok_or(DriverError::InvalidState)?
            .read(pin)
    }

    fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
        self.as_mut()
            .ok_or(DriverError::InvalidState)?
            .write(pin, high)
    }
}

/// BCM2835 GPIO driver generic over its register transport.
pub struct GpioDriver<T> {
    io: T,
}

impl<T: RegisterIo> GpioDriver<T> {
    pub const fn new(io: T) -> Self {
        Self { io }
    }

    pub fn io(&self) -> &T {
        &self.io
    }

    pub fn io_mut(&mut self) -> &mut T {
        &mut self.io
    }

    pub fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError> {
        validate_pin(pin)?;
        mode.validate()?;
        let value = match mode {
            PinMode::Input => 0,
            PinMode::Output => 1,
            PinMode::Alternate(function) => {
                alternate_value(function).ok_or(DriverError::InvalidArgument)?
            }
        };
        let (offset, shift) = select_register(pin);
        let address = GPIO_BASE + GPFSEL_BASE + offset;
        let current = self.io.read(address)?;
        let mask = 0b111 << shift;
        self.io.write(address, (current & !mask) | (value << shift))
    }

    pub fn read(&mut self, pin: u8) -> Result<bool, DriverError> {
        validate_pin(pin)?;
        let (offset, bit) = level_register(pin);
        let value = self.io.read(GPIO_BASE + offset)?;
        Ok(value & (1 << bit) != 0)
    }

    pub fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
        validate_pin(pin)?;
        let (set_offset, clear_offset, bit) = output_registers(pin);
        if high {
            self.io.write(GPIO_BASE + set_offset, 1 << bit)
        } else {
            self.io.write(GPIO_BASE + clear_offset, 1 << bit)
        }
    }
}

impl<T: RegisterIo> Gpio for GpioDriver<T> {
    fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError> {
        GpioDriver::set_mode(self, pin, mode)
    }

    fn read(&mut self, pin: u8) -> Result<bool, DriverError> {
        GpioDriver::read(self, pin)
    }

    fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
        GpioDriver::write(self, pin, high)
    }
}

fn select_register(pin: u8) -> (u32, u32) {
    let pin = pin as u32;
    ((pin / 10) * 4, (pin % 10) * 3)
}

fn output_registers(pin: u8) -> (u32, u32, u32) {
    let pin = pin as u32;
    let bank = pin / 32;
    (GPSET_BASE + bank * 4, GPCLR_BASE + bank * 4, pin % 32)
}

fn level_register(pin: u8) -> (u32, u32) {
    let pin = pin as u32;
    (GPLEV_BASE + (pin / 32) * 4, pin % 32)
}

fn alternate_value(function: u8) -> Option<u32> {
    match function {
        0 => Some(4), // ALT0
        1 => Some(5), // ALT1
        2 => Some(6), // ALT2
        3 => Some(7), // ALT3
        4 => Some(3), // ALT4
        5 => Some(2), // ALT5
        _ => None,
    }
}
