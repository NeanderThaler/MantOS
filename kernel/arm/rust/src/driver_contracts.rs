use core::cell::RefCell;

use crate::driver::DriverError;
use crate::gpio::{
    validate_pin, Gpio, GpioDriver, PinMode, RegisterIo, SharedGpio, GPIO_BASE, GPIO_COUNT,
    GPIO_WINDOW_SIZE,
};
use crate::spi::{validate_spi_config, SpiBus, SpiMode};
use crate::st7789::{Config, Rotation};

struct MockGpio {
    modes: [PinMode; GPIO_COUNT as usize],
    levels: [bool; GPIO_COUNT as usize],
}

impl MockGpio {
    fn new() -> Self {
        Self {
            modes: [PinMode::Input; GPIO_COUNT as usize],
            levels: [false; GPIO_COUNT as usize],
        }
    }
}

impl Gpio for MockGpio {
    fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError> {
        validate_pin(pin)?;
        mode.validate()?;
        self.modes[pin as usize] = mode;
        Ok(())
    }

    fn read(&mut self, pin: u8) -> Result<bool, DriverError> {
        validate_pin(pin)?;
        Ok(self.levels[pin as usize])
    }

    fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
        validate_pin(pin)?;
        self.levels[pin as usize] = high;
        Ok(())
    }
}

struct MockSpi {
    mode: Option<SpiMode>,
    speed_hz: u32,
    selected: bool,
    data: [u8; 16],
    len: usize,
}

impl MockSpi {
    fn new() -> Self {
        Self {
            mode: None,
            speed_hz: 0,
            selected: false,
            data: [0; 16],
            len: 0,
        }
    }
}

impl SpiBus for MockSpi {
    fn configure(&mut self, mode: SpiMode, speed_hz: u32) -> Result<(), DriverError> {
        validate_spi_config(mode, speed_hz)?;
        self.mode = Some(mode);
        self.speed_hz = speed_hz;
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<(), DriverError> {
        if data.len() > self.data.len() {
            return Err(DriverError::InvalidArgument);
        }
        self.data[..data.len()].copy_from_slice(data);
        self.len = data.len();
        Ok(())
    }

    fn write_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), DriverError> {
        if tx.len() != rx.len() {
            return Err(DriverError::InvalidArgument);
        }
        self.write(tx)?;
        rx.copy_from_slice(&self.data[..tx.len()]);
        Ok(())
    }

    fn set_chip_select(&mut self, active: bool) -> Result<(), DriverError> {
        self.selected = active;
        Ok(())
    }
}

#[test]
fn gpio_contract_validates_pins_modes_and_levels() {
    let mut gpio = MockGpio::new();
    assert_eq!(
        gpio.write(GPIO_COUNT, true),
        Err(DriverError::InvalidArgument)
    );
    assert_eq!(
        gpio.set_mode(10, PinMode::Alternate(8)),
        Err(DriverError::InvalidArgument)
    );
    gpio.set_mode(10, PinMode::Output).unwrap();
    assert_eq!(gpio.modes[10], PinMode::Output);
    gpio.write(10, true).unwrap();
    assert!(gpio.read(10).unwrap());
}

#[test]
fn shared_gpio_forwards_and_rejects_empty_state() {
    let cell = RefCell::new(Some(MockGpio::new()));
    let mut shared = SharedGpio::new(&cell);
    shared.write(8, true).unwrap();
    assert!(cell.borrow().as_ref().unwrap().levels[8]);

    let empty = RefCell::new(None::<MockGpio>);
    let mut shared_empty = SharedGpio::new(&empty);
    assert_eq!(
        shared_empty.write(8, true),
        Err(DriverError::InvalidState)
    );

    let borrowed = cell.borrow();
    assert_eq!(shared.write(8, false), Err(DriverError::InvalidState));
    drop(borrowed);
    shared.write(8, false).unwrap();
}

#[test]
fn spi_contract_supports_configuration_transfer_and_chip_select() {
    let mut spi = MockSpi::new();
    assert_eq!(
        spi.configure(SpiMode::Mode0, 0),
        Err(DriverError::InvalidArgument)
    );
    spi.configure(SpiMode::Mode0, 4_000_000).unwrap();
    assert_eq!(spi.mode, Some(SpiMode::Mode0));
    assert_eq!(spi.speed_hz, 4_000_000);
    spi.set_chip_select(true).unwrap();
    assert!(spi.selected);
    let mut received = [0; 3];
    spi.write_read(&[0x2c, 0xff, 0xff], &mut received).unwrap();
    assert_eq!(received, [0x2c, 0xff, 0xff]);
    assert_eq!(spi.len, 3);
}

