//! The versioned call which gives a module access to one USB device.
//!
//! The kernel owns the controller, its rings and its buffers. A module names
//! memory of its own, from which the kernel copies and into which it copies.

pub const USB_VERSION: u32 = 1;
pub const USB_OPEN: u32 = 1;
pub const USB_CONTROL: u32 = 2;
pub const USB_SEND: u32 = 3;
pub const USB_LISTEN: u32 = 4;
pub const USB_RECEIVE: u32 = 5;
pub const USB_RESET: u32 = 6;
pub const USB_CLOSE: u32 = 7;

/// The most bytes of one transfer.
pub const USB_TRANSFER_BYTES: usize = 4096;
/// The most bulk endpoints of a device.
pub const USB_ENDPOINTS: usize = 16;

/// The request is not one the kernel understands or allows.
pub const USB_INVALID: i64 = -1;
/// The caller is not the process of the module to which the device belongs.
pub const USB_NOT_YOURS: i64 = -2;
/// There is no such device.
pub const USB_NO_DEVICE: i64 = -3;
/// Another process or another transfer uses it.
pub const USB_BUSY: i64 = -4;
/// The device was unplugged or reset since it was opened.
pub const USB_GONE: i64 = -5;
pub const USB_TIMEOUT: i64 = -6;
/// The transfer failed.
pub const USB_FAILED: i64 = -7;
/// The device refused the request.
pub const USB_STALL: i64 = -8;
/// This system has no such access.
pub const USB_UNAVAILABLE: i64 = -9;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UsbRequest {
    pub version: u32,
    pub operation: u32,
    /// What [`USB_OPEN`] returned.
    pub handle: u32,
    /// The address of an endpoint as in its descriptor, for bulk transfers.
    pub endpoint: u32,
    /// The setup packet of a control transfer.
    pub setup: [u8; 8],
    /// Memory of the caller.
    pub buffer: u64,
    pub length: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UsbEndpoint {
    /// The number, with bit 7 for input.
    pub address: u8,
    pub reserved: u8,
    pub packet: u16,
}

/// What [`USB_OPEN`] writes into the buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UsbInfo {
    pub vendor: u16,
    pub product: u16,
    /// 1 full, 2 low, 3 high, 4 or more SuperSpeed.
    pub speed: u8,
    pub endpoint_count: u8,
    pub reserved: [u8; 2],
    pub endpoints: [UsbEndpoint; USB_ENDPOINTS],
}

/// Whether a module may send this setup packet. The kernel has set up the
/// address, the configuration, the interface and the endpoints, and must stay
/// the only one to change them. Requests to hubs go to the recipient "other".
pub fn usb_request_allowed(setup: [u8; 8]) -> bool {
    let (request_type, request) = (setup[0], setup[1]);
    let (kind, recipient) = (request_type >> 5 & 3, request_type & 0x1f);
    if kind == 3 || recipient > 2 {
        return false;
    }
    if kind != 0 {
        return true;
    }
    match request {
        // SET_ADDRESS, SET_DESCRIPTOR, SET_CONFIGURATION and SET_INTERFACE.
        5 | 7 | 9 | 11 => false,
        // CLEAR_FEATURE and SET_FEATURE of an endpoint: the controller keeps
        // its own state of a halt.
        1 | 3 => recipient != 2,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(request_type: u8, request: u8) -> [u8; 8] {
        [request_type, request, 0, 0, 0, 0, 0, 0]
    }

    #[test]
    fn what_the_kernel_has_set_up_cannot_be_changed() {
        for request in [5, 7, 9, 11] {
            assert!(!usb_request_allowed(setup(0x00, request)));
            assert!(!usb_request_allowed(setup(0x01, request)));
        }
        assert!(!usb_request_allowed(setup(0x02, 1)));
        assert!(!usb_request_allowed(setup(0x02, 3)));
        assert!(usb_request_allowed(setup(0x00, 3)));
    }

    #[test]
    fn hubs_and_reserved_requests_are_refused() {
        for request_type in [0x23, 0xa3, 0x43, 0x60, 0x04, 0x1f] {
            assert!(!usb_request_allowed(setup(request_type, 0)), "{request_type:#x}");
        }
    }

    #[test]
    fn descriptors_and_requests_of_classes_and_vendors_are_allowed() {
        assert!(usb_request_allowed(setup(0x80, 6)));
        assert!(usb_request_allowed(setup(0x82, 0)));
        assert!(usb_request_allowed(setup(0x21, 9)));
        assert!(usb_request_allowed(setup(0xc0, 5)));
        assert!(usb_request_allowed(setup(0x40, 9)));
    }
}
