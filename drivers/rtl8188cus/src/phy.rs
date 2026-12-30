//! Path-A RF register writes and passive 2.4 GHz channel selection.
//!
//! The RTL8192C family three-wire write format contains a six-bit RF address
//! above a twenty-bit value. The path-A write register is the baseband register
//! at 0x840. Field layouts were checked against the pinned Linux v6.12
//! RTL8192C/RTL8192CU hardware descriptions:
//!
//! - [baseband and RF register definitions](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192ce/reg.h)
//! - [three-wire write format and channel delay](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192c/phy_common.c)
//! - [20 MHz channel/bandwidth bits](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/rf.c)
//!
//! The tuner takes the preserved twenty-bit `RF_CHNLBW` value as an input. It
//! changes only the channel bits and the 20 MHz bit, so no initial RF value is
//! assumed. It does not perform RF readback, transmit-power setup, or
//! calibration.

use crate::firmware::{Progress, Registers};

const RF_WRITE_REGISTER: u16 = 0x0840;
const RF_CHNLBW: u8 = 0x18;
const RF_ADDRESS_MAX: u8 = 0x3f;
const RF_VALUE_MASK: u32 = 0x000f_ffff;
const CHANNEL_MASK: u32 = 0x0000_03ff;
const BANDWIDTH_20: u32 = 1 << 10;
const CHANNEL_BANDWIDTH_MASK: u32 = CHANNEL_MASK | BANDWIDTH_20;
const CHANNEL_DELAY_MS: u32 = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputError {
    InvalidAddress(u8),
    InvalidValue(u32),
    InvalidChannel(u8),
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ResetRequired,
}

/// Encode one path-A three-wire RF write for the baseband write register.
pub const fn encode_write(address: u8, value: u32) -> Result<u32, InputError> {
    if address > RF_ADDRESS_MAX {
        return Err(InputError::InvalidAddress(address));
    }
    if value > RF_VALUE_MASK {
        return Err(InputError::InvalidValue(value));
    }
    Ok(command(address, value))
}

const fn command(address: u8, value: u32) -> u32 {
    ((address as u32) << 20) | value
}

#[derive(Clone, Copy)]
enum Stage {
    Write,
    Done,
    Failed,
}

/// Bounded path-A channel tuning for passive 20 MHz operation.
pub struct Tuner {
    channel: u8,
    preserved: u32,
    stage: Stage,
}

impl Tuner {
    /// `preserved` is the complete twenty-bit value previously read from
    /// `RF_CHNLBW`; its non-channel bits are retained.
    pub fn new(channel: u8, preserved: u32) -> Result<Self, InputError> {
        if !(1..=13).contains(&channel) {
            return Err(InputError::InvalidChannel(channel));
        }
        if preserved > RF_VALUE_MASK {
            return Err(InputError::InvalidValue(preserved));
        }
        Ok(Self {
            channel,
            preserved,
            stage: Stage::Write,
        })
    }

    /// Write the channel once and return the required settling delay.
    /// The following step returns `Progress::Ready`.
    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        let result = self.advance(io);
        if result.is_err() {
            self.stage = Stage::Failed;
        }
        result
    }

    fn advance<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        match self.stage {
            Stage::Write => {
                let value = (self.preserved & !CHANNEL_BANDWIDTH_MASK)
                    | BANDWIDTH_20
                    | u32::from(self.channel);
                io.write(RF_WRITE_REGISTER, &command(RF_CHNLBW, value).to_le_bytes())
                    .map_err(Error::Transport)?;
                self.stage = Stage::Done;
                Ok(Progress::WaitMillis(CHANNEL_DELAY_MS))
            }
            Stage::Done => Ok(Progress::Ready),
            Stage::Failed => Err(Error::ResetRequired),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        register: u16,
        command: u32,
        writes: usize,
        fail: bool,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                register: 0,
                command: 0,
                writes: 0,
                fail: false,
            }
        }
    }

    impl Registers for Fake {
        type Error = ();

        fn read(&mut self, _register: u16, _bytes: &mut [u8]) -> Result<(), ()> {
            Err(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            assert_eq!(bytes.len(), 4);
            self.register = register;
            self.command = u32::from_le_bytes(bytes.try_into().unwrap());
            self.writes += 1;
            if self.fail {
                Err(())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn encodes_address_and_value_and_rejects_overflow() {
        assert_eq!(encode_write(0x18, 0x000a_bcde), Ok(0x018a_bcde));
        assert_eq!(encode_write(0x3f, 0x000f_ffff), Ok(0x03ff_ffff));
        assert_eq!(encode_write(64, 0), Err(InputError::InvalidAddress(64)));
        assert_eq!(
            encode_write(0, 0x0010_0000),
            Err(InputError::InvalidValue(0x0010_0000))
        );
    }

    #[test]
    fn tunes_every_supported_channel_and_preserves_other_bits() {
        let preserved = 0x000a_bcde;
        for channel in 1..=13 {
            let mut io = Fake::new();
            let mut tuner = Tuner::new(channel, preserved).unwrap();
            assert_eq!(tuner.step(&mut io), Ok(Progress::WaitMillis(10)));
            assert_eq!(io.register, RF_WRITE_REGISTER);
            assert_eq!(io.command & CHANNEL_MASK, u32::from(channel));
            assert_eq!(io.command & BANDWIDTH_20, BANDWIDTH_20);
            assert_eq!(io.command & 0x000f_f800, preserved & 0x000f_f800);
            assert_eq!(tuner.step(&mut io), Ok(Progress::Ready));
            assert_eq!(io.writes, 1);
        }

        let mut io = Fake::new();
        let mut tuner = Tuner::new(1, preserved).unwrap();
        tuner.step(&mut io).unwrap();
        assert_eq!(io.command, 0x018a_bc01);
        let mut io = Fake::new();
        let mut tuner = Tuner::new(13, preserved).unwrap();
        tuner.step(&mut io).unwrap();
        assert_eq!(io.command, 0x018a_bc0d);
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert!(matches!(
            Tuner::new(0, 0),
            Err(InputError::InvalidChannel(0))
        ));
        assert!(matches!(
            Tuner::new(14, 0),
            Err(InputError::InvalidChannel(14))
        ));
        assert!(matches!(
            Tuner::new(1, 0x0010_0000),
            Err(InputError::InvalidValue(0x0010_0000))
        ));
    }

    #[test]
    fn a_transport_failure_requires_reset() {
        let mut io = Fake::new();
        io.fail = true;
        let mut tuner = Tuner::new(6, 0x000a_bcde).unwrap();
        assert_eq!(tuner.step(&mut io), Err(Error::Transport(())));
        assert_eq!(tuner.step(&mut io), Err(Error::ResetRequired));
        assert_eq!(io.writes, 1);
    }
}
