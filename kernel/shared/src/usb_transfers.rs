//! Hardware-independent USB transfer contracts and nonblocking state machines.
//!
//! A host controller submits transfers and reports completions. A device pipe
//! drives those transfers to a terminal result without allocating. The host uses
//! DMA bounce buffers: outgoing bytes are copied at submission and incoming
//! bytes are copied to the caller when the transfer is released. `Transfer`
//! retains the caller's buffer borrow until that release succeeds.

use crate::usb::Error;
use crate::usb_model::{DeviceStatus, SetupPacket, TransferResult, TransferStatus};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceHandle(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferHandle(pub u32);

/// Controller operations needed by class drivers. Endpoint addresses include
/// bit 7 for IN, as in a USB endpoint descriptor.
pub trait Host {
    /// Submit a control transfer. The caller keeps the buffer borrowed until
    /// `release` succeeds; the host copies through its DMA bounce buffer.
    fn submit_control(
        &mut self,
        device: DeviceHandle,
        setup: SetupPacket,
        data: &mut [u8],
        timeout_ms: u64,
    ) -> Result<TransferHandle, Error>;

    /// Submit a bulk or interrupt transfer on an endpoint address.
    fn submit_data(
        &mut self,
        device: DeviceHandle,
        endpoint: u8,
        data: &mut [u8],
        timeout_ms: u64,
    ) -> Result<TransferHandle, Error>;

    /// Poll one handle without completing transfers belonging to other handles.
    fn poll(&mut self, handle: TransferHandle) -> Result<Option<TransferResult>, Error>;

    /// Cancel one transfer. If completion won the race, return its result.
    fn cancel(&mut self, handle: TransferHandle) -> Result<TransferResult, Error>;

    /// Release controller resources and copy received bytes to the original
    /// caller buffer only after the controller confirms DMA quiescence.
    fn release(
        &mut self,
        handle: TransferHandle,
        buffer: &mut [u8],
    ) -> Result<(), Error>;

    /// Clear a stalled endpoint in both the device and the controller.
    fn clear_halt(&mut self, device: DeviceHandle, endpoint: u8) -> Result<(), Error>;

    fn device_status(&mut self, device: DeviceHandle) -> Result<DeviceStatus, Error>;

    /// Monotonic milliseconds; it must advance while `pause` is waiting.
    fn now_ms(&mut self) -> u64;

    fn pause(&mut self) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferState {
    Submitted,
    Completed,
    Failed,
    TimedOut,
    Cancelled,
    Disconnected,
}

/// One owned transfer and its controller handle. DMA buffers belong to the host.
pub struct Transfer<'a> {
    handle: TransferHandle,
    buffer: &'a mut [u8],
    state: TransferState,
    result: TransferResult,
    deadline_ms: u64,
    released: bool,
}

impl<'a> Transfer<'a> {
    pub fn control(
        host: &mut impl Host,
        device: DeviceHandle,
        setup: SetupPacket,
        data: &'a mut [u8],
        timeout_ms: u64,
    ) -> Result<Self, Error> {
        if usize::from(setup.length) != data.len() {
            return Err(Error::Buffer);
        }
        let handle = host.submit_control(device, setup, data, timeout_ms)?;
        Ok(Self::new(handle, data, host.now_ms().saturating_add(timeout_ms)))
    }

    pub fn data(
        host: &mut impl Host,
        device: DeviceHandle,
        endpoint: u8,
        data: &'a mut [u8],
        timeout_ms: u64,
    ) -> Result<Self, Error> {
        let handle = host.submit_data(device, endpoint, data, timeout_ms)?;
        Ok(Self::new(handle, data, host.now_ms().saturating_add(timeout_ms)))
    }

    fn new(handle: TransferHandle, buffer: &'a mut [u8], deadline_ms: u64) -> Self {
        Self {
            handle,
            buffer,
            state: TransferState::Submitted,
            result: TransferResult::completed(0),
            deadline_ms,
            released: false,
        }
    }

    pub const fn handle(&self) -> TransferHandle {
        self.handle
    }

    pub const fn state(&self) -> TransferState {
        self.state
    }

    pub const fn result(&self) -> TransferResult {
        self.result
    }

    pub fn poll(&mut self, host: &mut impl Host) -> Result<Option<TransferResult>, Error> {
        if self.state != TransferState::Submitted {
            return Ok(Some(self.result));
        }
        match host.poll(self.handle) {
            Ok(Some(result)) => {
                self.finish(result);
                Ok(Some(result))
            }
            Ok(None) => {
                if host.now_ms() < self.deadline_ms {
                    return Ok(None);
                }
                let result = host.cancel(self.handle)?;
                if result.status == TransferStatus::Cancelled {
                    self.result = TransferResult {
                        transferred: result.transferred,
                        status: TransferStatus::TimedOut,
                    };
                    self.state = TransferState::TimedOut;
                    return Ok(Some(self.result));
                }
                self.finish(result);
                Ok(Some(result))
            }
            Err(error) => {
                self.result = TransferResult::failure(error);
                self.state = if error == Error::Disconnected {
                    TransferState::Disconnected
                } else if error == Error::Timeout {
                    TransferState::TimedOut
                } else {
                    TransferState::Failed
                };
                Err(error)
            }
        }
    }

    pub fn cancel(&mut self, host: &mut impl Host) -> Result<TransferResult, Error> {
        if self.state != TransferState::Submitted {
            return Ok(self.result);
        }
        let result = host.cancel(self.handle)?;
        self.finish(result);
        Ok(result)
    }

    fn finish(&mut self, result: TransferResult) {
        self.result = result;
        self.state = match result.status {
            TransferStatus::Completed | TransferStatus::Short => TransferState::Completed,
            TransferStatus::TimedOut => TransferState::TimedOut,
            TransferStatus::Cancelled => TransferState::Cancelled,
            TransferStatus::Disconnected => TransferState::Disconnected,
            TransferStatus::Stalled | TransferStatus::Error => TransferState::Failed,
        };
    }

    /// Release controller resources. The buffer remains owned by this value
    /// until `into_buffer` consumes it, including when release fails.
    pub fn release(&mut self, host: &mut impl Host) -> Result<(), Error> {
        if self.state == TransferState::Submitted {
            return Err(Error::Transfer);
        }
        if self.released {
            return Ok(());
        }
        host.release(self.handle, &mut *self.buffer)?;
        self.released = true;
        Ok(())
    }

    pub fn into_buffer(self) -> Result<&'a mut [u8], Error> {
        if self.released {
            Ok(self.buffer)
        } else {
            // Do not end the borrow while the host may still use DMA memory.
            core::mem::forget(self);
            Err(Error::Transfer)
        }
    }
}

