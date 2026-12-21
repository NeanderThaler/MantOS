//! Polled, high-speed USB subset for the B+ hub and onboard Ethernet function.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    Timeout = 0,
    Disconnected = 1,
    Stall = 2,
    Transfer = 3,
    Descriptor = 4,
    Unsupported = 5,
    Buffer = 6,
    Link = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
}

impl Setup {
    pub fn bytes(self, length: u16) -> [u8; 8] {
        let [vl, vh] = self.value.to_le_bytes();
        let [il, ih] = self.index.to_le_bytes();
        let [ll, lh] = length.to_le_bytes();
        [self.request_type, self.request, vl, vh, il, ih, ll, lh]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Device {
    pub address: u8,
    pub bulk_in: u8,
    pub bulk_out: u8,
}

pub trait Host {
    /// EP0 is 64 bytes. The data slice supplies wLength, including zero for no data.
    fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error>;
    /// Endpoint numbers exclude the direction bit. Both bulk endpoints use 512 bytes.
    fn bulk_out(&mut self, device: Device, data: &[u8]) -> Result<(), Error>;
    fn bulk_in(&mut self, device: Device, data: &mut [u8]) -> Result<usize, Error>;
    fn delay_us(&mut self, us: u32) -> Result<(), Error>;
}
