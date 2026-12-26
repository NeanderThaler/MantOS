//! Conservative register-level pieces of the tablet audio hardware.
//!
//! This module does not map memory, configure clocks, select a DMA channel or
//! enable playback. The caller supplies already mapped registers. In particular,
//! [`Spi2::configure_mode0`] leaves the SPI clock unchanged: the safe parent
//! clock and divider are not known yet. [`I2s0::configure_aif1_mode`] only sets
//! the I2S mode; it does not start the controller or its DMA.
//!
//! The WM5102 register numbers are logical registers on its control interface,
//! not Exynos MMIO offsets. [`CodecBus`] keeps chip select asserted for a whole
//! write or write-then-read transaction, as required by the Arizona regmap
//! interface. No codec register is accessed by the kernel yet.

use mantos_core::audio_abi::AudioFormat;

use super::Registers;

/// Errors reported by the audio register helpers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidArgument,
    InvalidFormat,
    InvalidRegister,
    Timeout,
    Bus,
}

pub const SPI2_BASE: usize = 0x12d4_0000;
pub const I2S0_BASE: usize = 0x0383_0000;
pub const AUDSS_BASE: usize = 0x0381_0000;

const SPI_CH_CFG: usize = 0x00;
pub const SPI_CLK_CFG: usize = 0x04;
const SPI_MODE_CFG: usize = 0x08;
const SPI_SLAVE_SEL: usize = 0x0c;
const SPI_INT_EN: usize = 0x10;
const SPI_STATUS: usize = 0x14;
const SPI_SWAP_CFG: usize = 0x28;

const SPI_CH_SLAVE: u32 = 1 << 4;
const SPI_CPOL_L: u32 = 1 << 3;
const SPI_CPHA_B: u32 = 1 << 2;
const SPI_MODE_RXDMA_ON: u32 = 1 << 2;
const SPI_MODE_TXDMA_ON: u32 = 1 << 1;
const SPI_MODE_BUS_TSZ_MASK: u32 = 3 << 17;
const SPI_MODE_CH_TSZ_MASK: u32 = 3 << 29;
const SPI_SLAVE_SIG_INACT: u32 = 1;

/// SPI2 register configuration and bounded status polling.
///
/// Construct this only with registers which the caller has mapped and powered,
/// and with the controller idle. [`Spi2::configure_mode0`] selects mode 0, byte
/// transfers and PIO, disables DMA and interrupts, and deasserts chip select.
/// It deliberately does not write [`SPI_CLK_CFG`], change channel enables or
/// select high-speed mode.
pub struct Spi2<R> {
    registers: R,
    polls: usize,
}

impl<R: Registers> Spi2<R> {
    pub fn new(registers: R, polls: usize) -> Result<Self, Error> {
        if polls == 0 {
            return Err(Error::InvalidArgument);
        }
        Ok(Self { registers, polls })
    }

    /// Configures mode 0 and PIO without changing the clock, pin mux, channel
    /// enables or high-speed mode. The controller must be idle.
    pub fn configure_mode0(&mut self) {
        let channel = self.registers.read(SPI_CH_CFG);
        self.registers.write(
            SPI_CH_CFG,
            channel & !(SPI_CH_SLAVE | SPI_CPOL_L | SPI_CPHA_B),
        );
        let mode = self.registers.read(SPI_MODE_CFG);
        self.registers.write(
            SPI_MODE_CFG,
            mode & !(SPI_MODE_RXDMA_ON
                | SPI_MODE_TXDMA_ON
                | SPI_MODE_BUS_TSZ_MASK
                | SPI_MODE_CH_TSZ_MASK),
        );
        self.registers.write(SPI_SWAP_CFG, 0);
        self.registers.write(SPI_INT_EN, 0);
        self.registers.write(SPI_SLAVE_SEL, SPI_SLAVE_SIG_INACT);
        self.registers.sync();
    }

    /// Waits for a status condition with a fixed number of polls.
    pub fn wait_for_status(&mut self, mask: u32, value: u32) -> Result<(), Error> {
        for _ in 0..self.polls {
            if self.registers.read(SPI_STATUS) & mask == value {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::Timeout)
    }
}

/// A chip-select transaction used by the WM5102 control interface.
///
/// `write_then_read` must keep chip select asserted between the transmit and
/// receive phases. Implementations must bound hardware waits.
pub trait CodecBus {
    fn write(&mut self, bytes: &[u8]) -> Result<(), Error>;
    fn write_then_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), Error>;
}