#[test]
fn st7789_config_rejects_empty_dimensions_and_offset_overflow() {
    assert_eq!(Config::new(0, 240), Err(DriverError::InvalidArgument));
    let mut config = Config::new(240, 320).unwrap();
    config.rotation = Rotation::R90;
    assert_eq!(config.rotated_dimensions(), (320, 240));
    config.width = u16::MAX;
    config.rotation = Rotation::R0;
    config.offset_left = 1;
    assert_eq!(config.validate(), Err(DriverError::InvalidArgument));
}

#[test]
fn st7789_config_validates_dimensions() {
    let config = Config::new(240, 240).unwrap();
    assert_eq!(config.validate(), Ok(()));
}

struct MockRegisters {
    registers: [u32; 16],
    fail_read: bool,
    fail_write: bool,
}

impl MockRegisters {
    fn new() -> Self {
        Self {
            registers: [0; 16],
            fail_read: false,
            fail_write: false,
        }
    }

    fn index(address: u32) -> Result<usize, DriverError> {
        if address < GPIO_BASE
            || address >= GPIO_BASE + GPIO_WINDOW_SIZE
            || (address - GPIO_BASE) & 3 != 0
        {
            return Err(DriverError::InvalidArgument);
        }
        Ok(((address - GPIO_BASE) / 4) as usize)
    }

    fn set(&mut self, offset: u32, value: u32) {
        self.registers[(offset / 4) as usize] = value;
    }

    fn get(&self, offset: u32) -> u32 {
        self.registers[(offset / 4) as usize]
    }
}

impl RegisterIo for MockRegisters {
    fn read(&mut self, address: u32) -> Result<u32, DriverError> {
        if self.fail_read {
            return Err(DriverError::Io);
        }
        Ok(self.registers[Self::index(address)?])
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), DriverError> {
        if self.fail_write {
            return Err(DriverError::Io);
        }
        let index = Self::index(address)?;
        self.registers[index] = value;
        Ok(())
    }
}

#[test]
fn gpio_driver_preserves_neighbors_and_maps_alternate_functions() {
    let mut registers = MockRegisters::new();
    registers.set(0x00, u32::MAX);
    let mut driver = GpioDriver::new(registers);

    driver.set_mode(3, PinMode::Output).unwrap();
    let expected = (u32::MAX & !(0b111 << 9)) | (1 << 9);
    assert_eq!(driver.io().get(0x00), expected);

    driver.set_mode(10, PinMode::Alternate(0)).unwrap();
    assert_eq!(driver.io().get(0x04) & 0b111, 4);
    assert_eq!(
        driver.set_mode(10, PinMode::Alternate(6)),
        Err(DriverError::InvalidArgument)
    );
}

#[test]
fn gpio_driver_uses_output_and_level_banks() {
    let mut driver = GpioDriver::new(MockRegisters::new());

    // BCM2835 ARM Peripherals: GPSET0/1 at 0x1c/0x20, GPCLR0/1 at 0x28/0x2c.
    driver.write(25, true).unwrap();
    assert_eq!(driver.io().get(0x1c), 1 << 25);
    driver.write(25, false).unwrap();
    assert_eq!(driver.io().get(0x28), 1 << 25);
    driver.write(33, true).unwrap();
    assert_eq!(driver.io().get(0x20), 1 << 1);
    driver.write(33, false).unwrap();
    assert_eq!(driver.io().get(0x2c), 1 << 1);

    driver.io_mut().set(0x34, 1 << 5);
    assert!(driver.read(5).unwrap());
    assert!(!driver.read(6).unwrap());
    driver.io_mut().set(0x38, 1 << 1);
    assert!(driver.read(33).unwrap());
}

#[test]
fn gpio_driver_propagates_register_errors() {
    let mut driver = GpioDriver::new(MockRegisters::new());
    driver.io_mut().fail_read = true;
    assert_eq!(driver.read(0), Err(DriverError::Io));

    driver.io_mut().fail_read = false;
    driver.io_mut().fail_write = true;
    assert_eq!(driver.write(0, true), Err(DriverError::Io));
}
