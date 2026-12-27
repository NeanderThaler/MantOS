//! Wrappers for the versioned access of a module to its USB device. Which
//! device that is, `/MantOS/conf/devices.yml` says.

pub use crate::usb_abi::*;
use crate::target::{pointer, signed_result, syscall1};
use crate::SYS_USB;

fn call(request: &UsbRequest) -> Result<usize, i64> {
    let result = signed_result(syscall1(SYS_USB, pointer(request)));
    usize::try_from(result).map_err(|_| result)
}

/// The device of the module.
pub struct Device {
    handle: u32,
    pub info: UsbInfo,
}

impl Device {
    pub fn open() -> Result<Self, i64> {
        let mut info = UsbInfo::default();
        let mut request = UsbRequest {
            version: USB_VERSION,
            operation: USB_OPEN,
            ..UsbRequest::default()
        };
        request.buffer = &mut info as *mut UsbInfo as u64;
        request.length = size_of::<UsbInfo>() as u64;
        let handle = call(&request)?;
        Ok(Self { handle: handle as u32, info })
    }

    fn request(&self, operation: u32) -> UsbRequest {
        UsbRequest {
            version: USB_VERSION,
            operation,
            handle: self.handle,
            ..UsbRequest::default()
        }
    }

    /// The bulk endpoint of one direction.
    pub fn endpoint(&self, input: bool) -> Option<u8> {
        self.info.endpoints[..usize::from(self.info.endpoint_count).min(USB_ENDPOINTS)]
            .iter()
            .map(|endpoint| endpoint.address)
            .find(|address| (address & 0x80 != 0) == input)
    }

    /// A control transfer to the device: at most [`USB_TRANSFER_BYTES`].
    pub fn control_out(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, i64> {
        let mut record = self.request(USB_CONTROL);
        record.setup = setup(request_type & 0x7f, request, value, index, data.len())?;
        record.buffer = data.as_ptr() as u64;
        record.length = data.len() as u64;
        call(&record)
    }

    pub fn control_in(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, i64> {
        let mut record = self.request(USB_CONTROL);
        record.setup = setup(request_type | 0x80, request, value, index, data.len())?;
        record.buffer = data.as_mut_ptr() as u64;
        record.length = data.len() as u64;
        call(&record)
    }

    /// One bulk transfer to the device; returns when it is done.
    pub fn send(&self, endpoint: u8, data: &[u8]) -> Result<usize, i64> {
        let mut record = self.request(USB_SEND);
        record.endpoint = u32::from(endpoint);
        record.buffer = data.as_ptr() as u64;
        record.length = data.len() as u64;
        call(&record)
    }

    /// Lets the kernel wait for what the device sends at this endpoint.
    pub fn listen(&self, endpoint: u8) -> Result<(), i64> {
        let mut record = self.request(USB_LISTEN);
        record.endpoint = u32::from(endpoint);
        call(&record).map(|_| ())
    }

    /// The oldest transfer which has arrived, or 0 bytes. Never waits; arrival
    /// wakes [`crate::wait_event_kind`] as an "other" event.
    pub fn receive(
        &self,
        endpoint: u8,
        data: &mut [u8; USB_TRANSFER_BYTES],
    ) -> Result<usize, i64> {
        let mut record = self.request(USB_RECEIVE);
        record.endpoint = u32::from(endpoint);
        record.buffer = data.as_mut_ptr() as u64;
        record.length = data.len() as u64;
        call(&record)
    }

    /// Resets the port and configures the device again. Listening ends.
    pub fn reset(&self) -> Result<(), i64> {
        call(&self.request(USB_RESET)).map(|_| ())
    }

    pub fn close(self) -> Result<(), i64> {
        call(&self.request(USB_CLOSE)).map(|_| ())
    }
}

fn setup(
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: usize,
) -> Result<[u8; 8], i64> {
    let length = u16::try_from(length).map_err(|_| USB_INVALID)?;
    let ([v0, v1], [i0, i1], [l0, l1]) =
        (value.to_le_bytes(), index.to_le_bytes(), length.to_le_bytes());
    Ok([request_type, request, v0, v1, i0, i1, l0, l1])
}
