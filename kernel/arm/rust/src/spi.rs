//! BCM2835 SPI0 contracts and a bounded, mockable polling driver.

use crate::driver::DriverError;
use crate::gpio::{validate_pin, Gpio, PinMode};

pub const SPI_BASE: u32 = 0x2020_4000;
/// Registers through DC, the highest register used by this driver.
pub const SPI_WINDOW_SIZE: u32 = 0x18;
pub const SPI_FIFO_SIZE: usize = 64;
/// DLEN is a 16-bit transfer-length field on this controller.
pub const SPI_MAX_TRANSFER_SIZE: usize = u16::MAX as usize;

/// GPIO9 MISO, GPIO10 MOSI and GPIO11 SCLK use ALT0 on BCM2835. GPIO8 is a
/// software-controlled chip-select output, not an SPI alternate-function pin.
pub const SPI0_DATA_GPIO_PINS: [u8; 3] = [9, 10, 11];

const SPI_CS_OFFSET: u32 = 0x00;
const SPI_FIFO_OFFSET: u32 = 0x04;
const SPI_CLK_OFFSET: u32 = 0x08;
const SPI_DLEN_OFFSET: u32 = 0x0c;

const SPI_CS_TA: u32 = 1 << 7;
const SPI_CS_DMAEN: u32 = 1 << 8;
const SPI_CS_INTD: u32 = 1 << 9;
const SPI_CS_INTR: u32 = 1 << 10;
const SPI_CS_CLEAR_TX: u32 = 1 << 4;
const SPI_CS_CLEAR_RX: u32 = 1 << 5;
const SPI_CS_CPHA: u32 = 1 << 2;
const SPI_CS_CPOL: u32 = 1 << 3;
const SPI_CS_CS_01: u32 = 1;
const SPI_CS_CS_10: u32 = 1 << 1;
const SPI_CS_DONE: u32 = 1 << 16;
const SPI_CS_RXD: u32 = 1 << 17;
const SPI_CS_TXD: u32 = 1 << 18;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpiMode {
    Mode0,
    Mode1,
    Mode2,
    Mode3,
}

/// Configures SPI0 data pins and the software chip select without changing
/// unrelated GPIO pins. The caller must not request native CS on GPIO8/9.
pub fn configure_spi0_pins<G: Gpio>(
    gpio: &mut G,
    chip_select: u8,
) -> Result<(), DriverError> {
    validate_pin(chip_select)?;
    if SPI0_DATA_GPIO_PINS.contains(&chip_select) {
        return Err(DriverError::InvalidArgument);
    }
    for pin in SPI0_DATA_GPIO_PINS {
        gpio.set_mode(pin, PinMode::Alternate(0))?;
    }
    gpio.set_mode(chip_select, PinMode::Output)?;
    Ok(())
}

impl SpiMode {
    fn cs_bits(self) -> u32 {
        match self {
            Self::Mode0 => 0,
            Self::Mode1 => SPI_CS_CPHA,
            Self::Mode2 => SPI_CS_CPOL,
            Self::Mode3 => SPI_CS_CPOL | SPI_CS_CPHA,
        }
    }
}

pub fn validate_spi_config(_mode: SpiMode, speed_hz: u32) -> Result<(), DriverError> {
    if speed_hz == 0 {
        Err(DriverError::InvalidArgument)
    } else {
        Ok(())
    }
}

/// Calculates the even BCM2835 clock divider, including its slowest-divider
/// encoding. A returned zero means that the requested rate is too low.
pub fn clock_divider(core_clock_hz: u32, speed_hz: u32) -> Result<u32, DriverError> {
    if core_clock_hz == 0 || speed_hz == 0 {
        return Err(DriverError::InvalidArgument);
    }
    if speed_hz >= core_clock_hz / 2 {
        return Ok(2);
    }
    let mut divider = (core_clock_hz as u64 + speed_hz as u64 - 1) / speed_hz as u64;
    if divider & 1 != 0 {
        divider += 1;
    }
    if divider >= 65_536 {
        Ok(0)
    } else if divider < 2 {
        Ok(2)
    } else {
        Ok(divider as u32)
    }
}

/// Register access supplied by the platform. Implementations must return
/// rather than wait indefinitely for hardware.
pub trait RegisterIo {
    fn read(&mut self, address: u32) -> Result<u32, DriverError>;
    fn write(&mut self, address: u32, value: u32) -> Result<(), DriverError>;
}

