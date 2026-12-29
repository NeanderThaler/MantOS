//! Bounded power-up of the RTL8188CUS digital core, before queue and RF setup.

use crate::firmware::{Progress, Registers};

const ISOLATION: u16 = 0x0000;
const POWER_STATE: u16 = 0x0004;
const SWITCHING_REGULATOR: u16 = 0x0011;
const POWER_LOCK: u16 = 0x001c;
const DIGITAL_REGULATOR: u16 = 0x0021;
const MAC_ENABLE: u16 = 0x0100;
const APSD: u16 = 0x0600;
const AUTOLOAD_DONE: u16 = 1 << 1;
const REQUEST_MAC_POWER: u16 = 1 << 8;
const DIGITAL_REGULATOR_ENABLE: u16 = 1;
const ISOLATE_MAC: u16 = 1;
const ISOLATE_RF: u16 = 1 << 9;
const APSD_OFF: u16 = 1 << 6;
const APSD_OFF_STATUS: u16 = 1 << 7;
const MAC_ENGINES: u16 = 0x02ff;

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    Timeout { register: u16, value: u16 },
    ResetRequired,
}

#[derive(Clone, Copy)]
enum Stage {
    Autoload,
    Unlock,
    SwitchingRegulator,
    DigitalRegulator,
    MacIsolation,
    MacPower,
    WaitMacPower,
    RadioPower,
    RadioIsolation,
    Awake,
    WaitAwake,
    EnableMac,
    Done,
    Failed,
}

pub struct PowerUp {
    stage: Stage,
    polls: u8,
}

impl PowerUp {
    pub const fn new() -> Self {
        Self {
            stage: Stage::Autoload,
            polls: 0,
        }
    }

    /// Follow returned delays before the next step. No stage waits in place.
    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        let result = self.advance(io);
        if result.is_err() {
            self.stage = Stage::Failed;
        }
        result
    }

    fn advance<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        use Stage::*;
        self.stage = match self.stage {
            Autoload => return self.poll(io, POWER_STATE, 1, AUTOLOAD_DONE, true, Unlock),
            Unlock => {
                write(io, POWER_LOCK, 1, 0)?;
                SwitchingRegulator
            }
            SwitchingRegulator => {
                write(io, SWITCHING_REGULATOR, 1, 0x2b)?;
                self.stage = DigitalRegulator;
                return Ok(Progress::WaitMillis(1));
            }
            DigitalRegulator => {
                let enabled = read(io, DIGITAL_REGULATOR, 1)?;
                if enabled & DIGITAL_REGULATOR_ENABLE == 0 {
                    write(io, DIGITAL_REGULATOR, 1, enabled | DIGITAL_REGULATOR_ENABLE)?;
                    self.stage = MacIsolation;
                    return Ok(Progress::WaitMillis(1));
                }
                MacPower
            }
            MacIsolation => {
                update(io, ISOLATION, 1, ISOLATE_MAC, 0)?;
                MacPower
            }
            MacPower => {
                update(io, POWER_STATE, 2, 0, REQUEST_MAC_POWER)?;
                WaitMacPower
            }
            WaitMacPower => {
                return self.poll(io, POWER_STATE, 2, REQUEST_MAC_POWER, false, RadioPower)
            }
            RadioPower => {
                write(io, POWER_STATE, 2, 0x0812)?;
                RadioIsolation
            }
            RadioIsolation => {
                update(io, ISOLATION, 2, ISOLATE_RF, 0)?;
                Awake
            }
            Awake => {
                update(io, APSD, 1, APSD_OFF, 0)?;
                WaitAwake
            }
            WaitAwake => return self.poll(io, APSD, 1, APSD_OFF_STATUS, false, EnableMac),
            EnableMac => {
                update(io, MAC_ENABLE, 2, 0, MAC_ENGINES)?;
                Done
            }
            Done => return Ok(Progress::Ready),
            Failed => return Err(Error::ResetRequired),
        };
        Ok(if matches!(self.stage, Done) {
            Progress::Ready
        } else {
            Progress::Pending
        })
    }

    fn poll<R: Registers>(
        &mut self,
        io: &mut R,
        register: u16,
        width: usize,
        mask: u16,
        set: bool,
        next: Stage,
    ) -> Result<Progress, Error<R::Error>> {
        let value = read(io, register, width)?;
        if (value & mask != 0) == set {
            self.stage = next;
            self.polls = 0;
            return Ok(Progress::Pending);
        }
        self.polls += 1;
        if self.polls == 100 {
            return Err(Error::Timeout { register, value });
        }
        Ok(Progress::WaitMillis(1))
    }
}

impl Default for PowerUp {
    fn default() -> Self {
        Self::new()
    }
}

fn read<R: Registers>(io: &mut R, register: u16, width: usize) -> Result<u16, Error<R::Error>> {
    let mut value = [0; 2];
    io.read(register, &mut value[..width])
        .map_err(Error::Transport)?;
    Ok(u16::from_le_bytes(value))
}

fn write<R: Registers>(
    io: &mut R,
    register: u16,
    width: usize,
    value: u16,
) -> Result<(), Error<R::Error>> {
    io.write(register, &value.to_le_bytes()[..width])
        .map_err(Error::Transport)
}

fn update<R: Registers>(
    io: &mut R,
    register: u16,
    width: usize,
    clear: u16,
    set: u16,
) -> Result<(), Error<R::Error>> {
    let value = (read(io, register, width)? & !clear) | set;
    write(io, register, width, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        autoload: bool,
        enabled: bool,
    }

    impl Registers for Fake {
        type Error = ();

        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), ()> {
            bytes.fill(0);
            if register == POWER_STATE && bytes.len() == 1 && self.autoload {
                bytes[0] = AUTOLOAD_DONE as u8;
            }
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            assert!(self.autoload, "wrote a register before autoload");
            if register == MAC_ENABLE {
                assert_eq!(bytes, MAC_ENGINES.to_le_bytes());
                self.enabled = true;
            }
            Ok(())
        }
    }

    #[test]
    fn waits_for_autoload_before_writes_and_stops_on_timeout() {
        let mut io = Fake {
            autoload: false,
            enabled: false,
        };
        let mut power = PowerUp::new();
        for _ in 0..99 {
            assert_eq!(power.step(&mut io), Ok(Progress::WaitMillis(1)));
        }
        assert_eq!(
            power.step(&mut io),
            Err(Error::Timeout {
                register: POWER_STATE,
                value: 0
            })
        );
        assert_eq!(power.step(&mut io), Err(Error::ResetRequired));
        assert!(!io.enabled);
    }

    #[test]
    fn powers_mac_only_at_end_of_a_successful_sequence() {
        let mut io = Fake {
            autoload: true,
            enabled: false,
        };
        let mut power = PowerUp::new();
        for _ in 0..16 {
            if power.step(&mut io).unwrap() == Progress::Ready {
                assert!(io.enabled);
                return;
            }
            assert!(!io.enabled);
        }
        panic!("MAC did not become ready");
    }
}
