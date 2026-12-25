pub const VENDOR_REQUEST: u8 = 0x05;
pub const REQUEST_TYPE_READ: u8 = 0xc0;
pub const REQUEST_TYPE_WRITE: u8 = 0x40;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn vendor_read(address: u32, length: u16) -> Self {
        Self::vendor(REQUEST_TYPE_READ, address, length)
    }

    pub fn vendor_write(address: u32, length: u16) -> Self {
        Self::vendor(REQUEST_TYPE_WRITE, address, length)
    }

    fn vendor(request_type: u8, address: u32, length: u16) -> Self {
        Self {
            request_type,
            request: VENDOR_REQUEST,
            value: address as u16,
            index: ((address >> 16) & 0xff) as u16,
            length,
        }
    }

    pub fn to_bytes(self) -> [u8; 8] {
        let value = self.value.to_le_bytes();
        let index = self.index.to_le_bytes();
        let length = self.length.to_le_bytes();
        [
            self.request_type,
            self.request,
            value[0],
            value[1],
            index[0],
            index[1],
            length[0],
            length[1],
        ]
    }
}

pub trait Transport {
    type Error;
    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, Self::Error>;
    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, Self::Error>;
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, Self::Error>;
    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<usize, Self::Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_vendor_read_setup() {
        let setup = Setup::vendor_read(0x00ab_cd34, 0x1234);
        assert_eq!(setup.request_type, 0xc0);
        assert_eq!(setup.request, 0x05);
        assert_eq!(setup.value, 0xcd34);
        assert_eq!(setup.index, 0x00ab);
        assert_eq!(
            setup.to_bytes(),
            [0xc0, 0x05, 0x34, 0xcd, 0xab, 0x00, 0x34, 0x12],
        );
    }

    #[test]
    fn encodes_vendor_write_setup_and_ignores_high_address_bits() {
        let setup = Setup::vendor_write(0xff12_3456, 2);
        assert_eq!(setup.request_type, 0x40);
        assert_eq!(setup.value, 0x3456);
        assert_eq!(setup.index, 0x0012);
        assert_eq!(
            setup.to_bytes(),
            [0x40, 0x05, 0x56, 0x34, 0x12, 0x00, 0x02, 0x00],
        );
    }
}