/// SPI bus operations with explicit chip-select control.
///
/// `write_read` requires equal transmit and receive lengths. A write-only
/// transfer can use `write`; implementations must bound hardware waits.
pub trait SpiBus {
    fn configure(&mut self, mode: SpiMode, speed_hz: u32) -> Result<(), DriverError>;
    fn write(&mut self, data: &[u8]) -> Result<(), DriverError>;
    fn write_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), DriverError>;
    fn set_chip_select(&mut self, active: bool) -> Result<(), DriverError>;
}

/// SPI0 driver with a GPIO-controlled chip select.
///
/// Native chip select is disabled because `chip_select` is driven through the
/// separate `Gpio` transport. Transfers use the controller's 64-byte FIFO and
/// polling; `max_polls` bounds each transfer instead of relying on a timer.
pub struct SpiDriver<T, G> {
    io: T,
    gpio: G,
    chip_select: u8,
    chip_select_active_high: bool,
    core_clock_hz: u32,
    max_polls: usize,
    cs: u32,
    configured: bool,
}

impl<T: RegisterIo, G: Gpio> SpiDriver<T, G> {
    pub fn new(
        io: T,
        gpio: G,
        chip_select: u8,
        chip_select_active_high: bool,
        core_clock_hz: u32,
        max_polls: usize,
    ) -> Result<Self, DriverError> {
        validate_pin(chip_select)?;
        if SPI0_DATA_GPIO_PINS.contains(&chip_select) || core_clock_hz == 0 || max_polls == 0 {
            return Err(DriverError::InvalidArgument);
        }
        Ok(Self {
            io,
            gpio,
            chip_select,
            chip_select_active_high,
            core_clock_hz,
            max_polls,
            cs: 0,
            configured: false,
        })
    }

    pub fn io(&self) -> &T {
        &self.io
    }

    pub fn io_mut(&mut self) -> &mut T {
        &mut self.io
    }

    pub fn gpio(&self) -> &G {
        &self.gpio
    }

    pub fn gpio_mut(&mut self) -> &mut G {
        &mut self.gpio
    }

    fn transfer(&mut self, tx: &[u8], rx: Option<&mut [u8]>) -> Result<(), DriverError> {
        if tx.len() > SPI_MAX_TRANSFER_SIZE
            || rx.as_ref().is_some_and(|buffer| buffer.len() != tx.len())
        {
            return Err(DriverError::InvalidArgument);
        }
        if tx.is_empty() {
            return Ok(());
        }
        if !self.configured {
            return Err(DriverError::InvalidState);
        }

        let setup_result = match self
            .io
            .write(SPI_BASE + SPI_DLEN_OFFSET, tx.len() as u32)
        {
            Ok(()) => self.io.write(SPI_BASE + SPI_CS_OFFSET, self.cs | SPI_CS_TA),
            Err(error) => Err(error),
        };
        let result = match setup_result {
            Ok(()) => self.transfer_polling(tx, rx),
            Err(error) => Err(error),
        };
        let reset_result = self.reset_hardware();
        match result {
            Err(error) => Err(error),
            Ok(()) => reset_result,
        }
    }

    fn transfer_polling(
        &mut self,
        tx: &[u8],
        mut rx: Option<&mut [u8]>,
    ) -> Result<(), DriverError> {
        let mut tx_position = 0;
        let mut rx_position = 0;

        for _ in 0..self.max_polls {
            let mut progress = false;
            while tx_position < tx.len() {
                let status = self.io.read(SPI_BASE + SPI_CS_OFFSET)?;
                if status & SPI_CS_TXD == 0 {
                    break;
                }
                self.io
                    .write(SPI_BASE + SPI_FIFO_OFFSET, tx[tx_position] as u32)?;
                tx_position += 1;
                progress = true;
            }
            while rx_position < tx.len() {
                let status = self.io.read(SPI_BASE + SPI_CS_OFFSET)?;
                if status & SPI_CS_RXD == 0 {
                    break;
                }
                let value = self.io.read(SPI_BASE + SPI_FIFO_OFFSET)? as u8;
                if let Some(buffer) = rx.as_mut() {
                    buffer[rx_position] = value;
                }
                rx_position += 1;
                progress = true;
            }
            if tx_position == tx.len() && rx_position == tx.len() {
                return Ok(());
            }
            if !progress {
                continue;
            }
        }
        Err(DriverError::Timeout)
    }

    fn reset_hardware(&mut self) -> Result<(), DriverError> {
        let current = self.io.read(SPI_BASE + SPI_CS_OFFSET)?;
        let value = (current
            & !(SPI_CS_TA | SPI_CS_DMAEN | SPI_CS_INTD | SPI_CS_INTR))
            | SPI_CS_DONE
            | SPI_CS_CLEAR_RX
            | SPI_CS_CLEAR_TX;
        self.io.write(SPI_BASE + SPI_CS_OFFSET, value)?;
        self.io.write(SPI_BASE + SPI_DLEN_OFFSET, 0)
    }
}