/// Synchronous device-side convenience operations. Implementations may add
/// class-specific behavior while retaining the same host contract.
pub trait Pipe {
    fn control(
        &mut self,
        host: &mut impl Host,
        device: DeviceHandle,
        setup: SetupPacket,
        data: &mut [u8],
        timeout_ms: u64,
    ) -> Result<TransferResult, Error> {
        run(Transfer::control(host, device, setup, data, timeout_ms)?, host)
    }

    fn data(
        &mut self,
        host: &mut impl Host,
        device: DeviceHandle,
        endpoint: u8,
        data: &mut [u8],
        timeout_ms: u64,
    ) -> Result<TransferResult, Error> {
        run(Transfer::data(host, device, endpoint, data, timeout_ms)?, host)
    }

    fn clear_halt(
        &mut self,
        host: &mut impl Host,
        device: DeviceHandle,
        endpoint: u8,
    ) -> Result<(), Error> {
        host.clear_halt(device, endpoint)
    }
}

fn run(mut transfer: Transfer<'_>, host: &mut impl Host) -> Result<TransferResult, Error> {
    let result = loop {
        match transfer.poll(host) {
            Ok(Some(result)) => break Ok(result),
            Ok(None) => host.pause(),
            Err(error) => break Err(error),
        }
    };
    if let Err(error) = transfer.release(host) {
        // The host still owns DMA resources. Forget the transfer rather than
        // dropping its buffer borrow and allowing the caller to reuse memory.
        core::mem::forget(transfer);
        return Err(error);
    }
    let _buffer = transfer.into_buffer().unwrap();
    match result {
        Ok(result) => Ok(result),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    struct MockEvent {
        handle: TransferHandle,
        result: TransferResult,
    }

    struct MockHost {
        events: Vec<MockEvent>,
        next_handle: u32,
        now: u64,
        cancelled: Option<TransferHandle>,
        released: Option<TransferHandle>,
        release_error: bool,
        halted: Option<(DeviceHandle, u8)>,
        status: DeviceStatus,
        automatic: Option<TransferResult>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                events: Vec::new(),
                next_handle: 1,
                now: 0,
                cancelled: None,
                released: None,
                release_error: false,
                halted: None,
                status: DeviceStatus::connected(),
                automatic: None,
            }
        }

        fn complete(&mut self, handle: TransferHandle, result: TransferResult) {
            self.events.push(MockEvent { handle, result });
        }

        fn submit(&mut self) -> TransferHandle {
            let handle = TransferHandle(self.next_handle);
            self.next_handle += 1;
            handle
        }
    }

    impl Host for MockHost {
        fn submit_control(
            &mut self,
            _device: DeviceHandle,
            _setup: SetupPacket,
            _data: &mut [u8],
            _timeout_ms: u64,
        ) -> Result<TransferHandle, Error> {
            Ok(self.submit())
        }

        fn submit_data(
            &mut self,
            _device: DeviceHandle,
            _endpoint: u8,
            _data: &mut [u8],
            _timeout_ms: u64,
        ) -> Result<TransferHandle, Error> {
            Ok(self.submit())
        }

        fn poll(&mut self, handle: TransferHandle) -> Result<Option<TransferResult>, Error> {
            if let Some(result) = self.automatic {
                return Ok(Some(result));
            }
            let Some(index) = self.events.iter().position(|event| event.handle == handle) else {
                return Ok(None);
            };
            Ok(Some(self.events.remove(index).result))
        }

        fn cancel(&mut self, handle: TransferHandle) -> Result<TransferResult, Error> {
            self.cancelled = Some(handle);
            if let Some(index) = self.events.iter().position(|event| event.handle == handle) {
                return Ok(self.events.remove(index).result);
            }
            Ok(TransferResult {
                transferred: 0,
                status: TransferStatus::Cancelled,
            })
        }

        fn release(&mut self, handle: TransferHandle, _buffer: &mut [u8]) -> Result<(), Error> {
            if self.release_error {
                return Err(Error::Transfer);
            }
            self.released = Some(handle);
            Ok(())
        }

        fn clear_halt(&mut self, device: DeviceHandle, endpoint: u8) -> Result<(), Error> {
            self.halted = Some((device, endpoint));
            Ok(())
        }

        fn device_status(&mut self, _device: DeviceHandle) -> Result<DeviceStatus, Error> {
            Ok(self.status)
        }

        fn now_ms(&mut self) -> u64 {
            self.now
        }

        fn pause(&mut self) {
            self.now += 1;
        }
    }

    fn data_transfer<'a>(host: &mut MockHost, data: &'a mut [u8]) -> Transfer<'a> {
        Transfer::data(host, DeviceHandle(1), 0x81, data, 100).unwrap()
    }

    #[test]
    fn completion_is_matched_to_the_requested_handle() {
        let mut host = MockHost::new();
        let mut first_data = [0; 4];
        let mut second_data = [0; 4];
        let mut first = data_transfer(&mut host, &mut first_data);
        let mut second = data_transfer(&mut host, &mut second_data);
        host.complete(second.handle(), TransferResult::completed(2));
        host.complete(first.handle(), TransferResult::completed(1));

        assert_eq!(first.poll(&mut host), Ok(Some(TransferResult::completed(1))));
        assert_eq!(second.poll(&mut host), Ok(Some(TransferResult::completed(2))));
        assert_eq!(first.poll(&mut host), Ok(Some(TransferResult::completed(1))));
        first.release(&mut host).unwrap();
        second.release(&mut host).unwrap();
    }

    #[test]
    fn short_packets_and_stalls_have_distinct_results() {
        let mut host = MockHost::new();
        let mut data = [0; 4];
        let mut transfer = data_transfer(&mut host, &mut data);
        host.complete(transfer.handle(), TransferResult::short(3));
        assert_eq!(transfer.poll(&mut host), Ok(Some(TransferResult::short(3))));
        assert_eq!(transfer.state(), TransferState::Completed);
        transfer.release(&mut host).unwrap();
        assert_eq!(transfer.into_buffer().unwrap(), &[0; 4]);

        let mut data = [0; 4];
        let mut transfer = data_transfer(&mut host, &mut data);
        host.complete(
            transfer.handle(),
            TransferResult {
                transferred: 2,
                status: TransferStatus::Stalled,
            },
        );
        assert_eq!(
            transfer.poll(&mut host),
            Ok(Some(TransferResult {
                transferred: 2,
                status: TransferStatus::Stalled,
            }))
        );
        assert_eq!(transfer.state(), TransferState::Failed);
    }

    #[test]
    fn timeout_cancels_only_its_own_transfer() {
        let mut host = MockHost::new();
        let mut data = [0; 4];
        let mut transfer = Transfer::data(&mut host, DeviceHandle(1), 0x81, &mut data, 5).unwrap();
        host.now = 5;
        assert_eq!(
            transfer.poll(&mut host),
            Ok(Some(TransferResult {
                transferred: 0,
                status: TransferStatus::TimedOut,
            }))
        );
        assert_eq!(host.cancelled, Some(transfer.handle()));
        assert_eq!(transfer.state(), TransferState::TimedOut);
    }

    #[test]
    fn completion_wins_a_cancel_race() {
        let mut host = MockHost::new();
        let mut data = [0; 4];
        let mut transfer = Transfer::data(&mut host, DeviceHandle(1), 0x81, &mut data, 5).unwrap();
        host.now = 5;
        host.complete(transfer.handle(), TransferResult::completed(4));
        assert_eq!(
            transfer.poll(&mut host),
            Ok(Some(TransferResult::completed(4)))
        );
        assert_eq!(host.cancelled, None);
        assert_eq!(transfer.state(), TransferState::Completed);
    }

    #[test]
    fn explicit_cancellation_and_disconnect_are_terminal() {
        let mut host = MockHost::new();
        let mut data = [0; 4];
        let mut transfer = data_transfer(&mut host, &mut data);
        assert_eq!(
            transfer.cancel(&mut host),
            Ok(TransferResult {
                transferred: 0,
                status: TransferStatus::Cancelled,
            })
        );
        assert_eq!(transfer.state(), TransferState::Cancelled);

        let mut data = [0; 4];
        let mut transfer = data_transfer(&mut host, &mut data);
        host.complete(
            transfer.handle(),
            TransferResult {
                transferred: 0,
                status: TransferStatus::Disconnected,
            },
        );
        assert_eq!(
            transfer.poll(&mut host),
            Ok(Some(TransferResult {
                transferred: 0,
                status: TransferStatus::Disconnected,
            }))
        );
        assert_eq!(transfer.state(), TransferState::Disconnected);
    }

    #[test]
    fn pipe_releases_resources_and_clear_halt_uses_the_device_endpoint() {
        struct MockPipe;
        impl Pipe for MockPipe {}

        let mut host = MockHost::new();
        host.automatic = Some(TransferResult::completed(4));
        let mut data = [0; 4];
        let result = MockPipe
            .data(&mut host, DeviceHandle(7), 0x82, &mut data, 10)
            .unwrap();
        assert_eq!(result, TransferResult::completed(4));
        assert!(host.released.is_some());
        MockPipe
            .clear_halt(&mut host, DeviceHandle(7), 0x82)
            .unwrap();
        assert_eq!(host.halted, Some((DeviceHandle(7), 0x82)));
    }

    #[test]
    fn failed_release_can_be_retried_without_losing_the_buffer() {
        let mut host = MockHost::new();
        host.automatic = Some(TransferResult::completed(4));
        let mut data = [0; 4];
        let mut transfer = data_transfer(&mut host, &mut data);
        host.complete(transfer.handle(), TransferResult::completed(4));
        assert_eq!(transfer.poll(&mut host), Ok(Some(TransferResult::completed(4))));
        host.release_error = true;
        assert_eq!(transfer.release(&mut host), Err(Error::Transfer));
        assert!(host.released.is_none());
        host.release_error = false;
        transfer.release(&mut host).unwrap();
        assert_eq!(transfer.into_buffer().unwrap(), &[0; 4]);
    }

    #[test]
    fn control_rejects_a_length_that_does_not_match_its_buffer() {
        let mut host = MockHost::new();
        let setup = SetupPacket {
            setup: crate::usb::Setup {
                request_type: 0x80,
                request: 6,
                value: 0x0100,
                index: 0,
            },
            length: 4,
        };
        let mut data = [0; 3];
        assert_eq!(
            Transfer::control(&mut host, DeviceHandle(1), setup, &mut data, 10)
                .err(),
            Some(Error::Buffer)
        );
    }
}
