//! Hardware-independent USB values shared by host and device code.
//!
//! Setup packets and device descriptors already have shared types in
//! `crate::usb`; this module extends them without duplicating those APIs.

pub use crate::usb::{DeviceDescriptor, Setup};
use crate::usb::Error;

pub const MAX_HUB_ROUTE_PORTS: usize = 5;

/// Existing device descriptors already provide the device identity fields.
pub type DeviceIdentity = DeviceDescriptor;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceId {
    pub vendor_id: u16,
    pub product_id: u16,
}

impl DeviceId {
    pub const fn new(vendor_id: u16, product_id: u16) -> Self {
        Self { vendor_id, product_id }
    }

    pub fn from_descriptor(descriptor: &DeviceDescriptor) -> Self {
        Self::new(descriptor.vendor, descriptor.product)
    }
}

/// A setup packet together with its separate USB data length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetupPacket {
    pub setup: Setup,
    pub length: u16,
}

impl SetupPacket {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != 8 {
            return Err(Error::Descriptor);
        }
        Ok(Self {
            setup: Setup {
                request_type: bytes[0],
                request: bytes[1],
                value: u16::from_le_bytes([bytes[2], bytes[3]]),
                index: u16::from_le_bytes([bytes[4], bytes[5]]),
            },
            length: u16::from_le_bytes([bytes[6], bytes[7]]),
        })
    }

    pub fn to_bytes(self) -> [u8; 8] {
        self.setup.bytes(self.length)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Speed {
    Low,
    Full,
    High,
    SuperSpeed,
    SuperSpeedPlus,
    Unsupported,
}

impl Speed {
    pub const fn valid_bulk_packet(self, packet_size: u16) -> bool {
        match self {
            Self::Full => matches!(packet_size, 8 | 16 | 32 | 64),
            Self::High => packet_size == 512,
            Self::SuperSpeed | Self::SuperSpeedPlus => packet_size == 1024,
            Self::Low | Self::Unsupported => false,
        }
    }
}

/// A bounded USB 2 hub route. Port zero is not a valid hub port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubRoute {
    ports: [u8; MAX_HUB_ROUTE_PORTS],
    len: usize,
}

impl HubRoute {
    pub const fn new() -> Self {
        Self { ports: [0; MAX_HUB_ROUTE_PORTS], len: 0 }
    }

    pub fn from_ports(ports: &[u8]) -> Result<Self, DescriptorError> {
        let mut route = Self::new();
        for &port in ports {
            route.push(port)?;
        }
        Ok(route)
    }

    pub fn push(&mut self, port: u8) -> Result<(), DescriptorError> {
        if port == 0 {
            return Err(DescriptorError::InvalidRoute);
        }
        if self.len == MAX_HUB_ROUTE_PORTS {
            return Err(DescriptorError::RouteTooLong);
        }
        self.ports[self.len] = port;
        self.len += 1;
        Ok(())
    }

    pub fn ports(&self) -> &[u8] {
        &self.ports[..self.len]
    }
}

