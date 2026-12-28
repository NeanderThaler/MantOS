//! Packet-buffer linked-list setup for normal RTL8188CUS USB devices.
//!
//! Pages 0..=248 form the linear transmit list. Page 248 terminates that
//! list, while pages 249..=255 form a ring. The LLT register uses operation
//! bits 31..30, an 8-bit page address in bits 15..8, and an 8-bit next page
//! in bits 7..0. Each step performs at most one register transfer.
//!
//! Public protocol references (Linux v6.12):
//! - [LLT table and write protocol](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/mac.c)
//! - [Register fields and polling limit](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192ce/reg.h)
//! - [USB packet-page constants](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/hw.h)

use crate::firmware::{Progress, Registers};

const LLT_INIT: u16 = 0x01e0;
const LAST_PAGE: u8 = 255;
const LINEAR_END: u8 = 248;
const RING_START: u8 = 249;
const OPERATION_MASK: u32 = 0b11 << 30;
const WRITE_ACCESS: u32 = 1 << 30;
const MAX_POLLS: u8 = 20;

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    Timeout { address: u8, value: u32 },
    ResetRequired,
}

#[derive(Clone, Copy)]
enum Stage {
    Write(u8),
    Poll { address: u8, polls: u8 },
    Done,
    Failed,
}

/// Bounded, allocation-free LLT table initialization after firmware upload.
pub struct Llt {
    stage: Stage,
}

impl Llt {
    pub const fn new() -> Self {
        Self {
            stage: Stage::Write(0),
        }
    }

    /// Issue one write or poll. Follow `WaitMillis` before calling again.
    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        let result = self.advance(io);
        if result.is_err() {
            self.stage = Stage::Failed;
        }
        result
    }

    fn advance<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        match self.stage {
            Stage::Write(address) => {
                let command =
                    WRITE_ACCESS | ((address as u32) << 8) | u32::from(next_page(address));
                io.write(LLT_INIT, &command.to_le_bytes())
                    .map_err(Error::Transport)?;
                self.stage = Stage::Poll { address, polls: 0 };
                Ok(Progress::Pending)
            }
            Stage::Poll { address, polls } => {
                let mut bytes = [0; 4];
                io.read(LLT_INIT, &mut bytes).map_err(Error::Transport)?;
                let value = u32::from_le_bytes(bytes);
                if value & OPERATION_MASK == 0 {
                    if address == LAST_PAGE {
                        self.stage = Stage::Done;
                        Ok(Progress::Ready)
                    } else {
                        self.stage = Stage::Write(address + 1);
                        Ok(Progress::Pending)
                    }
                } else {
                    let polls = polls + 1;
                    if polls == MAX_POLLS {
                        Err(Error::Timeout { address, value })
                    } else {
                        self.stage = Stage::Poll { address, polls };
                        Ok(Progress::WaitMillis(1))
                    }
                }
            }
            Stage::Done => Ok(Progress::Ready),
            Stage::Failed => Err(Error::ResetRequired),
        }
    }
}

impl Default for Llt {
    fn default() -> Self {
        Self::new()
    }
}

fn next_page(address: u8) -> u8 {
    match address {
        0..=247 | 249..=254 => address + 1,
        LINEAR_END => 0xff,
        LAST_PAGE => RING_START,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        commands: [u32; 256],
        writes: usize,
        reads: usize,
        busy_reads: u8,
        poll_count: u8,
        fail_write: Option<usize>,
        fail_read: Option<usize>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                commands: [0; 256],
                writes: 0,
                reads: 0,
                busy_reads: 0,
                poll_count: 0,
                fail_write: None,
                fail_read: None,
            }
        }
    }

    impl Registers for Fake {
        type Error = ();

        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), ()> {
            assert_eq!(register, LLT_INIT);
            assert_eq!(bytes.len(), 4);
            if self.fail_read == Some(self.reads) {
                return Err(());
            }
            self.reads += 1;
            assert!(self.writes > 0);
            let command = self.commands[self.writes - 1];
            let value = if self.poll_count < self.busy_reads {
                self.poll_count += 1;
                command
            } else {
                self.poll_count = 0;
                command & !OPERATION_MASK
            };
            bytes.copy_from_slice(&value.to_le_bytes());
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            assert_eq!(register, LLT_INIT);
            assert_eq!(bytes.len(), 4);
            if self.fail_write == Some(self.writes) {
                return Err(());
            }
            assert!(self.writes < self.commands.len());
            self.commands[self.writes] = u32::from_le_bytes(bytes.try_into().unwrap());
            self.writes += 1;
            self.poll_count = 0;
            Ok(())
        }
    }

    fn expected_command(address: u8) -> u32 {
        let next = match address {
            248 => 0xff,
            255 => 249,
            _ => address + 1,
        };
        WRITE_ACCESS | ((address as u32) << 8) | u32::from(next)
    }

    #[test]
    fn writes_the_complete_linear_list_and_ring() {
        let mut fake = Fake::new();
        fake.busy_reads = 1;
        let mut llt = Llt::new();

        for _ in 0..(256 * 3) {
            match llt.step(&mut fake).unwrap() {
                Progress::Ready => {
                    assert_eq!(fake.writes, 256);
                    assert_eq!(fake.reads, 512);
                    for address in 0..=255 {
                        assert_eq!(fake.commands[address as usize], expected_command(address));
                    }
                    assert_eq!(llt.step(&mut fake), Ok(Progress::Ready));
                    return;
                }
                Progress::Pending | Progress::WaitMillis(1) => {}
                other => panic!("unexpected progress: {other:?}"),
            }
        }
        panic!("LLT table did not finish");
    }

    #[test]
    fn busy_poll_times_out_and_requires_reset() {
        let mut fake = Fake::new();
        fake.busy_reads = MAX_POLLS;
        let mut llt = Llt::new();

        assert_eq!(llt.step(&mut fake), Ok(Progress::Pending));
        for _ in 0..MAX_POLLS - 1 {
            assert_eq!(llt.step(&mut fake), Ok(Progress::WaitMillis(1)));
        }
        let value = fake.commands[0];
        assert_eq!(
            llt.step(&mut fake),
            Err(Error::Timeout { address: 0, value })
        );
        assert_eq!(llt.step(&mut fake), Err(Error::ResetRequired));
        assert_eq!(fake.writes, 1);
    }

    #[test]
    fn a_middle_write_failure_stops_the_table() {
        let mut fake = Fake::new();
        fake.fail_write = Some(100);
        let mut llt = Llt::new();

        for _ in 0..1000 {
            match llt.step(&mut fake) {
                Ok(Progress::Pending | Progress::WaitMillis(1)) => {}
                Err(Error::Transport(())) => {
                    assert_eq!(fake.writes, 100);
                    assert_eq!(llt.step(&mut fake), Err(Error::ResetRequired));
                    return;
                }
                other => panic!("unexpected result: {other:?}"),
            }
        }
        panic!("write failure was not reported");
    }

    #[test]
    fn a_poll_transport_failure_stops_the_table() {
        let mut fake = Fake::new();
        fake.fail_read = Some(4);
        let mut llt = Llt::new();

        for _ in 0..100 {
            match llt.step(&mut fake) {
                Ok(Progress::Pending) => {}
                Err(Error::Transport(())) => {
                    assert!(fake.writes < 256);
                    assert_eq!(llt.step(&mut fake), Err(Error::ResetRequired));
                    return;
                }
                other => panic!("unexpected result: {other:?}"),
            }
        }
        panic!("read failure was not reported");
    }
}
