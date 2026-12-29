//! Path-A radio programming around a board-specific RF register profile.
//!
//! Hardware reference: FreeBSD rtwn `rtl8192c/r92c_init.c` and `r92c_reg.h`,
//! commit 019bdd6673b625f2d1e5321897211b408ab02a5a.

use crate::firmware::{Progress, Registers};
use crate::phy::{encode_write, InputError};

const RF_ENV: u16 = 0x0870;
const RF_OUTPUT: u16 = 0x0860;
const HSSI: u16 = 0x0824;
const RF_WRITE: u16 = 0x0840;
const MODULATION: u16 = 0x0800;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Write(u8, u32),
    DelayUs(u32),
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    InvalidRegister(InputError),
    ResetRequired,
}

enum Stage {
    Save,
    OutputEnable,
    OutputHigh,
    SerialFormat,
    Write(usize),
    Restore,
    Modulation,
    Done,
    Failed,
}

/// Apply only a validated single-chain profile for the detected board.
pub struct Init<'a> {
    stage: Stage,
    saved_env: u32,
    profile: &'a [Entry],
}

impl<'a> Init<'a> {
    pub fn new(profile: &'a [Entry]) -> Option<Self> {
        if profile.is_empty() {
            return None;
        }
        Some(Self {
            stage: Stage::Save,
            saved_env: 0,
            profile,
        })
    }

    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        let stage = core::mem::replace(&mut self.stage, Stage::Failed);
        let (next, progress) = match stage {
            Stage::Save => {
                self.saved_env = read(io, RF_ENV)? & 0x10;
                (Stage::OutputEnable, Progress::Pending)
            }
            Stage::OutputEnable => {
                update(io, RF_OUTPUT, 0, 1 << 20)?;
                (Stage::OutputHigh, Progress::WaitMillis(1))
            }
            Stage::OutputHigh => {
                update(io, RF_OUTPUT, 0, 0x10)?;
                (Stage::SerialFormat, Progress::WaitMillis(1))
            }
            Stage::SerialFormat => {
                update(io, HSSI, (1 << 10) | (1 << 11), 0)?;
                (Stage::Write(0), Progress::WaitMillis(1))
            }
            Stage::Write(index) => match self.profile.get(index) {
                Some(Entry::Write(address, value)) => {
                    let word = encode_write(*address, *value).map_err(Error::InvalidRegister)?;
                    io.write(RF_WRITE, &word.to_le_bytes())
                        .map_err(Error::Transport)?;
                    (Stage::Write(index + 1), Progress::WaitMillis(1))
                }
                Some(Entry::DelayUs(us)) => (
                    Stage::Write(index + 1),
                    Progress::WaitMillis(us.div_ceil(1000)),
                ),
                None => (Stage::Restore, Progress::Pending),
            },
            Stage::Restore => {
                update(io, RF_ENV, 0x10, self.saved_env)?;
                (Stage::Modulation, Progress::Pending)
            }
            Stage::Modulation => {
                update(io, MODULATION, 0, (1 << 24) | (1 << 25))?;
                (Stage::Done, Progress::Ready)
            }
            Stage::Done => (Stage::Done, Progress::Ready),
            Stage::Failed => return Err(Error::ResetRequired),
        };
        self.stage = next;
        Ok(progress)
    }
}

fn read<R: Registers>(io: &mut R, register: u16) -> Result<u32, Error<R::Error>> {
    let mut bytes = [0; 4];
    io.read(register, &mut bytes).map_err(Error::Transport)?;
    Ok(u32::from_le_bytes(bytes))
}

fn update<R: Registers>(
    io: &mut R,
    register: u16,
    clear: u32,
    set: u32,
) -> Result<(), Error<R::Error>> {
    let value = (read(io, register)? & !clear) | set;
    io.write(register, &value.to_le_bytes())
        .map_err(Error::Transport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        writes: usize,
        rf: u32,
        env: u32,
        modulation: u32,
    }

    impl Registers for Fake {
        type Error = ();

        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), ()> {
            let value = match register {
                RF_ENV => self.env,
                MODULATION => self.modulation,
                RF_OUTPUT | HSSI => 0,
                _ => return Err(()),
            };
            bytes.copy_from_slice(&value.to_le_bytes());
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            self.writes += 1;
            let value = u32::from_le_bytes(bytes.try_into().unwrap());
            match register {
                RF_WRITE => self.rf = value,
                RF_ENV => self.env = value,
                MODULATION => self.modulation = value,
                RF_OUTPUT | HSSI => {}
                _ => return Err(()),
            }
            Ok(())
        }
    }

    #[test]
    fn applies_delays_without_writes_and_enables_modulation_after_the_profile() {
        let mut init = Init::new(&[Entry::Write(0x18, 0x00401), Entry::DelayUs(9_001)]).unwrap();
        let mut io = Fake {
            env: 0x1010,
            ..Fake::default()
        };
        for _ in 0..5 {
            assert_ne!(init.step(&mut io), Ok(Progress::Ready));
        }
        assert_eq!(io.rf, 0x0180_0401);
        assert_eq!(io.modulation, 0);
        let writes = io.writes;
        assert_eq!(init.step(&mut io), Ok(Progress::WaitMillis(10)));
        assert_eq!(io.writes, writes);
        for _ in 0..2 {
            assert_eq!(init.step(&mut io), Ok(Progress::Pending));
        }
        assert_eq!(init.step(&mut io), Ok(Progress::Ready));
        assert_eq!(io.env, 0x1010);
        assert_eq!(io.modulation, 0x0300_0000);
    }

    #[test]
    fn bad_profile_stops_before_modulation() {
        let mut init = Init::new(&[Entry::Write(0x40, 0)]).unwrap();
        let mut io = Fake::default();
        for _ in 0..4 {
            assert!(init.step(&mut io).is_ok());
        }
        assert_eq!(
            init.step(&mut io),
            Err(Error::InvalidRegister(InputError::InvalidAddress(0x40)))
        );
        assert_eq!(init.step(&mut io), Err(Error::ResetRequired));
        assert_eq!(io.modulation, 0);
    }
}
