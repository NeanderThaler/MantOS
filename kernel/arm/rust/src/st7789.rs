//! ST7789 configuration, protocol, and streaming RGB565 rendering.

use crate::driver::{DriverError, TimeSource};
use crate::gpio::{validate_pin, Gpio, PinMode};
use crate::spi::{SpiBus, SpiMode, SPI_MAX_TRANSFER_SIZE};

pub const DEFAULT_CHUNK_SIZE: usize = 4096;
const PIXEL_BLOCK_BYTES: usize = 4096;
const PIXELS_PER_BLOCK: usize = PIXEL_BLOCK_BYTES / 2;

/// Read commands answered on the shared data line.
pub const RDDID: u8 = 0x04;
pub const RDDPM: u8 = 0x0a;
pub const RDDMADCTL: u8 = 0x0b;
pub const RDDCOLMOD: u8 = 0x0c;
pub const RAMRD: u8 = 0x2e;

const SWRESET: u8 = 0x01;
const SLPOUT: u8 = 0x11;
const INVOFF: u8 = 0x20;
const INVON: u8 = 0x21;
const DISPON: u8 = 0x29;
const CASET: u8 = 0x2a;
const PASET: u8 = 0x2b;
const RAMWR: u8 = 0x2c;
const MADCTL: u8 = 0x36;
const COLMOD: u8 = 0x3a;
const FRMCTR2: u8 = 0xb2;
const GCTRL: u8 = 0xb7;
const VCOMS: u8 = 0xbb;
const LCMCTRL: u8 = 0xc0;
const VDVVRHEN: u8 = 0xc2;
const VRHS: u8 = 0xc3;
const VDVSET: u8 = 0xc4;
const FRCTR2: u8 = 0xc6;
const PWCTRL1: u8 = 0xd0;
const GAMMA_POSITIVE: u8 = 0xe0;
const GAMMA_NEGATIVE: u8 = 0xe1;

const MADCTL_MY: u8 = 0x80;
const MADCTL_MX: u8 = 0x40;
const MADCTL_MV: u8 = 0x20;
const MADCTL_BGR: u8 = 0x08;

