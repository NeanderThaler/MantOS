use super::matching::{
    VENDOR_INTERFACE_CLASS, VENDOR_INTERFACE_PROTOCOL, VENDOR_INTERFACE_SUBCLASS,
};

pub const MAX_ENDPOINTS: usize = 9;
pub const MAX_BULK_IN: usize = 2;
pub const MAX_BULK_OUT: usize = 7;

const DESCRIPTOR_CONFIGURATION: u8 = 2;
const DESCRIPTOR_INTERFACE: u8 = 4;
const DESCRIPTOR_ENDPOINT: u8 = 5;
const DESCRIPTOR_SS_COMPANION: u8 = 0x30;
const TRANSFER_BULK: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Out,
    In,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub number: u8,
    pub direction: Direction,
    pub packet_size: u16,
    pub interval: u8,
    pub max_burst: Option<u8>,
}

impl Endpoint {
    pub fn address(&self) -> u8 {
        self.number
            | match self.direction {
                Direction::Out => 0,
                Direction::In => 0x80,
            }
    }
}

const EMPTY_ENDPOINT: Endpoint = Endpoint {
    number: 0,
    direction: Direction::Out,
    packet_size: 0,
    interval: 0,
    max_burst: None,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WlanConfig {
    interface_number: u8,
    endpoint_count: usize,
    bulk_in: [Endpoint; MAX_BULK_IN],
    bulk_in_len: usize,
    bulk_out: [Endpoint; MAX_BULK_OUT],
    bulk_out_len: usize,
}

impl WlanConfig {
    fn new(interface_number: u8) -> Self {
        Self {
            interface_number,
            endpoint_count: 0,
            bulk_in: [EMPTY_ENDPOINT; MAX_BULK_IN],
            bulk_in_len: 0,
            bulk_out: [EMPTY_ENDPOINT; MAX_BULK_OUT],
            bulk_out_len: 0,
        }
    }

    pub fn interface_number(&self) -> u8 {
        self.interface_number
    }

    /// Number of endpoint descriptors in the selected alternate setting,
    /// including non-bulk endpoints.
    pub fn endpoint_count(&self) -> usize {
        self.endpoint_count
    }

    pub fn bulk_in(&self) -> &[Endpoint] {
        &self.bulk_in[..self.bulk_in_len]
    }

    pub fn bulk_out(&self) -> &[Endpoint] {
        &self.bulk_out[..self.bulk_out_len]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescriptorError {
    MalformedLength,
    MalformedDescriptor,
    NoWlanInterface,
    TooManyEndpoints,
    TooManyBulkIn,
    TooManyBulkOut,
    DuplicateContext,
    ZeroPacketSize,
    EndpointCountMismatch,
    MissingBulkIn,
    MissingBulkOut,
}

#[derive(Clone, Copy)]
struct CompanionTarget {
    direction: Direction,
    index: usize,
}

struct Parser {
    selected: Option<WlanConfig>,
    active: bool,
    have_interface: bool,
    declared_endpoints: usize,
    actual_endpoints: usize,
    contexts: u32,
    companion_allowed: bool,
    companion_target: Option<CompanionTarget>,
}

impl Parser {
    fn new() -> Self {
        Self {
            selected: None,
            active: false,
            have_interface: false,
            declared_endpoints: 0,
            actual_endpoints: 0,
            contexts: 0,
            companion_allowed: false,
            companion_target: None,
        }
    }

    fn finish_active(&mut self) -> Result<(), DescriptorError> {
        if !self.active {
            return Ok(());
        }
        if self.actual_endpoints != self.declared_endpoints {
            return Err(DescriptorError::EndpointCountMismatch);
        }
        let (bulk_in_count, bulk_out_count) = match self.selected.as_ref() {
            Some(config) => (config.bulk_in_len, config.bulk_out_len),
            None => return Err(DescriptorError::NoWlanInterface),
        };
        if bulk_in_count == 0 {
            return Err(DescriptorError::MissingBulkIn);
        }
        if bulk_out_count == 0 {
            return Err(DescriptorError::MissingBulkOut);
        }
        self.active = false;
        self.companion_allowed = false;
        self.companion_target = None;
        Ok(())
    }

    fn interface(&mut self, descriptor: &[u8]) -> Result<(), DescriptorError> {
        self.finish_active()?;
        self.have_interface = true;
        self.companion_allowed = false;
        self.companion_target = None;

        let alternate = descriptor[3];
        let is_vendor = descriptor[5] == VENDOR_INTERFACE_CLASS
            && descriptor[6] == VENDOR_INTERFACE_SUBCLASS
            && descriptor[7] == VENDOR_INTERFACE_PROTOCOL;
        if is_vendor && alternate == 0 && self.selected.is_none() {
            let count = descriptor[4] as usize;
            if count > MAX_ENDPOINTS {
                return Err(DescriptorError::TooManyEndpoints);
            }
            self.selected = Some(WlanConfig::new(descriptor[2]));
            self.active = true;
            self.declared_endpoints = count;
            self.actual_endpoints = 0;
            self.contexts = 0;
        } else {
            self.active = false;
        }
        Ok(())
    }

    fn endpoint(&mut self, descriptor: &[u8]) -> Result<(), DescriptorError> {
        if !self.have_interface {
            return Err(DescriptorError::MalformedDescriptor);
        }
        self.companion_allowed = true;
        self.companion_target = None;
        if !self.active {
            return Ok(());
        }
        if self.actual_endpoints >= MAX_ENDPOINTS {
            return Err(DescriptorError::TooManyEndpoints);
        }

        let address = descriptor[2];
        let number = address & 0x0f;
        if number == 0 {
            return Err(DescriptorError::MalformedDescriptor);
        }
        let direction = if address & 0x80 != 0 {
            Direction::In
        } else {
            Direction::Out
        };
        // xHCI endpoint contexts are distinct for IN and OUT, even when the
        // endpoint numbers are equal.
        let context = number as u32
            + match direction {
                Direction::Out => 0,
                Direction::In => 16,
            };
        let context_mask = 1u32 << context;
        if self.contexts & context_mask != 0 {
            return Err(DescriptorError::DuplicateContext);
        }
        self.contexts |= context_mask;

        let packet_size = u16::from_le_bytes([descriptor[4], descriptor[5]]) & 0x07ff;
        if packet_size == 0 {
            return Err(DescriptorError::ZeroPacketSize);
        }
        self.actual_endpoints += 1;
        if self.actual_endpoints > self.declared_endpoints {
            return Err(DescriptorError::EndpointCountMismatch);
        }
        self.selected.as_mut().unwrap().endpoint_count = self.actual_endpoints;

        if descriptor[3] & 0x03 == TRANSFER_BULK {
            let endpoint = Endpoint {
                number,
                direction,
                packet_size,
                interval: descriptor[6],
                max_burst: None,
            };
            let config = self.selected.as_mut().unwrap();
            let target = match direction {
                Direction::In => {
                    if config.bulk_in_len >= MAX_BULK_IN {
                        return Err(DescriptorError::TooManyBulkIn);
                    }
                    let index = config.bulk_in_len;
                    config.bulk_in[index] = endpoint;
                    config.bulk_in_len += 1;
                    CompanionTarget { direction, index }
                }
                Direction::Out => {
                    if config.bulk_out_len >= MAX_BULK_OUT {
                        return Err(DescriptorError::TooManyBulkOut);
                    }
                    let index = config.bulk_out_len;
                    config.bulk_out[index] = endpoint;
                    config.bulk_out_len += 1;
                    CompanionTarget { direction, index }
                }
            };
            self.companion_target = Some(target);
        }
        Ok(())
    }

    fn companion(&mut self, descriptor: &[u8]) -> Result<(), DescriptorError> {
        if !self.have_interface || !self.companion_allowed {
            return Err(DescriptorError::MalformedDescriptor);
        }
        self.companion_allowed = false;
        if !self.active {
            return Ok(());
        }
        if let Some(target) = self.companion_target {
            let config = self.selected.as_mut().unwrap();
            let endpoint = match target.direction {
                Direction::In => &mut config.bulk_in[target.index],
                Direction::Out => &mut config.bulk_out[target.index],
            };
            endpoint.max_burst = Some(descriptor[2]);
        }
        Ok(())
    }

    fn other_descriptor(&mut self) {
        self.companion_allowed = false;
        self.companion_target = None;
    }
}

pub fn parse_configuration(bytes: &[u8]) -> Result<WlanConfig, DescriptorError> {
    if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != DESCRIPTOR_CONFIGURATION {
        return Err(DescriptorError::MalformedLength);
    }
    let total_length = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
    if total_length != bytes.len() {
        return Err(DescriptorError::MalformedLength);
    }

    let mut parser = Parser::new();
    let mut offset = 9;
    while offset < bytes.len() {
        if bytes.len() - offset < 2 {
            return Err(DescriptorError::MalformedLength);
        }
        let length = bytes[offset] as usize;
        if length < 2 || length > bytes.len() - offset {
            return Err(DescriptorError::MalformedLength);
        }
        let descriptor_type = bytes[offset + 1];
        let descriptor = &bytes[offset..offset + length];
        match descriptor_type {
            DESCRIPTOR_INTERFACE => {
                if length != 9 {
                    return Err(DescriptorError::MalformedLength);
                }
                parser.interface(descriptor)?;
            }
            DESCRIPTOR_ENDPOINT => {
                if length < 7 {
                    return Err(DescriptorError::MalformedLength);
                }
                parser.endpoint(descriptor)?;
            }
            DESCRIPTOR_SS_COMPANION => {
                if length < 6 {
                    return Err(DescriptorError::MalformedLength);
                }
                parser.companion(descriptor)?;
            }
            _ => parser.other_descriptor(),
        }
        offset += length;
    }

    parser.finish_active()?;
    match parser.selected {
        Some(config) => Ok(config),
        None => Err(DescriptorError::NoWlanInterface),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn interface(
        number: u8,
        alternate: u8,
        count: u8,
        class: u8,
        subclass: u8,
        protocol: u8,
    ) -> [u8; 9] {
        [
            9,
            DESCRIPTOR_INTERFACE,
            number,
            alternate,
            count,
            class,
            subclass,
            protocol,
            0,
        ]
    }

    fn vendor_interface(number: u8, alternate: u8, count: u8) -> [u8; 9] {
        interface(number, alternate, count, 0xff, 0xff, 0xff)
    }

    fn endpoint(address: u8, attributes: u8, packet_size: u16, interval: u8) -> [u8; 7] {
        let packet_size = packet_size.to_le_bytes();
        [
            7,
            DESCRIPTOR_ENDPOINT,
            address,
            attributes,
            packet_size[0],
            packet_size[1],
            interval,
        ]
    }

    fn bulk(address: u8, packet_size: u16) -> [u8; 7] {
        endpoint(address, TRANSFER_BULK, packet_size, 0)
    }

    fn companion(max_burst: u8) -> [u8; 6] {
        [6, DESCRIPTOR_SS_COMPANION, max_burst, 0, 0, 0]
    }

    fn configuration(body: &[u8]) -> Vec<u8> {
        let mut bytes = std::vec![9, DESCRIPTOR_CONFIGURATION, 0, 0, 1, 1, 0, 0x80, 50];
        let total = (body.len() + 9) as u16;
        bytes[2] = total as u8;
        bytes[3] = (total >> 8) as u8;
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn selects_vendor_alternate_zero_in_composite_configuration() {
        let mut body = Vec::new();
        body.extend_from_slice(&interface(0, 0, 1, 0x08, 0x06, 0x50));
        body.extend_from_slice(&bulk(0x81, 64));
        body.extend_from_slice(&vendor_interface(1, 1, 1));
        body.extend_from_slice(&bulk(0x82, 64));
        body.extend_from_slice(&vendor_interface(2, 0, 2));
        body.extend_from_slice(&bulk(0x81, 512));
        body.extend_from_slice(&companion(4));
        body.extend_from_slice(&bulk(0x02, 512));

        let config = parse_configuration(&configuration(&body)).unwrap();
        assert_eq!(config.interface_number(), 2);
        assert_eq!(config.endpoint_count(), 2);
        assert_eq!(config.bulk_in().len(), 1);
        assert_eq!(config.bulk_out().len(), 1);
        assert_eq!(config.bulk_in()[0].number, 1);
        assert_eq!(config.bulk_in()[0].direction, Direction::In);
        assert_eq!(config.bulk_in()[0].packet_size, 512);
        assert_eq!(config.bulk_in()[0].max_burst, Some(4));
        assert_eq!(config.bulk_out()[0].number, 2);
        assert_eq!(config.bulk_out()[0].direction, Direction::Out);
        assert_eq!(config.bulk_out()[0].address(), 0x02);
    }

    #[test]
    fn ignores_extra_bytes_in_other_interface_endpoint_descriptors() {
        let mut body = Vec::new();
        body.extend_from_slice(&interface(0, 0, 1, 0x08, 0x06, 0x50));
        let mut endpoint = bulk(0x81, 64).to_vec();
        endpoint[0] = 8;
        endpoint.push(0);
        body.extend_from_slice(&endpoint);
        body.extend_from_slice(&vendor_interface(1, 0, 2));
        body.extend_from_slice(&bulk(0x81, 512));
        body.extend_from_slice(&bulk(0x02, 512));
        let config = parse_configuration(&configuration(&body)).unwrap();
        assert_eq!(config.interface_number(), 1);
        assert_eq!(config.bulk_in().len(), 1);
        assert_eq!(config.bulk_out().len(), 1);
    }

    #[test]
    fn allows_same_endpoint_number_in_both_directions() {
        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&bulk(0x81, 512));
        body.extend_from_slice(&bulk(0x01, 512));
        let config = parse_configuration(&configuration(&body)).unwrap();
        assert_eq!(config.bulk_in()[0].number, config.bulk_out()[0].number);
    }

    #[test]
    fn rejects_malformed_lengths() {
        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&bulk(0x81, 512));
        body.extend_from_slice(&[1, DESCRIPTOR_ENDPOINT]);
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::MalformedLength),
        );

        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&[6, DESCRIPTOR_ENDPOINT, 0x81, 2, 0, 2]);
        body.extend_from_slice(&bulk(0x02, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::MalformedLength),
        );

        let body = vendor_interface(0, 0, 0);
        let mut bytes = configuration(&body);
        bytes[3] += 1;
        assert_eq!(
            parse_configuration(&bytes),
            Err(DescriptorError::MalformedLength),
        );
    }

    #[test]
    fn rejects_zero_packet_size_and_duplicate_context() {
        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&bulk(0x81, 0));
        body.extend_from_slice(&bulk(0x02, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::ZeroPacketSize),
        );

        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&bulk(0x81, 512));
        body.extend_from_slice(&bulk(0x81, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::DuplicateContext),
        );
    }

    #[test]
    fn enforces_endpoint_and_direction_limits() {
        let body = vendor_interface(0, 0, 10);
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::TooManyEndpoints),
        );

        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 3));
        for address in [0x81, 0x82, 0x83] {
            body.extend_from_slice(&bulk(address, 512));
        }
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::TooManyBulkIn),
        );

        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 9));
        for number in 1..=8 {
            body.extend_from_slice(&bulk(number, 512));
        }
        body.extend_from_slice(&bulk(0x81, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::TooManyBulkOut),
        );
    }

    #[test]
    fn rejects_missing_directions_and_endpoint_count_mismatch() {
        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 1));
        body.extend_from_slice(&bulk(0x81, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::MissingBulkOut),
        );

        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 1));
        body.extend_from_slice(&bulk(0x01, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::MissingBulkIn),
        );

        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&bulk(0x81, 512));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::EndpointCountMismatch),
        );
    }

    #[test]
    fn rejects_unexpected_companion_descriptor() {
        let mut body = Vec::new();
        body.extend_from_slice(&vendor_interface(0, 0, 2));
        body.extend_from_slice(&companion(1));
        assert_eq!(
            parse_configuration(&configuration(&body)),
            Err(DescriptorError::MalformedDescriptor),
        );
    }
}
