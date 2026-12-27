//! USB transport boundary shared by the protocol layers.

pub const BMI_SEND_COMMAND: u8 = 1;
pub const BMI_RECEIVE_RESPONSE: u8 = 2;

/// Endpoint numbers exclude the USB direction bit.
///
/// Implementations choose the appropriate xHCI endpoint and map its errors.
/// Every successful method returns the actual byte count, which may be short.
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

    /// What has arrived, without waiting for it.
    fn try_bulk_in(
        &mut self,
        endpoint: u8,
        data: &mut [u8],
    ) -> Result<Option<usize>, Self::Error> {
        self.bulk_in(endpoint, data).map(Some)
    }

    /// Lets some time pass, while something is expected.
    fn pause(&mut self) {}

    /// Time in hundredths of a second.
    fn now(&mut self) -> u64 {
        0
    }
}
