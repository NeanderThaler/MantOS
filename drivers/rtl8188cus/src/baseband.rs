//! Clock and reset preamble for the USB baseband. This does not configure the PHY.

use crate::firmware::{Progress, Registers};

const SYSTEM_FUNCTION: u16 = 0x002;
const BASEBAND_RESET_RELEASE: u16 = 0x0003;
const DIGITAL_RF_IO: u16 = 0x2000;
const USB_FUNCTIONS: u8 = 0x14;
const RF_CONTROL: u16 = 0x01f;
const RF_RESET_RELEASE: u8 = 0x07;

// USB analog startup values from FreeBSD rtwn's RTL8192CU register sequence.
// https://github.com/freebsd/freebsd-src/blob/019bdd6673b625f2d1e5321897211b408ab02a5a/sys/dev/rtwn/rtl8192c/usb/r92cu_init.c
const CLOCK_WRITES: [(u16, &[u8]); 6] = [
    (0x028, &[0x83, 0xdb]),
    (RF_CONTROL, &[RF_RESET_RELEASE]),
    (
        SYSTEM_FUNCTION,
        &[USB_FUNCTIONS | BASEBAND_RESET_RELEASE as u8],
    ),
    (0x022, &[0x0f]),
    (0x015, &[0xe9]),
    (0x025, &[0x80]),
];

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ResetRequired,
}

#[derive(Default)]
pub struct Enable {
    step: usize,
    failed: bool,
}

impl Enable {
    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        if self.failed {
            return Err(Error::ResetRequired);
        }
        let result = if self.step == 0 {
            let mut bytes = [0; 2];
            io.read(SYSTEM_FUNCTION, &mut bytes).and_then(|()| {
                let enabled = u16::from_le_bytes(bytes) | DIGITAL_RF_IO | BASEBAND_RESET_RELEASE;
                io.write(SYSTEM_FUNCTION, &enabled.to_le_bytes())
            })
        } else if let Some(&(register, bytes)) = CLOCK_WRITES.get(self.step - 1) {
            io.write(register, bytes)
        } else {
            return Ok(Progress::Ready);
        };
        if let Err(error) = result {
            self.failed = true;
            return Err(Error::Transport(error));
        }
        self.step += 1;
        Ok(Progress::Pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        writes: usize,
        fail_rf: bool,
    }

    impl Registers for Fake {
        type Error = u16;

        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), u16> {
            assert_eq!(register, SYSTEM_FUNCTION);
            bytes.copy_from_slice(&[0x14, 0x80]);
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), u16> {
            if self.writes == 0 {
                assert_eq!((register, bytes), (SYSTEM_FUNCTION, &[0x17, 0xa0][..]));
            }
            if register == RF_CONTROL && self.fail_rf {
                return Err(register);
            }
            self.writes += 1;
            Ok(())
        }
    }

    #[test]
    fn release_reset_preserves_the_existing_system_functions() {
        let mut state = Enable::default();
        let mut io = Fake::default();
        for _ in 0..7 {
            assert_eq!(state.step(&mut io), Ok(Progress::Pending));
        }
        assert_eq!(state.step(&mut io), Ok(Progress::Ready));
        assert_eq!(io.writes, 7);
    }

    #[test]
    fn failed_rf_enable_prevents_following_clock_writes() {
        let mut state = Enable::default();
        let mut io = Fake {
            fail_rf: true,
            ..Fake::default()
        };
        assert_eq!(state.step(&mut io), Ok(Progress::Pending));
        assert_eq!(state.step(&mut io), Ok(Progress::Pending));
        assert_eq!(state.step(&mut io), Err(Error::Transport(RF_CONTROL)));
        assert_eq!(state.step(&mut io), Err(Error::ResetRequired));
        assert_eq!(io.writes, 2);
    }
}
