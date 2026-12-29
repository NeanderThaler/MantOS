//! MAC receive filters for a passive management-frame diagnostic.

use crate::firmware::{Progress, Registers};

const TRX_DMA: u16 = 0x010c;
const PAGE_SIZE: u16 = 0x0104;
const RX_FIFO_BOUNDARY: u16 = 0x0116;
const USB_OPTIONS: u16 = 0xfe55;
const RX_CONFIG: u16 = 0x0608;
const RX_DRIVER_INFO: u16 = 0x060f;
const MANAGEMENT_FILTER: u16 = 0x06a0;
const CONTROL_FILTER: u16 = 0x06a2;
const DATA_FILTER: u16 = 0x06a4;

const RX_DMA_AGGREGATION: u8 = 1 << 2;
const USB_AGGREGATION: u8 = 1 << 3;
const ACCEPT_ANY_DESTINATION: u32 = 1;
const ACCEPT_PHYSICAL_MATCH: u32 = 1 << 1;
const ACCEPT_MULTICAST: u32 = 1 << 2;
const ACCEPT_BROADCAST: u32 = 1 << 3;
const ACCEPT_MANAGEMENT: u32 = 1 << 13;
const ACCEPT_DATA: u32 = 1 << 11;
const ACCEPT_BEACON: u16 = 1 << 8;

/// Read back the acceptance controls without modifying the receive path.
pub fn filter_state<R: Registers>(io: &mut R) -> Result<(u32, u16), R::Error> {
    let mut config = [0; 4];
    let mut data = [0; 2];
    io.read(RX_CONFIG, &mut config)?;
    io.read(DATA_FILTER, &mut data)?;
    Ok((u32::from_le_bytes(config), u16::from_le_bytes(data)))
}

#[derive(Clone, Copy)]
enum Stage {
    PageSize,
    FifoBoundary,
    UsbAggregation,
    DmaAggregation,
    DriverInfo,
    Data,
    Control,
    Management,
    Receive,
    Ready,
    Failed,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ResetRequired,
}

/// Only prepares digital receive filters. Does not program the RF, channel,
/// packet-buffer queues, or enable transmission.
pub struct Setup(Stage, u16, bool);

impl Setup {
    pub const fn new() -> Self {
        Self(Stage::FifoBoundary, ACCEPT_BEACON, false)
    }

    pub const fn with_probe_responses() -> Self {
        Self(Stage::FifoBoundary, ACCEPT_BEACON | (1 << 5), false)
    }

    pub const fn with_association() -> Self {
        Self(
            Stage::FifoBoundary,
            ACCEPT_BEACON | (1 << 5) | (1 << 11) | (1 << 1),
            true,
        )
    }

    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        let (result, next) = match self.0 {
            Stage::FifoBoundary => (
                io.write(RX_FIFO_BOUNDARY, &0x27ffu16.to_le_bytes()),
                Stage::PageSize,
            ),
            Stage::PageSize => (io.write(PAGE_SIZE, &[0x11]), Stage::UsbAggregation),
            Stage::UsbAggregation => (
                clear(io, USB_OPTIONS, USB_AGGREGATION),
                Stage::DmaAggregation,
            ),
            Stage::DmaAggregation => (clear(io, TRX_DMA, RX_DMA_AGGREGATION), Stage::DriverInfo),
            Stage::DriverInfo => (io.write(RX_DRIVER_INFO, &[0]), Stage::Data),
            Stage::Data => (
                io.write(DATA_FILTER, if self.2 { &[255; 2] } else { &[0; 2] }),
                Stage::Control,
            ),
            Stage::Control => (io.write(CONTROL_FILTER, &[0, 0]), Stage::Management),
            Stage::Management => (
                io.write(MANAGEMENT_FILTER, &self.1.to_le_bytes()),
                Stage::Receive,
            ),
            Stage::Receive => (
                io.write(
                    RX_CONFIG,
                    &(ACCEPT_BROADCAST | ACCEPT_MANAGEMENT | if self.2 {
                        ACCEPT_PHYSICAL_MATCH | ACCEPT_MULTICAST | ACCEPT_DATA
                    } else {
                        ACCEPT_ANY_DESTINATION
                    })
                    .to_le_bytes(),
                ),
                Stage::Ready,
            ),
            Stage::Ready => return Ok(Progress::Ready),
            Stage::Failed => return Err(Error::ResetRequired),
        };
        if let Err(error) = result {
            self.0 = Stage::Failed;
            return Err(Error::Transport(error));
        }
        self.0 = next;
        Ok(if matches!(next, Stage::Ready) {
            Progress::Ready
        } else {
            Progress::Pending
        })
    }
}

impl Default for Setup {
    fn default() -> Self {
        Self::new()
    }
}

fn clear<R: Registers>(io: &mut R, register: u16, mask: u8) -> Result<(), R::Error> {
    let mut value = [0];
    io.read(register, &mut value)?;
    io.write(register, &[value[0] & !mask])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        fail: bool,
        writes: usize,
    }

    impl Registers for Fake {
        type Error = ();

        fn read(&mut self, _: u16, bytes: &mut [u8]) -> Result<(), ()> {
            bytes[0] = 0xff;
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            self.writes += 1;
            if self.fail {
                return Err(());
            }
            match register {
                USB_OPTIONS => assert_eq!(bytes, &[0xf7]),
                TRX_DMA => assert_eq!(bytes, &[0xfb]),
                RX_DRIVER_INFO => assert_eq!(bytes, &[0]),
                RX_FIFO_BOUNDARY => assert_eq!(bytes, &[0xff, 0x27]),
                PAGE_SIZE => assert_eq!(bytes, &[0x11]),
                DATA_FILTER | CONTROL_FILTER => assert_eq!(bytes, &[0, 0]),
                MANAGEMENT_FILTER => assert_eq!(bytes, &[0, 1]),
                RX_CONFIG => assert_eq!(bytes, &[9, 32, 0, 0]),
                _ => panic!("unexpected register {register:#x}"),
            }
            Ok(())
        }
    }

    #[test]
    fn disables_aggregation_and_accepts_only_beacon_subtype() {
        let mut io = Fake {
            fail: false,
            writes: 0,
        };
        let mut setup = Setup::new();
        for _ in 0..8 {
            assert_eq!(setup.step(&mut io), Ok(Progress::Pending));
        }
        assert_eq!(setup.step(&mut io), Ok(Progress::Ready));
        assert_eq!(io.writes, 9);
    }

    #[test]
    fn a_failed_write_does_not_advance_to_further_registers() {
        let mut io = Fake {
            fail: true,
            writes: 0,
        };
        let mut setup = Setup::new();
        assert_eq!(setup.step(&mut io), Err(Error::Transport(())));
        assert_eq!(setup.step(&mut io), Err(Error::ResetRequired));
        assert_eq!(io.writes, 1);
    }
}