impl<T: RegisterIo, G: Gpio> SpiBus for SpiDriver<T, G> {
    fn configure(&mut self, mode: SpiMode, speed_hz: u32) -> Result<(), DriverError> {
        validate_spi_config(mode, speed_hz)?;
        self.configured = false;
        self.reset_hardware()?;
        let divider = clock_divider(self.core_clock_hz, speed_hz)?;
        // Both native CS bits set disable hardware CS; the GPIO owns CS.
        let cs = mode.cs_bits() | SPI_CS_CS_01 | SPI_CS_CS_10;
        self.io.write(SPI_BASE + SPI_CLK_OFFSET, divider)?;
        self.io.write(SPI_BASE + SPI_CS_OFFSET, cs)?;
        self.cs = cs;
        self.configured = true;
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<(), DriverError> {
        self.transfer(data, None)
    }

    fn write_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), DriverError> {
        if tx.len() != rx.len() {
            return Err(DriverError::InvalidArgument);
        }
        self.transfer(tx, Some(rx))
    }

    fn set_chip_select(&mut self, active: bool) -> Result<(), DriverError> {
        let high = if active {
            self.chip_select_active_high
        } else {
            !self.chip_select_active_high
        };
        self.gpio.write(self.chip_select, high)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpio::PinMode;

    struct MockSpiRegisters {
        registers: [u32; 6],
        tx: [u8; 16],
        tx_len: usize,
        rx: [u8; 16],
        rx_len: usize,
        rx_position: usize,
        tx_ready: bool,
        rx_ready: bool,
        dlen_writes: [u32; 4],
        dlen_count: usize,
        fail_read: bool,
        fail_write: bool,
    }

    impl MockSpiRegisters {
        fn new() -> Self {
            Self {
                registers: [0; 6],
                tx: [0; 16],
                tx_len: 0,
                rx: [0; 16],
                rx_len: 0,
                rx_position: 0,
                tx_ready: true,
                rx_ready: true,
                dlen_writes: [0; 4],
                dlen_count: 0,
                fail_read: false,
                fail_write: false,
            }
        }

        fn index(address: u32) -> Result<usize, DriverError> {
            if address < SPI_BASE
                || address >= SPI_BASE + SPI_WINDOW_SIZE
                || (address - SPI_BASE) & 3 != 0
            {
                return Err(DriverError::InvalidArgument);
            }
            Ok(((address - SPI_BASE) / 4) as usize)
        }
    }

    impl RegisterIo for MockSpiRegisters {
        fn read(&mut self, address: u32) -> Result<u32, DriverError> {
            if self.fail_read {
                return Err(DriverError::Io);
            }
            let index = Self::index(address)?;
            if address == SPI_BASE + SPI_FIFO_OFFSET {
                if self.rx_position >= self.rx_len {
                    return Ok(0);
                }
                let value = self.rx[self.rx_position];
                self.rx_position += 1;
                return Ok(value as u32);
            }
            if address == SPI_BASE + SPI_CS_OFFSET {
                let mut status = self.registers[index];
                if self.tx_ready {
                    status |= SPI_CS_TXD;
                }
                if self.rx_ready && self.rx_position < self.rx_len {
                    status |= SPI_CS_RXD;
                }
                return Ok(status);
            }
            Ok(self.registers[index])
        }

        fn write(&mut self, address: u32, value: u32) -> Result<(), DriverError> {
            if self.fail_write {
                return Err(DriverError::Io);
            }
            let index = Self::index(address)?;
            if address == SPI_BASE + SPI_FIFO_OFFSET {
                if self.tx_len >= self.tx.len() {
                    return Err(DriverError::Io);
                }
                self.tx[self.tx_len] = value as u8;
                self.tx_len += 1;
            } else if address == SPI_BASE + SPI_DLEN_OFFSET && self.dlen_count < 4 {
                self.dlen_writes[self.dlen_count] = value;
                self.dlen_count += 1;
            }
            self.registers[index] = value;
            Ok(())
        }
    }

    struct MockChipSelect {
        pin: u8,
        high: bool,
        modes: [PinMode; 54],
    }

    impl MockChipSelect {
        fn new(pin: u8) -> Self {
            Self {
                pin,
                high: false,
                modes: [PinMode::Input; 54],
            }
        }
    }

    impl Gpio for MockChipSelect {
        fn set_mode(&mut self, pin: u8, mode: PinMode) -> Result<(), DriverError> {
            validate_pin(pin)?;
            mode.validate()?;
            self.modes[pin as usize] = mode;
            Ok(())
        }

        fn read(&mut self, pin: u8) -> Result<bool, DriverError> {
            validate_pin(pin)?;
            Ok(self.high)
        }

        fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
            validate_pin(pin)?;
            if pin == self.pin {
                self.high = high;
            }
            Ok(())
        }
    }