impl Default for HubRoute {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InterfaceId {
    pub number: u8,
    pub alternate: u8,
}

impl InterfaceId {
    pub const fn new(number: u8, alternate: u8) -> Self {
        Self { number, alternate }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndpointDirection {
    Out,
    In,
}

impl EndpointDirection {
    pub fn from_address(address: u8) -> Result<Self, DescriptorError> {
        if address & 0x70 != 0 {
            return Err(DescriptorError::InvalidEndpoint);
        }
        Ok(if address & 0x80 != 0 { Self::In } else { Self::Out })
    }

    pub const fn bit(self) -> u8 {
        match self {
            Self::Out => 0,
            Self::In => 0x80,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferType {
    Control,
    Isochronous,
    Bulk,
    Interrupt,
}

impl TransferType {
    pub fn from_attributes(attributes: u8) -> Result<Self, DescriptorError> {
        let kind = attributes & 0x03;
        let reserved_valid = if kind == 1 {
            attributes & 0xc0 == 0
        } else {
            attributes & 0xfc == 0
        };
        if !reserved_valid {
            return Err(DescriptorError::Unsupported);
        }
        Ok(match kind {
            0 => Self::Control,
            1 => Self::Isochronous,
            2 => Self::Bulk,
            3 => Self::Interrupt,
            _ => return Err(DescriptorError::Unsupported),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub number: u8,
    pub direction: EndpointDirection,
    pub transfer_type: TransferType,
    pub max_packet_size: u16,
    pub interval: u8,
    /// USB 3 endpoint companion fields. They are absent for USB 2 endpoints.
    pub max_burst: Option<u8>,
    pub max_esit_payload: Option<u16>,
}

impl Endpoint {
    pub fn from_raw(
        address: u8,
        attributes: u8,
        raw_packet_size: u16,
        interval: u8,
    ) -> Result<Self, DescriptorError> {
        let direction = EndpointDirection::from_address(address)?;
        let number = address & 0x0f;
        let transfer_type = TransferType::from_attributes(attributes)?;
        if number == 0 || matches!(transfer_type, TransferType::Control) {
            return Err(DescriptorError::InvalidEndpoint);
        }
        // High-bandwidth isochronous multipliers are outside this basic model.
        if raw_packet_size & 0xf800 != 0 {
            return Err(DescriptorError::InvalidEndpoint);
        }
        let max_packet_size = raw_packet_size & 0x07ff;
        if max_packet_size == 0 || max_packet_size > 1024 {
            return Err(DescriptorError::InvalidEndpoint);
        }
        Ok(Self {
            number,
            direction,
            transfer_type,
            max_packet_size,
            interval,
            max_burst: None,
            max_esit_payload: None,
        })
    }

    pub const fn address(self) -> u8 {
        self.number | self.direction.bit()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescriptorError {
    Descriptor,
    Unsupported,
    InvalidEndpoint,
    InvalidRoute,
    RouteTooLong,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferStatus {
    Completed,
    Short,
    Stalled,
    TimedOut,
    Disconnected,
    Cancelled,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferResult {
    pub transferred: usize,
    pub status: TransferStatus,
}

impl TransferResult {
    pub const fn completed(transferred: usize) -> Self {
        Self { transferred, status: TransferStatus::Completed }
    }

    pub const fn short(transferred: usize) -> Self {
        Self { transferred, status: TransferStatus::Short }
    }

    pub fn failure(error: Error) -> Self {
        let status = match error {
            Error::Timeout => TransferStatus::TimedOut,
            Error::Disconnected => TransferStatus::Disconnected,
            Error::Stall => TransferStatus::Stalled,
            _ => TransferStatus::Error,
        };
        Self { transferred: 0, status }
    }

    pub const fn is_success(self) -> bool {
        matches!(self.status, TransferStatus::Completed | TransferStatus::Short)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisconnectReason {
    Removed,
    Reset,
    Fault,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceState {
    Connected,
    Disconnected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceStatus {
    pub state: DeviceState,
    pub disconnect_reason: Option<DisconnectReason>,
}

impl DeviceStatus {
    pub const fn connected() -> Self {
        Self { state: DeviceState::Connected, disconnect_reason: None }
    }

    pub const fn disconnected(reason: DisconnectReason) -> Self {
        Self { state: DeviceState::Disconnected, disconnect_reason: Some(reason) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_bounded_and_reject_invalid_ports() {
        let route = HubRoute::from_ports(&[1, 2, 3]).unwrap();
        assert_eq!(route.ports(), &[1, 2, 3]);
        assert_eq!(HubRoute::from_ports(&[0]), Err(DescriptorError::InvalidRoute));
        assert_eq!(
            HubRoute::from_ports(&[1, 1, 1, 1, 1, 1]),
            Err(DescriptorError::RouteTooLong)
        );
    }

    #[test]
    fn endpoint_fields_are_validated_without_truncation() {
        let endpoint = Endpoint::from_raw(0x81, 2, 512, 0).unwrap();
        assert_eq!(endpoint.number, 1);
        assert_eq!(endpoint.direction, EndpointDirection::In);
        assert_eq!(endpoint.transfer_type, TransferType::Bulk);
        assert_eq!(endpoint.address(), 0x81);
        assert!(Speed::High.valid_bulk_packet(endpoint.max_packet_size));
        assert!(!Speed::Full.valid_bulk_packet(endpoint.max_packet_size));

        assert_eq!(
            Endpoint::from_raw(0xf1, 2, 64, 0),
            Err(DescriptorError::InvalidEndpoint)
        );
        assert_eq!(
            Endpoint::from_raw(0x81, 4, 64, 1),
            Err(DescriptorError::Unsupported)
        );
        assert_eq!(
            Endpoint::from_raw(0x81, 2, 0x0800, 0),
            Err(DescriptorError::InvalidEndpoint)
        );
    }

    #[test]
    fn setup_packets_round_trip_all_eight_bytes() {
        let packet = SetupPacket {
            setup: Setup {
                request_type: 0xa1,
                request: 9,
                value: 0x1234,
                index: 2,
            },
            length: 0x0102,
        };
        let bytes = packet.to_bytes();
        assert_eq!(bytes, [0xa1, 9, 0x34, 0x12, 2, 0, 2, 1]);
        assert_eq!(SetupPacket::from_bytes(&bytes), Ok(packet));
        assert_eq!(SetupPacket::from_bytes(&bytes[..7]), Err(Error::Descriptor));
    }

    #[test]
    fn transfer_and_disconnect_states_are_explicit() {
        assert!(TransferResult::completed(8).is_success());
        assert!(TransferResult::short(4).is_success());
        assert_eq!(
            TransferResult::failure(Error::Timeout).status,
            TransferStatus::TimedOut
        );
        assert_eq!(
            DeviceStatus::disconnected(DisconnectReason::Removed).state,
            DeviceState::Disconnected
        );
    }
}
