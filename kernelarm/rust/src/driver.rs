//! Shared, hardware-independent driver contracts.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriverError {
    InvalidArgument,
    InvalidState,
    Timeout,
    Io,
}

/// Monotonic time and delay operations supplied by the platform.
///
/// Implementations must use wrapping subtraction for elapsed-time comparisons
/// and must not access hardware from host-side tests.
pub trait TimeSource {
    fn now(&mut self) -> Result<u32, DriverError>;
    fn delay_us(&mut self, microseconds: u32) -> Result<(), DriverError>;
}
