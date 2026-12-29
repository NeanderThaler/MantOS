//! Stepped path-A RF register readback through the baseband HSSI interface.
//!
//! Register fields and minimum delays: FreeBSD rtwn, commit 019bdd6673b625f2d1e5321897211b408ab02a5a,
//! `rtl8192c/r92c_reg.h`, `rtl8192c/r92c_rf.c` and `rtl8192c/usb/r92cu_attach.c`.

use crate::firmware::Registers;

const HSSI_MODE: u16 = 0x0820;
const HSSI_ADDRESS: u16 = 0x0824;
const SERIAL_READBACK: u16 = 0x08a0;
const PARALLEL_READBACK: u16 = 0x08b8;
const EDGE: u32 = 1 << 31;
const ADDRESS: u32 = 0x7f80_0000;

#[derive(Debug, Eq, PartialEq)]
pub enum Outcome {
    WaitMillis(u32),
    Pending,
    Value(u32),
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ResetRequired,
}

#[derive(Clone, Copy)]
enum Stage {
    Arm,
    Address(u32),
    Restore(u32),
    Select,
    Read(u16),
    Done(u32),
    Failed,
}

/// Read RF_CHNLBW without guessing its non-channel bits. Use only after the
/// baseband and RF serial interface have been configured for path A.
pub struct ChannelRead(Stage);

impl ChannelRead {
    pub const fn new() -> Self {
        Self(Stage::Arm)
    }

    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Outcome, Error<R::Error>> {
        let result = self.advance(io);
        if result.is_err() {
            self.0 = Stage::Failed;
        }
        result
    }

    fn advance<R: Registers>(&mut self, io: &mut R) -> Result<Outcome, Error<R::Error>> {
        let (next, outcome) = match self.0 {
            Stage::Arm => {
                let saved = read(io, HSSI_ADDRESS)?;
                write(io, saved & !EDGE)?;
                (Stage::Address(saved), Outcome::WaitMillis(1))
            }
            Stage::Address(saved) => {
                write(io, (saved & !ADDRESS) | EDGE | (0x18 << 23))?;
                (Stage::Restore(saved), Outcome::WaitMillis(1))
            }
            Stage::Restore(saved) => {
                write(io, saved | EDGE)?;
                (Stage::Select, Outcome::WaitMillis(1))
            }
            Stage::Select => {
                let register = if read(io, HSSI_MODE)? & 0x100 != 0 {
                    PARALLEL_READBACK
                } else {
                    SERIAL_READBACK
                };
                (Stage::Read(register), Outcome::Pending)
            }
            Stage::Read(register) => {
                let value = read(io, register)? & 0x000f_ffff;
                (Stage::Done(value), Outcome::Value(value))
            }
            Stage::Done(value) => return Ok(Outcome::Value(value)),
            Stage::Failed => return Err(Error::ResetRequired),
        };
        self.0 = next;
        Ok(outcome)
    }
}

impl Default for ChannelRead {
    fn default() -> Self {
        Self::new()
    }
}

fn read<R: Registers>(io: &mut R, register: u16) -> Result<u32, Error<R::Error>> {
    let mut bytes = [0; 4];
    io.read(register, &mut bytes).map_err(Error::Transport)?;
    Ok(u32::from_le_bytes(bytes))
}

fn write<R: Registers>(io: &mut R, value: u32) -> Result<(), Error<R::Error>> {
    io.write(HSSI_ADDRESS, &value.to_le_bytes())
        .map_err(Error::Transport)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        writes: [u32; 3],
        count: usize,
        parallel: bool,
    }

    impl Registers for Fake {
        type Error = u16;

        fn read(&mut self, register: u16, data: &mut [u8]) -> Result<(), u16> {
            let value: u32 = match register {
                HSSI_ADDRESS => 0x8000_5310,
                HSSI_MODE => {
                    if self.parallel {
                        0x100
                    } else {
                        0
                    }
                }
                PARALLEL_READBACK if self.parallel => 0xfaf2_c607,
                SERIAL_READBACK if !self.parallel => 0xfaf2_c607,
                _ => return Err(register),
            };
            data.copy_from_slice(&value.to_le_bytes());
            Ok(())
        }

        fn write(&mut self, register: u16, data: &[u8]) -> Result<(), u16> {
            assert_eq!(register, HSSI_ADDRESS);
            self.writes[self.count] = u32::from_le_bytes(data.try_into().unwrap());
            self.count += 1;
            Ok(())
        }
    }

    #[test]
    fn clocks_read_address_and_selects_the_configured_readback_port() {
        for parallel in [false, true] {
            let mut io = Fake {
                writes: [0; 3],
                count: 0,
                parallel,
            };
            let mut state = ChannelRead::new();
            for _ in 0..3 {
                assert_eq!(state.step(&mut io), Ok(Outcome::WaitMillis(1)));
            }
            assert_eq!(io.writes, [0x0000_5310, 0x8c00_5310, 0x8000_5310]);
            assert_eq!(state.step(&mut io), Ok(Outcome::Pending));
            assert_eq!(state.step(&mut io), Ok(Outcome::Value(0x2_c607)));
        }
    }
}