    fn driver(
        registers: MockSpiRegisters,
        max_polls: usize,
    ) -> SpiDriver<MockSpiRegisters, MockChipSelect> {
        SpiDriver::new(
            registers,
            MockChipSelect::new(8),
            8,
            true,
            250_000_000,
            max_polls,
        )
        .unwrap()
    }

    #[test]
    fn spi_clock_and_mode_match_bcm2835_encoding() {
        assert!(SpiDriver::new(
            MockSpiRegisters::new(),
            MockChipSelect::new(9),
            9,
            false,
            250_000_000,
            16,
        )
        .is_err());
        assert_eq!(clock_divider(250_000_000, 4_000_000), Ok(64));
        assert_eq!(clock_divider(250_000_000, 1), Ok(0));
        assert_eq!(clock_divider(0, 4_000_000), Err(DriverError::InvalidArgument));

        let mut driver = driver(MockSpiRegisters::new(), 16);
        configure_spi0_pins(driver.gpio_mut(), 8).unwrap();
        for pin in SPI0_DATA_GPIO_PINS {
            assert_eq!(driver.gpio().modes[pin as usize], PinMode::Alternate(0));
        }
        assert_eq!(driver.gpio().modes[8], PinMode::Output);
        assert_eq!(
            configure_spi0_pins(driver.gpio_mut(), 10),
            Err(DriverError::InvalidArgument)
        );
        driver.configure(SpiMode::Mode3, 4_000_000).unwrap();
        assert_eq!(driver.io().registers[2], 64);
        assert_eq!(driver.io().registers[0] & 0x0f, 0x0f);
        driver.set_chip_select(true).unwrap();
        assert!(driver.gpio().high);
        driver.set_chip_select(false).unwrap();
        assert!(!driver.gpio().high);
    }

    #[test]
    fn spi_write_read_uses_bounded_fifo_and_resets_dlen() {
        let mut registers = MockSpiRegisters::new();
        registers.rx[..3].copy_from_slice(&[0xaa, 0xbb, 0xcc]);
        registers.rx_len = 3;
        let mut driver = driver(registers, 16);
        driver.configure(SpiMode::Mode0, 4_000_000).unwrap();
        let tx = [0x11, 0x22, 0x33];
        let mut rx = [0; 3];
        driver.write_read(&tx, &mut rx).unwrap();
        assert_eq!(rx, [0xaa, 0xbb, 0xcc]);
        assert_eq!(&driver.io().tx[..driver.io().tx_len], &tx);
        assert_eq!(driver.io().rx_position, 3);
        assert_eq!(driver.io().dlen_writes[0], 0);
        assert_eq!(driver.io().dlen_writes[1], 3);
        assert_eq!(driver.io().dlen_writes[2], 0);
    }

    #[test]
    fn spi_write_discards_received_bytes() {
        let mut registers = MockSpiRegisters::new();
        registers.rx_len = 2;
        let mut driver = driver(registers, 16);
        driver.configure(SpiMode::Mode0, 4_000_000).unwrap();
        driver.write(&[0x44, 0x55]).unwrap();
        assert_eq!(&driver.io().tx[..driver.io().tx_len], &[0x44, 0x55]);
        assert_eq!(driver.io().rx_position, 2);
    }

    #[test]
    fn spi_timeout_and_length_validation_are_bounded() {
        let mut registers = MockSpiRegisters::new();
        registers.tx_ready = false;
        registers.rx_ready = false;
        let mut driver = driver(registers, 2);
        driver.configure(SpiMode::Mode0, 4_000_000).unwrap();
        assert_eq!(driver.write(&[1]), Err(DriverError::Timeout));
        assert_ne!(driver.io().registers[0] & SPI_CS_DONE, 0);

        let mut rx = [0; 2];
        assert_eq!(
            driver.write_read(&[1], &mut rx),
            Err(DriverError::InvalidArgument)
        );
    }

    #[test]
    fn spi_propagates_register_errors() {
        let mut driver = driver(MockSpiRegisters::new(), 16);
        driver.io_mut().fail_write = true;
        assert_eq!(
            driver.configure(SpiMode::Mode0, 4_000_000),
            Err(DriverError::Io)
        );
    }
}