pub const WM5102_MAX_REGISTER: u32 = 0x1a9800;
pub const WM5102_SOFTWARE_RESET: u32 = 0x00;
pub const WM5102_DEVICE_REVISION: u32 = 0x01;

/// WM5102 logical-register access over an Arizona SPI bus.
pub struct Wm5102<B> {
    bus: B,
}

impl<B: CodecBus> Wm5102<B> {
    pub fn new(bus: B) -> Self {
        Self { bus }
    }

    pub fn bus(&self) -> &B {
        &self.bus
    }

    pub fn bus_mut(&mut self) -> &mut B {
        &mut self.bus
    }

    pub fn write_register(&mut self, register: u32, value: u16) -> Result<(), Error> {
        validate_write_register(register)?;
        self.bus.write(&wm5102_write_frame(register, value))
    }

    /// Reads only the identification registers used by the initial probe.
    /// Other readable registers need their own source-derived whitelist.
    pub fn read_register(&mut self, register: u32) -> Result<u16, Error> {
        validate_readable_register(register)?;
        let frame = wm5102_read_frame(register);
        let mut value = [0; 2];
        self.bus.write_then_read(&frame, &mut value)?;
        Ok(u16::from_be_bytes(value))
    }
}

fn validate_write_register(register: u32) -> Result<(), Error> {
    if register > WM5102_MAX_REGISTER {
        Err(Error::InvalidRegister)
    } else {
        Ok(())
    }
}

fn validate_readable_register(register: u32) -> Result<(), Error> {
    validate_write_register(register)?;
    if register == WM5102_SOFTWARE_RESET || register == WM5102_DEVICE_REVISION {
        Ok(())
    } else {
        Err(Error::InvalidRegister)
    }
}

/// Four big-endian register bytes, two pad bytes and a big-endian value.
fn wm5102_write_frame(register: u32, value: u16) -> [u8; 8] {
    let register = register.to_be_bytes();
    let value = value.to_be_bytes();
    [
        register[0],
        register[1],
        register[2],
        register[3],
        0,
        0,
        value[0],
        value[1],
    ]
}

/// The regmap SPI read flag is bit 31 of the big-endian register field.
fn wm5102_read_frame(register: u32) -> [u8; 6] {
    let register = register.to_be_bytes();
    [
        register[0] | 0x80,
        register[1],
        register[2],
        register[3],
        0,
        0,
    ]
}

pub const I2S_I2SCON: usize = 0x00;
const I2S_I2SMOD: usize = 0x04;
pub const I2S_I2SAHB: usize = 0x20;

const I2S_MOD_OPCLK_MASK: u32 = 3 << 30;
const I2S_MOD_OPCLK_PCLK: u32 = 3 << 30;
const I2S_MOD_BLCP_MASK: u32 = 3 << 24;
const I2S_MOD_DC2_EN: u32 = 1 << 17;
const I2S_MOD_DC1_EN: u32 = 1 << 16;
const I2S_MOD_SLAVE: u32 = 1 << 11;
const I2S_MOD_LR_RLOW: u32 = 1 << 15;
const I2S_MOD_SDF_MASK: u32 = 3 << 6;

/// Accept only the initial tablet playback format.
pub fn validate_playback_format(format: &AudioFormat) -> Result<(), Error> {
    if (format.sample_rate == 44_100 || format.sample_rate == 48_000)
        && format.channels == 2
        && format.bits_per_sample == 16
        && format.channel_order == 0x10
    {
        Ok(())
    } else {
        Err(Error::InvalidFormat)
    }
}

/// I2S0 mode register access. No playback or DMA start is provided here.
pub struct I2s0<R> {
    registers: R,
}

impl<R: Registers> I2s0<R> {
    pub fn new(registers: R) -> Self {
        Self { registers }
    }

