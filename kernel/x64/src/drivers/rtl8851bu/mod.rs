pub mod control;
pub mod descriptor;
pub mod firmware;
pub mod matching;

pub use control::{Setup, Transport, REQUEST_TYPE_READ, REQUEST_TYPE_WRITE, VENDOR_REQUEST};
pub use descriptor::{
    parse_configuration, DescriptorError, Direction, Endpoint, WlanConfig, MAX_BULK_IN,
    MAX_BULK_OUT, MAX_ENDPOINTS,
};
pub use firmware::{candidates, select_firmware, FirmwareCandidate, FIRMWARE_CANDIDATES};
pub use matching::{
    matches_device, matches_vendor_device, DeviceId, UPSTREAM_IDS, VENDOR_INTERFACE_CLASS,
    VENDOR_INTERFACE_PROTOCOL, VENDOR_INTERFACE_SUBCLASS,
};