const POSITIVE_GAMMA: [u8; 14] = [
    0xd0, 0x04, 0x0d, 0x11, 0x13, 0x2b, 0x3f, 0x54, 0x4c, 0x18, 0x0d, 0x0b, 0x1f, 0x23,
];
const NEGATIVE_GAMMA: [u8; 14] = [
    0xd0, 0x04, 0x0c, 0x11, 0x13, 0x2c, 0x3f, 0x44, 0x51, 0x2f, 0x1f, 0x1f, 0x20, 0x23,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rotation {
    R0,
    R90,
    R180,
    R270,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    pub width: u16,
    pub height: u16,
    pub rotation: Rotation,
    pub offset_left: u16,
    pub offset_top: u16,
    pub invert: bool,
    pub bgr: bool,
}

impl Config {
    pub const fn new(width: u16, height: u16) -> Result<Self, DriverError> {
        if width == 0 || height == 0 {
            return Err(DriverError::InvalidArgument);
        }
        Ok(Self {
            width,
            height,
            rotation: Rotation::R0,
            offset_left: 0,
            offset_top: 0,
            invert: true,
            bgr: false,
        })
    }

    pub fn rotated_dimensions(&self) -> (u16, u16) {
        match self.rotation {
            Rotation::R0 | Rotation::R180 => (self.width, self.height),
            Rotation::R90 | Rotation::R270 => (self.height, self.width),
        }
    }

    /// Returns CASET/PASET offsets in controller coordinates. MV rotation
    /// swaps the native column and row offsets.
    pub fn address_offsets(&self) -> (u16, u16) {
        match self.rotation {
            Rotation::R0 | Rotation::R180 => (self.offset_left, self.offset_top),
            Rotation::R90 | Rotation::R270 => (self.offset_top, self.offset_left),
        }
    }

    pub fn validate(&self) -> Result<(), DriverError> {
        if self.width == 0
            || self.height == 0
            || (self.width != self.height
                && matches!(self.rotation, Rotation::R90 | Rotation::R270))
        {
            return Err(DriverError::InvalidArgument);
        }
        let (width, height) = self.rotated_dimensions();
        let (x_offset, y_offset) = self.address_offsets();
        width
            .checked_add(x_offset)
            .ok_or(DriverError::InvalidArgument)?;
        height
            .checked_add(y_offset)
            .ok_or(DriverError::InvalidArgument)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pins {
    pub dc: u8,
    pub reset: Option<u8>,
    pub backlight: Option<u8>,
}

impl Pins {
    pub const fn new(dc: u8) -> Self {
        Self {
            dc,
            reset: None,
            backlight: None,
        }
    }

    fn validate(&self) -> Result<(), DriverError> {
        validate_pin(self.dc)?;
        if let Some(pin) = self.reset {
            validate_pin(pin)?;
            if pin == self.dc {
                return Err(DriverError::InvalidArgument);
            }
        }
        if let Some(pin) = self.backlight {
            validate_pin(pin)?;
            if pin == self.dc || self.reset == Some(pin) {
                return Err(DriverError::InvalidArgument);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Polarity {
    pub reset_active_low: bool,
    pub backlight_active_high: bool,
}

impl Default for Polarity {
    fn default() -> Self {
        Self {
            reset_active_low: true,
            backlight_active_high: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
}

impl Rect {
    pub const fn new(x0: u16, y0: u16, x1: u16, y1: u16) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub fn area(&self) -> Result<usize, DriverError> {
        let width = self
            .x1
            .checked_sub(self.x0)
            .and_then(|value| value.checked_add(1))
            .ok_or(DriverError::InvalidArgument)?;
        let height = self
            .y1
            .checked_sub(self.y0)
            .and_then(|value| value.checked_add(1))
            .ok_or(DriverError::InvalidArgument)?;
        (width as usize)
            .checked_mul(height as usize)
            .ok_or(DriverError::InvalidArgument)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClipRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl ClipRect {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }
}

pub const fn rgb565(red: u8, green: u8, blue: u8) -> u16 {
    ((red as u16 & 0xf8) << 8) | ((green as u16 & 0xfc) << 3) | (blue as u16 >> 3)
}

pub const fn rgb565_bytes(color: u16) -> [u8; 2] {
    [(color >> 8) as u8, color as u8]
}

/// Converts one pixel returned by `RAMRD`: three bytes with six bits each.
pub const fn rgb565_from_read(pixel: [u8; 3]) -> u16 {
    rgb565(pixel[0], pixel[1], pixel[2])
}

/// The SPI clock and data pins, driven as plain GPIOs while reading.
///
/// The panel answers on the data line it also receives on (SDA), so its
/// contents can be read even when the module has no MISO connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedDataLine {
    pub clock: u8,
    pub data: u8,
    /// The alternate function that returns both pins to the SPI controller.
    pub spi_function: u8,
}

pub fn madctl_value(config: &Config) -> u8 {
    let rotation = match config.rotation {
        Rotation::R0 => 0,
        Rotation::R90 => MADCTL_MX | MADCTL_MV,
        Rotation::R180 => MADCTL_MY | MADCTL_MX,
        Rotation::R270 => MADCTL_MY | MADCTL_MV,
    };
    rotation | if config.bgr { MADCTL_BGR } else { 0 }
}

/// ST7789 protocol driver. Pixel coordinates are in the rotated visible
/// coordinate system; native offsets are swapped with the controller axes for
/// MV rotation.
pub struct St7789Driver<S, G, T> {
    bus: S,
    gpio: G,
    time: T,
    config: Config,
    pins: Pins,
    polarity: Polarity,
    chunk_size: usize,
    initialized: bool,
}

impl<S: SpiBus, G: Gpio, T: TimeSource> St7789Driver<S, G, T> {
    pub fn new(
        bus: S,
        gpio: G,
        time: T,
        config: Config,
        pins: Pins,
    ) -> Result<Self, DriverError> {
        config.validate()?;
        pins.validate()?;
        Ok(Self {
            bus,
            gpio,
            time,
            config,
            pins,
            polarity: Polarity::default(),
            chunk_size: DEFAULT_CHUNK_SIZE,
            initialized: false,
        })
    }

    pub fn bus(&self) -> &S {
        &self.bus
    }

    pub fn bus_mut(&mut self) -> &mut S {
        &mut self.bus
    }

    pub fn gpio(&self) -> &G {
        &self.gpio
    }

    pub fn gpio_mut(&mut self) -> &mut G {
        &mut self.gpio
    }

    pub fn time(&self) -> &T {
        &self.time
    }

    pub fn time_mut(&mut self) -> &mut T {
        &mut self.time
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn set_config(&mut self, config: Config) -> Result<(), DriverError> {
        config.validate()?;
        self.config = config;
        Ok(())
    }

    pub fn set_polarity(&mut self, polarity: Polarity) {
        self.polarity = polarity;
    }

    pub fn set_chunk_size(&mut self, chunk_size: usize) -> Result<(), DriverError> {
        if chunk_size == 0 || chunk_size > SPI_MAX_TRANSFER_SIZE {
            return Err(DriverError::InvalidArgument);
        }
        self.chunk_size = chunk_size;
        Ok(())
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    fn rendering<R>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<R, DriverError>,
    ) -> Result<R, DriverError> {
        let result = operation(self);
        if result.is_err() {
            let _ = self.set_backlight(false);
        }
        result
    }

    pub fn initialize(&mut self, speed_hz: u32) -> Result<(), DriverError> {
        self.initialized = false;
        let result = self.initialize_inner(speed_hz);
        match result {
            Ok(()) => {
                self.initialized = true;
                Ok(())
            }
            Err(error) => {
                let _ = self.set_backlight(false);
                Err(error)
            }
        }
    }

    fn initialize_inner(&mut self, speed_hz: u32) -> Result<(), DriverError> {
        self.gpio.set_mode(self.pins.dc, PinMode::Output)?;
        if let Some(pin) = self.pins.reset {
            self.gpio.set_mode(pin, PinMode::Output)?;
        }
        if let Some(pin) = self.pins.backlight {
            self.gpio.set_mode(pin, PinMode::Output)?;
        }
        self.gpio.write(self.pins.dc, true)?;
        self.set_backlight(false)?;
        self.bus.configure(SpiMode::Mode0, speed_hz)?;
        self.reset()?;

        self.command(SWRESET, &[])?;
        self.time.delay_us(150_000)?;
        self.command(MADCTL, &[madctl_value(&self.config)])?;
        self.command(FRMCTR2, &[0x0c, 0x0c, 0x00, 0x33, 0x33])?;
        self.command(COLMOD, &[0x05])?;
        self.command(GCTRL, &[0x14])?;
        self.command(VCOMS, &[0x37])?;
        self.command(LCMCTRL, &[0x2c])?;
        self.command(VDVVRHEN, &[0x01])?;
        self.command(VRHS, &[0x12])?;
        self.command(VDVSET, &[0x20])?;
        self.command(PWCTRL1, &[0xa4, 0xa1])?;
        self.command(FRCTR2, &[0x0f])?;
        self.command(GAMMA_POSITIVE, &POSITIVE_GAMMA)?;
        self.command(GAMMA_NEGATIVE, &NEGATIVE_GAMMA)?;
        self.command(if self.config.invert { INVON } else { INVOFF }, &[])?;
        self.command(SLPOUT, &[])?;
        self.command(DISPON, &[])?;
        self.time.delay_us(100_000)?;
        self.set_backlight(true)
    }

    pub fn reset(&mut self) -> Result<(), DriverError> {
        let Some(pin) = self.pins.reset else {
            return Ok(());
        };
        self.gpio.write(pin, self.reset_level(false))?;
        self.time.delay_us(100_000)?;
        self.gpio.write(pin, self.reset_level(true))?;
        self.time.delay_us(100_000)?;
        self.gpio.write(pin, self.reset_level(false))?;
        self.time.delay_us(100_000)
    }

    fn reset_level(&self, active: bool) -> bool {
        if self.polarity.reset_active_low {
            !active
        } else {
            active
        }
    }

    pub fn set_backlight(&mut self, on: bool) -> Result<(), DriverError> {
        let Some(pin) = self.pins.backlight else {
            return Ok(());
        };
        let high = if self.polarity.backlight_active_high {
            on
        } else {
            !on
        };
        self.gpio.write(pin, high)
    }

    fn command(&mut self, command: u8, data: &[u8]) -> Result<(), DriverError> {
        let result = match self.bus.set_chip_select(true) {
            Ok(()) => self.command_inner(command, data),
            Err(error) => Err(error),
        };
        let dc_result = self.gpio.write(self.pins.dc, true);
        let cs_result = self.bus.set_chip_select(false);
        finish_transaction(result, dc_result, cs_result)
    }

    fn command_inner(&mut self, command: u8, data: &[u8]) -> Result<(), DriverError> {
        self.gpio.write(self.pins.dc, false)?;
        self.bus.write(&[command])?;
        self.gpio.write(self.pins.dc, true)?;
        self.write_data_inner(data)
    }

    fn write_data_inner(&mut self, data: &[u8]) -> Result<(), DriverError> {
        for chunk in data.chunks(self.chunk_size) {
            self.bus.write(chunk)?;
        }
        Ok(())
    }

    pub fn set_window(&mut self, x0: u16, y0: u16, x1: u16, y1: u16) -> Result<(), DriverError> {
        self.set_address(Rect::new(x0, y0, x1, y1))?;
        self.command(RAMWR, &[])
    }

    /// Selects the pixels that the next `RAMWR` or `RAMRD` transfers.
    pub fn set_address(&mut self, rect: Rect) -> Result<(), DriverError> {
        self.validate_rect(rect)?;
        let Rect { x0, y0, x1, y1 } = rect;
        let (x_offset, y_offset) = self.config.address_offsets();
        let x0 = x0
            .checked_add(x_offset)
            .ok_or(DriverError::InvalidArgument)?;
        let x1 = x1
            .checked_add(x_offset)
            .ok_or(DriverError::InvalidArgument)?;
        let y0 = y0
            .checked_add(y_offset)
            .ok_or(DriverError::InvalidArgument)?;
        let y1 = y1
            .checked_add(y_offset)
            .ok_or(DriverError::InvalidArgument)?;
        self.command(
            CASET,
            &[(x0 >> 8) as u8, x0 as u8, (x1 >> 8) as u8, x1 as u8],
        )?;
        self.command(
            PASET,
            &[(y0 >> 8) as u8, y0 as u8, (y1 >> 8) as u8, y1 as u8],
        )
    }

    fn validate_rect(&self, rect: Rect) -> Result<(), DriverError> {
        let (width, height) = self.config.rotated_dimensions();
        if rect.x0 > rect.x1
            || rect.y0 > rect.y1
            || rect.x1 >= width
            || rect.y1 >= height
        {
            return Err(DriverError::InvalidArgument);
        }
        rect.area().map(|_| ())
    }

    pub fn clip_rect(&self, rect: ClipRect) -> Option<Rect> {
        let (width, height) = self.config.rotated_dimensions();
        if rect.x0 > rect.x1
            || rect.y0 > rect.y1
            || rect.x0 >= width as i32
            || rect.y0 >= height as i32
            || rect.x1 < 0
            || rect.y1 < 0
        {
            return None;
        }
        let x0 = rect.x0.max(0) as u16;
        let y0 = rect.y0.max(0) as u16;
        let x1 = rect.x1.min(width as i32 - 1) as u16;
        let y1 = rect.y1.min(height as i32 - 1) as u16;
        if x0 > x1 || y0 > y1 {
            None
        } else {
            Some(Rect::new(x0, y0, x1, y1))
        }
    }

    pub fn write_rect(&mut self, rect: Rect, pixels: &[u16]) -> Result<(), DriverError> {
        self.rendering(|this| {
            this.validate_rect(rect)?;
            if pixels.len() != rect.area()? {
                return Err(DriverError::InvalidArgument);
            }
            this.set_window(rect.x0, rect.y0, rect.x1, rect.y1)?;
            this.write_pixels(pixels)
        })
    }

    fn write_pixels(&mut self, pixels: &[u16]) -> Result<(), DriverError> {
        let result = match self.bus.set_chip_select(true) {
            Ok(()) => self.write_pixels_inner(pixels),
            Err(error) => Err(error),
        };
        let dc_result = self.gpio.write(self.pins.dc, true);
        let cs_result = self.bus.set_chip_select(false);
        finish_transaction(result, dc_result, cs_result)
    }

    fn write_pixels_inner(&mut self, pixels: &[u16]) -> Result<(), DriverError> {
        self.gpio.write(self.pins.dc, true)?;
        let mut bytes = [0u8; PIXEL_BLOCK_BYTES];
        let mut offset = 0;
        while offset < pixels.len() {
            let count = core::cmp::min(PIXELS_PER_BLOCK, pixels.len() - offset);
            for index in 0..count {
                let encoded = rgb565_bytes(pixels[offset + index]);
                bytes[index * 2] = encoded[0];
                bytes[index * 2 + 1] = encoded[1];
            }
            self.write_data_inner(&bytes[..count * 2])?;
            offset += count;
        }
        Ok(())
    }

    fn write_repeated(&mut self, color: u16, pixel_count: usize) -> Result<(), DriverError> {
        let result = match self.bus.set_chip_select(true) {
            Ok(()) => self.write_repeated_inner(color, pixel_count),
            Err(error) => Err(error),
        };
        let dc_result = self.gpio.write(self.pins.dc, true);
        let cs_result = self.bus.set_chip_select(false);
        finish_transaction(result, dc_result, cs_result)
    }

    fn write_repeated_inner(&mut self, color: u16, pixel_count: usize) -> Result<(), DriverError> {
        self.gpio.write(self.pins.dc, true)?;
        let encoded = rgb565_bytes(color);
        let mut bytes = [0u8; PIXEL_BLOCK_BYTES];
        let mut remaining = pixel_count;
        while remaining > 0 {
            let count = core::cmp::min(PIXELS_PER_BLOCK, remaining);
            for index in 0..count {
                bytes[index * 2] = encoded[0];
                bytes[index * 2 + 1] = encoded[1];
            }
            self.write_data_inner(&bytes[..count * 2])?;
            remaining -= count;
        }
        Ok(())
    }

    pub fn fill_rect(&mut self, rect: Rect, color: u16) -> Result<(), DriverError> {
        self.rendering(|this| {
            this.validate_rect(rect)?;
            this.set_window(rect.x0, rect.y0, rect.x1, rect.y1)?;
            this.write_repeated(color, rect.area()?)
        })
    }

    pub fn clear(&mut self, color: u16) -> Result<(), DriverError> {
        self.rendering(|this| {
            let (width, height) = this.config.rotated_dimensions();
            let pixel_count = (width as usize)
                .checked_mul(height as usize)
                .ok_or(DriverError::InvalidArgument)?;
            this.set_window(0, 0, width - 1, height - 1)?;
            this.write_repeated(color, pixel_count)
        })
    }

    /// Draws six vertical color bars directly into the controller RAM.
    pub fn color_bars(&mut self) -> Result<(), DriverError> {
        const COLORS: [u16; 6] = [0xffff, 0xf800, 0x07e0, 0x001f, 0x0000, 0xffe0];
        let (width, height) = self.config.rotated_dimensions();
        for x in 0..width {
            let color = COLORS[x as usize * COLORS.len() / width as usize];
            self.fill_rect(Rect::new(x, 0, x, height - 1), color)?;
        }
        Ok(())
    }

    /// Reads a register or, after [`Self::set_address`], pixel memory.
    /// `dummy_clocks` is 1 for `RDDID`, 8 for `RAMRD` and 0 for the
    /// single-byte registers. The pins return to the SPI controller afterwards.
    pub fn read(
        &mut self,
        line: SharedDataLine,
        command: u8,
        dummy_clocks: u8,
        output: &mut [u8],
    ) -> Result<(), DriverError> {
        let result = self.read_inner(line, command, dummy_clocks, output);
        // End the read first: only then does the panel release the data line.
        let cs_result = self.bus.set_chip_select(false);
        let dc_result = self.gpio.write(self.pins.dc, true);
        let spi = PinMode::Alternate(line.spi_function);
        let data_result = self.gpio.set_mode(line.data, spi);
        let clock_result = self.gpio.set_mode(line.clock, spi);
        finish_transaction(result, dc_result, cs_result)?;
        data_result?;
        clock_result
    }

    fn read_inner(
        &mut self,
        line: SharedDataLine,
        command: u8,
        dummy_clocks: u8,
        output: &mut [u8],
    ) -> Result<(), DriverError> {
        self.gpio.write(line.clock, false)?;
        self.gpio.write(line.data, false)?;
        self.gpio.set_mode(line.clock, PinMode::Output)?;
        self.gpio.set_mode(line.data, PinMode::Output)?;
        self.gpio.write(self.pins.dc, false)?;
        self.bus.set_chip_select(true)?;
        for bit in (0..8).rev() {
            self.gpio.write(line.clock, false)?;
            self.gpio.write(line.data, command & (1 << bit) != 0)?;
            self.gpio.write(line.clock, true)?;
        }
        // The panel drives the line from the next falling edge.
        self.gpio.set_mode(line.data, PinMode::Input)?;
        self.gpio.write(self.pins.dc, true)?;
        self.gpio.write(line.clock, false)?;
        for _ in 0..dummy_clocks {
            self.gpio.write(line.clock, true)?;
            self.gpio.write(line.clock, false)?;
        }
        for byte in output.iter_mut() {
            *byte = 0;
            for _ in 0..8 {
                *byte = *byte << 1 | self.gpio.read(line.data)? as u8;
                self.gpio.write(line.clock, true)?;
                self.gpio.write(line.clock, false)?;
            }
        }
        Ok(())
    }

    pub fn draw_pixel(&mut self, x: u16, y: u16, color: u16) -> Result<(), DriverError> {
        self.rendering(|this| {
            let (width, height) = this.config.rotated_dimensions();
            if x >= width || y >= height {
                return Ok(());
            }
            this.set_window(x, y, x, y)?;
            this.write_pixels(&[color])
        })
    }
}

fn finish_transaction(
    result: Result<(), DriverError>,
    dc_result: Result<(), DriverError>,
    cs_result: Result<(), DriverError>,
) -> Result<(), DriverError> {
    match result {
        Err(error) => Err(error),
        Ok(()) => {
            dc_result?;
            cs_result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBus {
        mode: Option<SpiMode>,
        speed_hz: u32,
        writes: [[u8; 32]; 64],
        lengths: [usize; 64],
        write_count: usize,
        chip_selects: [bool; 64],
        chip_select_count: usize,
        fail_write: bool,
        fail_write_at: usize,
        fail_chip_select: bool,
    }

    impl MockBus {
        fn new() -> Self {
            Self {
                mode: None,
                speed_hz: 0,
                writes: [[0; 32]; 64],
                lengths: [0; 64],
                write_count: 0,
                chip_selects: [false; 64],
                chip_select_count: 0,
                fail_write: false,
                fail_write_at: usize::MAX,
                fail_chip_select: false,
            }
        }
    }

    impl SpiBus for MockBus {
        fn configure(&mut self, mode: SpiMode, speed_hz: u32) -> Result<(), DriverError> {
            if speed_hz == 0 {
                return Err(DriverError::InvalidArgument);
            }
            self.mode = Some(mode);
            self.speed_hz = speed_hz;
            Ok(())
        }

        fn write(&mut self, data: &[u8]) -> Result<(), DriverError> {
            if self.fail_write
                || self.write_count >= self.fail_write_at
                || data.len() > 32
                || self.write_count >= 64
            {
                return Err(DriverError::Io);
            }
            self.writes[self.write_count][..data.len()].copy_from_slice(data);
            self.lengths[self.write_count] = data.len();
            self.write_count += 1;
            Ok(())
        }

        fn write_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), DriverError> {
            if tx.len() != rx.len() {
                return Err(DriverError::InvalidArgument);
            }
            self.write(tx)?;
            for value in rx.iter_mut() {
                *value = 0;
            }
            Ok(())
        }

        fn set_chip_select(&mut self, active: bool) -> Result<(), DriverError> {
            if active && self.fail_chip_select {
                self.fail_chip_select = false;
                return Err(DriverError::Io);
            }
            if self.chip_select_count < 64 {
                self.chip_selects[self.chip_select_count] = active;
                self.chip_select_count += 1;
            }
            Ok(())
        }
    }

    struct MockGpio {
        modes: [PinMode; 54],
        levels: [bool; 54],
        writes: [(u8, bool); 64],
        write_count: usize,
        fail_write_at: usize,
        panel: Option<MockPanel>,
    }

    /// Answers one read command on the shared data line of pins 11 and 10.
    struct MockPanel {
        reply: &'static [u8],
        command: u8,
        command_bits: usize,
        reply_bit: usize,
    }

    impl MockPanel {
        fn clock(&mut self, high: bool, data: bool, mode: PinMode) {
            if high && self.command_bits < 8 {
                assert_eq!(mode, PinMode::Output);
                self.command = self.command << 1 | data as u8;
                self.command_bits += 1;
            } else if !high && self.command_bits == 8 {
                assert_eq!(mode, PinMode::Input, "both sides drive the data line");
                self.reply_bit += 1;
            }
        }

        fn level(&self) -> bool {
            let bit = self.reply_bit - 1;
            self.reply[bit / 8] & (0x80 >> (bit % 8)) != 0
        }
    }

    impl MockGpio {
        fn new() -> Self {
            Self {
                modes: [PinMode::Input; 54],
                levels: [false; 54],
                writes: [(0, false); 64],
                write_count: 0,
                fail_write_at: usize::MAX,
                panel: None,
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
            match &self.panel {
                Some(panel) if pin == 10 => Ok(panel.level()),
                _ => Ok(self.levels[pin as usize]),
            }
        }

        fn write(&mut self, pin: u8, high: bool) -> Result<(), DriverError> {
            validate_pin(pin)?;
            if let Some(panel) = self.panel.as_mut() {
                if pin == 11 && self.levels[11] != high {
                    panel.clock(high, self.levels[10], self.modes[10]);
                }
                self.levels[pin as usize] = high;
                return Ok(());
            }
            if self.write_count >= self.fail_write_at || self.write_count >= 64 {
                return Err(DriverError::Io);
            }
            self.levels[pin as usize] = high;
            self.writes[self.write_count] = (pin, high);
            self.write_count += 1;
            Ok(())
        }
    }

    struct MockTime {
        delays: [u32; 32],
        delay_count: usize,
        fail_delay_at: usize,
    }

    impl MockTime {
        fn new() -> Self {
            Self {
                delays: [0; 32],
                delay_count: 0,
                fail_delay_at: usize::MAX,
            }
        }
    }

    impl TimeSource for MockTime {
        fn now(&mut self) -> Result<u32, DriverError> {
            Ok(0)
        }

        fn delay_us(&mut self, microseconds: u32) -> Result<(), DriverError> {
            if self.delay_count >= self.fail_delay_at || self.delay_count >= 32 {
                return Err(DriverError::Io);
            }
            self.delays[self.delay_count] = microseconds;
            self.delay_count += 1;
            Ok(())
        }
    }

    fn make_driver() -> St7789Driver<MockBus, MockGpio, MockTime> {
        let config = Config::new(4, 3).unwrap();
        let pins = Pins {
            dc: 25,
            reset: Some(27),
            backlight: Some(18),
        };
        St7789Driver::new(
            MockBus::new(),
            MockGpio::new(),
            MockTime::new(),
            config,
            pins,
        )
        .unwrap()
    }

    #[test]
    fn rgb565_clipping_and_chunk_validation() {
        assert_eq!(rgb565(255, 0, 0), 0xf800);
        assert_eq!(rgb565(0, 255, 0), 0x07e0);
        assert_eq!(rgb565(0, 0, 255), 0x001f);
        assert_eq!(rgb565_bytes(0xf81f), [0xf8, 0x1f]);

        let mut driver = make_driver();
        assert_eq!(
            driver.clip_rect(ClipRect::new(2, 1, 5, 4)),
            Some(Rect::new(2, 1, 3, 2))
        );
        assert_eq!(driver.clip_rect(ClipRect::new(-2, -1, 1, 1)), Some(Rect::new(0, 0, 1, 1)));
        assert_eq!(driver.clip_rect(ClipRect::new(4, 0, 5, 1)), None);
        assert_eq!(driver.clip_rect(ClipRect::new(-3, 0, -1, 1)), None);
        assert_eq!(driver.clip_rect(ClipRect::new(70_000, 0, 70_001, 1)), None);
        assert_eq!(driver.set_chunk_size(0), Err(DriverError::InvalidArgument));
        assert_eq!(
            driver.write_rect(Rect::new(0, 0, 1, 1), &[0; 3]),
            Err(DriverError::InvalidArgument)
        );
    }

    #[test]
    fn initialization_resets_and_enables_backlight() {
        let mut driver = make_driver();
        driver.initialize(4_000_000).unwrap();
        assert!(driver.is_initialized());
        assert_eq!(driver.bus().mode, Some(SpiMode::Mode0));
        assert_eq!(driver.bus().speed_hz, 4_000_000);
        assert!(driver.gpio().levels[18]);
        assert!(driver.gpio().levels[27]);
        assert!(driver.gpio().levels[25]);

        let mut saw_sleep_out = false;
        let mut saw_display_on = false;
        let mut saw_rgb565 = false;
        for index in 0..driver.bus().write_count {
            let len = driver.bus().lengths[index];
            if len == 1 && driver.bus().writes[index][0] == SLPOUT {
                saw_sleep_out = true;
            }
            if len == 1 && driver.bus().writes[index][0] == DISPON {
                saw_display_on = true;
            }
            if index + 1 < driver.bus().write_count
                && len == 1
                && driver.bus().writes[index][0] == COLMOD
                && driver.bus().lengths[index + 1] == 1
                && driver.bus().writes[index + 1][0] == 0x05
            {
                saw_rgb565 = true;
            }
        }
        assert!(saw_sleep_out && saw_display_on && saw_rgb565);
        assert!(driver.time().delays[..driver.time().delay_count].contains(&150_000));
    }

    #[test]
    fn window_and_pixels_use_rgb565_big_endian_chunks() {
        let mut driver = make_driver();
        driver.set_chunk_size(2).unwrap();
        let pixels = [0xf800, 0x07e0, 0x001f, 0xffff];
        driver.write_rect(Rect::new(1, 1, 2, 2), &pixels).unwrap();
        let bus = driver.bus();
        assert_eq!(bus.write_count, 11);
        assert_eq!(&bus.writes[0][..bus.lengths[0]], &[CASET]);
        assert_eq!(&bus.writes[1][..bus.lengths[1]], &[0, 1]);
        assert_eq!(&bus.writes[2][..bus.lengths[2]], &[0, 2]);
        assert_eq!(&bus.writes[3][..bus.lengths[3]], &[PASET]);
        assert_eq!(&bus.writes[6][..bus.lengths[6]], &[RAMWR]);
        assert_eq!(&bus.writes[7][..bus.lengths[7]], &[0xf8, 0x00]);
        assert_eq!(&bus.writes[8][..bus.lengths[8]], &[0x07, 0xe0]);
        assert_eq!(&bus.writes[9][..bus.lengths[9]], &[0x00, 0x1f]);
        assert_eq!(&bus.writes[10][..bus.lengths[10]], &[0xff, 0xff]);
    }

    #[test]
    fn reads_the_panel_on_the_shared_data_line_and_returns_the_pins() {
        let line = SharedDataLine { clock: 11, data: 10, spi_function: 0 };
        // The first bit is the dummy clock before the ID 85 85 52.
        let mut driver = make_driver();
        driver.gpio_mut().panel = Some(MockPanel {
            reply: &[0x42, 0xc2, 0xa9, 0x00, 0x00],
            command: 0,
            command_bits: 0,
            reply_bit: 0,
        });
        let mut id = [0; 3];
        driver.read(line, RDDID, 1, &mut id).unwrap();
        assert_eq!(id, [0x85, 0x85, 0x52]);
        let gpio = driver.gpio();
        assert_eq!(gpio.panel.as_ref().unwrap().command, RDDID);
        assert_eq!(gpio.modes[10], PinMode::Alternate(0));
        assert_eq!(gpio.modes[11], PinMode::Alternate(0));
        assert!(gpio.levels[25]);
        let bus = driver.bus();
        assert_eq!(&bus.chip_selects[..bus.chip_select_count], &[true, false]);
        // Values returned by the real panel for f800, 07e0, 001f and a55a.
        assert_eq!(rgb565_from_read([0xf8, 0x00, 0x00]), 0xf800);
        assert_eq!(rgb565_from_read([0x04, 0xfc, 0x04]), 0x07e0);
        assert_eq!(rgb565_from_read([0x00, 0x00, 0xf8]), 0x001f);
        assert_eq!(rgb565_from_read([0xa0, 0xa8, 0xd0]), 0xa55a);
    }

    #[test]
    fn clear_streams_repeated_pixels() {
        let mut driver = make_driver();
        driver.set_chunk_size(4).unwrap();
        driver.clear(0xf800).unwrap();
        let bus = driver.bus();
        assert_eq!(bus.write_count, 11);
        assert_eq!(&bus.writes[10][..bus.lengths[10]], &[0xf8, 0x00, 0xf8, 0x00]);
    }

    #[test]
    fn initialization_failure_turns_backlight_off() {
        let mut driver = make_driver();
        driver.bus_mut().fail_write = true;
        assert_eq!(driver.initialize(4_000_000), Err(DriverError::Io));
        assert!(!driver.is_initialized());
        assert!(!driver.gpio().levels[18]);
    }

    #[test]
    fn rotation_offsets_and_polarity_are_applied() {
        let mut driver = make_driver();
        let mut non_square = Config::new(4, 3).unwrap();
        non_square.rotation = Rotation::R90;
        assert_eq!(non_square.validate(), Err(DriverError::InvalidArgument));

        let mut config = Config::new(4, 4).unwrap();
        config.rotation = Rotation::R90;
        config.offset_left = 1;
        config.offset_top = 2;
        config.bgr = true;
        driver.set_config(config).unwrap();
        assert_eq!(madctl_value(driver.config()), 0x68);
        driver.set_window(0, 0, 3, 3).unwrap();
        assert_eq!(&driver.bus().writes[1][..4], &[0, 2, 0, 5]);
        assert_eq!(&driver.bus().writes[3][..4], &[0, 1, 0, 4]);

        driver.set_polarity(Polarity {
            reset_active_low: false,
            backlight_active_high: false,
        });
        driver.reset().unwrap();
        driver.set_backlight(true).unwrap();
        assert!(!driver.gpio().levels[27]);
        assert!(!driver.gpio().levels[18]);
    }

    #[test]
    fn reset_gpio_failure_is_returned() {
        let mut driver = make_driver();
        driver.gpio_mut().fail_write_at = 0;
        assert_eq!(driver.reset(), Err(DriverError::Io));
    }

    #[test]
    fn backlight_gpio_failure_is_returned() {
        let mut driver = make_driver();
        driver.gpio_mut().fail_write_at = 0;
        assert_eq!(driver.set_backlight(true), Err(DriverError::Io));
    }

    #[test]
    fn delay_failure_aborts_initialization_and_disables_backlight() {
        let mut driver = make_driver();
        driver.time_mut().fail_delay_at = 0;
        assert_eq!(driver.initialize(4_000_000), Err(DriverError::Io));
        assert!(!driver.is_initialized());
        assert!(!driver.gpio().levels[18]);
    }

    #[test]
    fn chip_select_assertion_failure_still_deasserts() {
        let mut driver = make_driver();
        driver.bus_mut().fail_chip_select = true;
        assert_eq!(driver.set_window(0, 0, 1, 1), Err(DriverError::Io));
        let bus = driver.bus();
        assert_eq!(bus.chip_selects[bus.chip_select_count - 1], false);
    }

    #[test]
    fn pixel_io_failure_deasserts_chip_select() {
        let mut driver = make_driver();
        driver.set_chunk_size(2).unwrap();
        driver.set_backlight(true).unwrap();
        driver.bus_mut().fail_write_at = 8;
        assert_eq!(
            driver.write_rect(Rect::new(0, 0, 1, 1), &[0xf800; 4]),
            Err(DriverError::Io)
        );
        let bus = driver.bus();
        assert_eq!(bus.chip_selects[bus.chip_select_count - 1], false);
        assert!(!driver.gpio().levels[18]);
    }
}