    /// Sets I2S, PCLK operation clock, CPU-as-slave mode and stereo S16
    /// playback fields for primary AIF1. The controller must be inactive and
    /// the caller must establish power and clocks before calling this.
    /// RCLK/BCLK dividers, direction and DMA stay unchanged. I2SCON and I2SAHB
    /// are not written, so this cannot start playback.
    pub fn configure_aif1_mode(&mut self, format: &AudioFormat) -> Result<(), Error> {
        validate_playback_format(format)?;
        let old = self.registers.read(I2S_I2SMOD);
        let clear = I2S_MOD_OPCLK_MASK
            | I2S_MOD_BLCP_MASK
            | I2S_MOD_DC2_EN
            | I2S_MOD_DC1_EN
            | I2S_MOD_SLAVE
            | I2S_MOD_LR_RLOW
            | I2S_MOD_SDF_MASK;
        self.registers.write(
            I2S_I2SMOD,
            (old & !clear) | I2S_MOD_OPCLK_PCLK | I2S_MOD_SLAVE,
        );
        self.registers.sync();
        Ok(())
    }
}

const AUDSS_CLKGATE_AUDSS: usize = 0x08;
/// I2SBUS and I2SSPECIAL gates from the Exynos audio clock header.
pub const AUDSS_I2S_CLOCK_GATE: u32 = (1 << 2) | (1 << 3);

/// Read-only AUDSS clock-gate access.
///
/// The MAU power domain and runtime clocks are not verified yet, so this module
/// deliberately provides no clock-gate write operation.
pub struct Audss<R> {
    registers: R,
}

impl<R: Registers> Audss<R> {
    pub fn new(registers: R) -> Self {
        Self { registers }
    }

    pub fn clock_gate(&self) -> u32 {
        self.registers.read(AUDSS_CLKGATE_AUDSS)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::VecDeque;
    use std::vec;
    use std::vec::Vec;

    use super::super::mock::Bank;
    use super::*;

    #[derive(Default)]
    struct FakeBus {
        writes: Vec<Vec<u8>>,
        read_frames: Vec<Vec<u8>>,
        responses: Vec<[u8; 2]>,
        fail: bool,
    }

    impl CodecBus for FakeBus {
        fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
            if self.fail {
                return Err(Error::Bus);
            }
            self.writes.push(bytes.to_vec());
            Ok(())
        }

        fn write_then_read(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), Error> {
            if self.fail || self.responses.is_empty() {
                return Err(Error::Bus);
            }
            self.read_frames.push(tx.to_vec());
            rx.copy_from_slice(&self.responses.remove(0));
            Ok(())
        }
    }

    #[test]
    fn spi_mode_zero_preserves_clock_channels_and_unrelated_registers() {
        let initial = u32::MAX;
        let mut spi = Spi2::new(
            Bank::with(&[
                (SPI_CH_CFG, initial),
                (SPI_MODE_CFG, initial),
                (SPI_CLK_CFG, initial),
                (0x20, initial),
                (0x2c, initial),
            ]),
            4,
        )
        .unwrap();
        spi.configure_mode0();
        assert_eq!(
            spi.registers.value(SPI_CH_CFG),
            initial & !(SPI_CH_SLAVE | SPI_CPOL_L | SPI_CPHA_B)
        );
        assert_eq!(
            spi.registers.value(SPI_MODE_CFG),
            initial
                & !(SPI_MODE_RXDMA_ON
                    | SPI_MODE_TXDMA_ON
                    | SPI_MODE_BUS_TSZ_MASK
                    | SPI_MODE_CH_TSZ_MASK)
        );
        assert_eq!(spi.registers.value(SPI_SLAVE_SEL), SPI_SLAVE_SIG_INACT);
        assert_eq!(spi.registers.value(SPI_CLK_CFG), initial);
        assert_eq!(spi.registers.value(0x20), initial);
        assert_eq!(spi.registers.value(0x2c), initial);
        assert_eq!(spi.registers.writes.len(), 5);
    }

    #[test]
    fn spi_polling_is_bounded_and_accepts_a_late_status() {
        assert!(matches!(
            Spi2::new(Bank::default(), 0),
            Err(Error::InvalidArgument)
        ));
        let mut spi = Spi2::new(Bank::default(), 3).unwrap();
        assert_eq!(spi.wait_for_status(1, 1), Err(Error::Timeout));

        let bank = Bank::default();
        bank.queued
            .borrow_mut()
            .insert(SPI_STATUS, VecDeque::from([0, 1]));
        let mut spi = Spi2::new(bank, 3).unwrap();
        assert_eq!(spi.wait_for_status(1, 1), Ok(()));
    }

