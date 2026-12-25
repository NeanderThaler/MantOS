//! What USB controllers of all kernels share.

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
