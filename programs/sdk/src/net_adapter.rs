//! Copy-based access to the one network adapter which a module may use.

pub use crate::net_adapter_abi::*;
use crate::target::{pointer, signed_result, syscall1};
use crate::SYS_NET_ADAPTER;

fn call(request: &NetAdapterRequest) -> Result<i64, i64> {
    let result = signed_result(syscall1(SYS_NET_ADAPTER, pointer(request)));
    (result >= 0).then_some(result).ok_or(result)
}

/// An attached module adapter. Dropping it detaches the adapter.
pub struct Adapter {
    attached: bool,
}

impl Adapter {
    /// Attaches a unicast MAC address. The module must be named by devices.yml.
    pub fn attach(mac: [u8; 6]) -> Result<Self, i64> {
        if !valid_mac(mac) {
            return Err(NET_ADAPTER_INVALID);
        }
        let request = NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation: NET_ADAPTER_ATTACH,
            mac,
            ..NetAdapterRequest::default()
        };
        call(&request)?;
        Ok(Self { attached: true })
    }

    fn request(&self, operation: u32) -> NetAdapterRequest {
        NetAdapterRequest {
            version: NET_ADAPTER_VERSION,
            operation,
            ..NetAdapterRequest::default()
        }
    }

    /// Changes the link state without changing the attached MAC address.
    pub fn set_link(&self, up: bool) -> Result<(), i64> {
        let request = NetAdapterRequest {
            link: if up { NET_ADAPTER_UP } else { NET_ADAPTER_DOWN },
            ..self.request(NET_ADAPTER_LINK)
        };
        call(&request).map(|_| ())
    }

    /// Delivers a batch encoded as `u16 length, frame` records.
    pub fn deliver(&self, batch: &[u8]) -> Result<usize, i64> {
        if batch.is_empty() || batch.len() > NET_ADAPTER_MAX_BATCH || batch_frames(batch).is_none()
        {
            return Err(NET_ADAPTER_INVALID);
        }
        let request = NetAdapterRequest {
            buffer: batch.as_ptr() as u64,
            length: batch.len() as u64,
            ..self.request(NET_ADAPTER_DELIVER)
        };
        let count = call(&request)?;
        let count = usize::try_from(count).map_err(|_| NET_ADAPTER_INVALID)?;
        (count <= NET_ADAPTER_MAX_FRAMES)
            .then_some(count)
            .ok_or(NET_ADAPTER_INVALID)
    }

    /// Takes at most eight frames into `buffer` in the same batch encoding.
    /// The return value is the frame count; zero means no frame is queued.
    pub fn take(&self, buffer: &mut [u8]) -> Result<usize, i64> {
        if buffer.is_empty() || buffer.len() > NET_ADAPTER_MAX_BATCH {
            return Err(NET_ADAPTER_INVALID);
        }
        let request = NetAdapterRequest {
            buffer: buffer.as_mut_ptr() as u64,
            length: buffer.len() as u64,
            ..self.request(NET_ADAPTER_TAKE)
        };
        let count = call(&request)?;
        let count = usize::try_from(count).map_err(|_| NET_ADAPTER_INVALID)?;
        (count <= NET_ADAPTER_MAX_FRAMES)
            .then_some(count)
            .ok_or(NET_ADAPTER_INVALID)
    }

    /// Detaches explicitly. Dropping an attached value also does this.
    pub fn detach(mut self) -> Result<(), i64> {
        let result = call(&self.request(NET_ADAPTER_DETACH));
        if result.is_ok() {
            self.attached = false;
        }
        result.map(|_| ())
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        if self.attached {
            let _ = call(&self.request(NET_ADAPTER_DETACH));
            self.attached = false;
        }
    }
}