    #[test]
    fn wm5102_uses_big_endian_regmap_frames() {
        let bus = FakeBus {
            responses: vec![[0x51, 0x02]],
            ..FakeBus::default()
        };
        let mut codec = Wm5102::new(bus);
        codec.write_register(0x504, 0x1234).unwrap();
        assert_eq!(codec.bus().writes, [vec![0, 0, 5, 4, 0, 0, 0x12, 0x34]]);
        assert_eq!(codec.read_register(WM5102_DEVICE_REVISION), Ok(0x5102));
        assert_eq!(codec.bus().read_frames, [vec![0x80, 0, 0, 1, 0, 0]]);
    }

    #[test]
    fn wm5102_rejects_bad_registers_and_bus_errors_without_output() {
        let mut codec = Wm5102::new(FakeBus::default());
        assert_eq!(
            codec.write_register(WM5102_MAX_REGISTER + 1, 0),
            Err(Error::InvalidRegister)
        );
        assert!(codec.bus().writes.is_empty());
        assert_eq!(codec.read_register(0x504), Err(Error::InvalidRegister));
        assert!(codec.bus().read_frames.is_empty());

        let mut codec = Wm5102::new(FakeBus {
            fail: true,
            ..FakeBus::default()
        });
        assert_eq!(codec.write_register(0, 0), Err(Error::Bus));
        assert!(codec.bus().writes.is_empty());
    }

    #[test]
    fn i2s_accepts_only_stereo_s16_at_the_initial_rates() {
        for format in [
            AudioFormat::mono_s16(48_000),
            AudioFormat {
                sample_rate: 96_000,
                ..AudioFormat::stereo_s16(48_000)
            },
            AudioFormat {
                bits_per_sample: 24,
                ..AudioFormat::stereo_s16(48_000)
            },
        ] {
            assert_eq!(validate_playback_format(&format), Err(Error::InvalidFormat));
        }
        assert_eq!(
            validate_playback_format(&AudioFormat::stereo_s16(44_100)),
            Ok(())
        );
        assert_eq!(
            validate_playback_format(&AudioFormat::stereo_s16(48_000)),
            Ok(())
        );
    }

    #[test]
    fn i2s_mode_preserves_unverified_clock_and_dma_fields() {
        let initial = 0x5a5a_5a5a;
        let mut i2s = I2s0::new(Bank::with(&[(I2S_I2SMOD, initial)]));
        i2s.configure_aif1_mode(&AudioFormat::stereo_s16(48_000))
            .unwrap();
        let mode = i2s.registers.value(I2S_I2SMOD);
        assert_eq!(mode & I2S_MOD_OPCLK_MASK, I2S_MOD_OPCLK_PCLK);
        assert_ne!(mode & I2S_MOD_SLAVE, 0);
        assert_eq!(mode & I2S_MOD_LR_RLOW, 0);
        assert_eq!(mode & I2S_MOD_SDF_MASK, 0);
        assert_eq!(mode & I2S_MOD_BLCP_MASK, 0);
        assert_eq!(mode & I2S_MOD_DC2_EN, 0);
        assert_eq!(mode & I2S_MOD_DC1_EN, 0);
        assert_eq!(mode & (3 << 13), initial & (3 << 13));
        let preserved = !(I2S_MOD_OPCLK_MASK
            | I2S_MOD_BLCP_MASK
            | I2S_MOD_DC2_EN
            | I2S_MOD_DC1_EN
            | I2S_MOD_SLAVE
            | I2S_MOD_LR_RLOW
            | I2S_MOD_SDF_MASK);
        assert_eq!(mode & preserved, initial & preserved);
        assert!(!i2s
            .registers
            .writes
            .iter()
            .any(|write| matches!(write.0, I2S_I2SCON | I2S_I2SAHB)));
    }

    #[test]
    fn invalid_i2s_format_writes_nothing() {
        let mut i2s = I2s0::new(Bank::default());
        assert_eq!(
            i2s.configure_aif1_mode(&AudioFormat::mono_s16(48_000)),
            Err(Error::InvalidFormat)
        );
        assert!(i2s.registers.writes.is_empty());
    }

    #[test]
    fn audss_clock_gate_is_read_only() {
        let audss = Audss::new(Bank::with(&[(AUDSS_CLKGATE_AUDSS, 0x1234)]));
        assert_eq!(audss.clock_gate(), 0x1234);
        assert!(audss.registers.writes.is_empty());
    }
}
