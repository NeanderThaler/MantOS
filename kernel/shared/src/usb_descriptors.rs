//! Bounded, allocation-free USB configuration descriptor parsing.

use crate::usb::Error;
use crate::usb_model::{DescriptorError, Endpoint, EndpointDirection, InterfaceId};
#[cfg(test)]
use crate::usb_model::TransferType;

pub const MAX_INTERFACE_SETTINGS: usize = 8;
pub const MAX_ENDPOINTS_PER_SETTING: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InterfaceSetting {
    pub id: InterfaceId,
    pub declared_endpoint_count: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    endpoints: [Option<Endpoint>; MAX_ENDPOINTS_PER_SETTING],
    endpoints_len: usize,
}

impl InterfaceSetting {
    fn new(descriptor: &[u8]) -> Self {
        Self {
            id: InterfaceId::new(descriptor[2], descriptor[3]),
            declared_endpoint_count: descriptor[4],
            class: descriptor[5],
            subclass: descriptor[6],
            protocol: descriptor[7],
            endpoints: [const { None }; MAX_ENDPOINTS_PER_SETTING],
            endpoints_len: 0,
        }
    }

    pub fn endpoints(&self) -> impl Iterator<Item = &Endpoint> {
        self.endpoints.iter().flatten()
    }

    pub fn get_endpoint(
        &self,
        number: u8,
        direction: EndpointDirection,
    ) -> Option<&Endpoint> {
        self.endpoints
            .iter()
            .flatten()
            .find(|endpoint| {
                endpoint.number == number && endpoint.direction == direction
            })
    }

    fn push(&mut self, endpoint: Endpoint) -> Result<(), Error> {
        if self.endpoints_len == MAX_ENDPOINTS_PER_SETTING {
            return Err(Error::Unsupported);
        }
        self.endpoints[self.endpoints_len] = Some(endpoint);
        self.endpoints_len += 1;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Configuration {
    pub configuration: u8,
    pub interface_count: u8,
    pub attributes: u8,
    pub max_power: u8,
    settings: [Option<InterfaceSetting>; MAX_INTERFACE_SETTINGS],
    settings_len: usize,
}

impl Configuration {
    fn from_header(descriptor: &[u8]) -> Self {
        Self {
            configuration: descriptor[5],
            interface_count: descriptor[4],
            attributes: descriptor[7],
            max_power: descriptor[8],
            settings: [const { None }; MAX_INTERFACE_SETTINGS],
            settings_len: 0,
        }
    }

    pub fn settings(&self) -> impl Iterator<Item = &InterfaceSetting> {
        self.settings.iter().flatten()
    }

    pub fn get(&self, interface: u8, alternate: u8) -> Option<&InterfaceSetting> {
        self.settings.iter().flatten().find(|setting| {
            setting.id.number == interface && setting.id.alternate == alternate
        })
    }

    fn push(&mut self, setting: InterfaceSetting) -> Result<usize, Error> {
        if self.settings_len == MAX_INTERFACE_SETTINGS {
            return Err(Error::Unsupported);
        }
        let index = self.settings_len;
        self.settings[index] = Some(setting);
        self.settings_len += 1;
        Ok(index)
    }
}

pub fn parse_configuration(bytes: &[u8]) -> Result<Configuration, Error> {
    if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != 2 {
        return Err(Error::Descriptor);
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() {
        return Err(Error::Descriptor);
    }
    let header = &bytes[..9];
    if header[4] == 0
        || header[5] == 0
        || usize::from(header[4]) > MAX_INTERFACE_SETTINGS
        || header[7] & 0x1f != 0
        || header[7] & 0x80 == 0
    {
        return Err(Error::Unsupported);
    }
    let mut configuration = Configuration::from_header(header);
    let mut current: Option<usize> = None;
    let mut interface_count = 0;
    let mut companion_endpoint: Option<usize> = None;

    for descriptor in crate::usb::Descriptors::new(&bytes[9..total]) {
        let descriptor = descriptor?;
        match descriptor[1] {
            4 => {
                if descriptor.len() != 9 || usize::from(descriptor[4]) > MAX_ENDPOINTS_PER_SETTING {
                    return Err(Error::Descriptor);
                }
                let number = descriptor[2];
                let alternate = descriptor[3];
                let existing = configuration.settings[..configuration.settings_len]
                    .iter()
                    .flatten()
                    .any(|setting| setting.id.number == number && setting.id.alternate == alternate);
                if existing {
                    return Err(Error::Descriptor);
                }
                let previous = configuration.settings[..configuration.settings_len]
                    .iter()
                    .flatten()
                    .filter(|setting| setting.id.number == number)
                    .map(|setting| setting.id.alternate)
                    .max();
                match previous {
                    None if alternate != 0 => return Err(Error::Descriptor),
                    None => {
                        if interface_count == MAX_INTERFACE_SETTINGS {
                            return Err(Error::Unsupported);
                        }
                        interface_count += 1;
                    }
                    Some(previous) => {
                        if alternate == 0 || alternate != previous + 1 {
                            return Err(Error::Descriptor);
                        }
                    }
                }
                finish_setting(&configuration, current)?;
                current = Some(configuration.push(InterfaceSetting::new(descriptor))?);
                companion_endpoint = None;
            }
            5 => {
                if descriptor.len() != 7 && descriptor.len() != 9 {
                    return Err(Error::Descriptor);
                }
                let index = current.ok_or(Error::Descriptor)?;
                let endpoint = Endpoint::from_raw(
                    descriptor[2],
                    descriptor[3],
                    u16::from_le_bytes([descriptor[4], descriptor[5]]),
                    descriptor[6],
                )
                .map_err(|error| match error {
                    DescriptorError::Unsupported => Error::Unsupported,
                    _ => Error::Descriptor,
                })?;
                let setting = configuration.settings[index]
                    .as_mut()
                    .ok_or(Error::Descriptor)?;
                if setting
                    .endpoints
                    .iter()
                    .flatten()
                    .any(|known| known.address() == endpoint.address())
                    || setting.endpoints_len >= usize::from(setting.declared_endpoint_count)
                {
                    return Err(Error::Descriptor);
                }
                setting.push(endpoint)?;
                companion_endpoint = Some(setting.endpoints_len - 1);
            }
            48 => {
                if descriptor.len() != 6 {
                    return Err(Error::Descriptor);
                }
                let setting_index = current.ok_or(Error::Descriptor)?;
                let endpoint_index = companion_endpoint.take().ok_or(Error::Descriptor)?;
                let setting = configuration.settings[setting_index]
                    .as_mut()
                    .ok_or(Error::Descriptor)?;
                let endpoint = setting.endpoints[endpoint_index]
                    .as_mut()
                    .ok_or(Error::Descriptor)?;
                if endpoint.max_burst.is_some() {
                    return Err(Error::Descriptor);
                }
                endpoint.max_burst = Some(descriptor[2]);
                endpoint.max_esit_payload = Some(u16::from_le_bytes([descriptor[4], descriptor[5]]));
            }
            2 => return Err(Error::Descriptor),
            // Class-specific descriptors are interpreted by their class driver.
            _ => companion_endpoint = None,
        }
    }
    finish_setting(&configuration, current)?;
    if interface_count == 0 || interface_count != usize::from(header[4]) {
        return Err(Error::Descriptor);
    }
    Ok(configuration)
}

fn finish_setting(
    configuration: &Configuration,
    current: Option<usize>,
) -> Result<(), Error> {
    if let Some(index) = current {
        let setting = configuration.settings[index]
            .as_ref()
            .ok_or(Error::Descriptor)?;
        if setting.endpoints_len != usize::from(setting.declared_endpoint_count) {
            return Err(Error::Descriptor);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BULK_INTERRUPT: [u8; 39] = [
        9, 2, 39, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 3, 0xff, 0, 0, 0,
        7, 5, 1, 2, 64, 0, 0, 7, 5, 0x82, 2, 64, 0, 0, 7, 5, 0x83, 3, 16, 0, 10,
    ];

    const MULTIPLE: [u8; 41] = [
        9, 2, 41, 0, 2, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 0xff, 0, 0, 0,
        7, 5, 1, 2, 64, 0, 0, 9, 4, 1, 0, 1, 3, 1, 1, 0,
        7, 5, 0x81, 3, 8, 0, 10,
    ];

    const ALTERNATES: [u8; 41] = [
        9, 2, 41, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 0xff, 0, 0, 0,
        7, 5, 1, 2, 64, 0, 0, 9, 4, 0, 1, 1, 3, 1, 1, 0,
        7, 5, 0x82, 3, 8, 0, 10,
    ];

    #[test]
    fn parses_a_superspeed_endpoint_companion() {
        const SUPER_SPEED: [u8; 31] = [
            9, 2, 31, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 0xff, 0, 0, 0, 7, 5,
            0x81, 2, 0, 2, 0, 6, 48, 0, 0, 0, 0,
        ];
        let configuration = parse_configuration(&SUPER_SPEED).unwrap();
        let endpoint = configuration
            .get(0, 0)
            .unwrap()
            .get_endpoint(1, EndpointDirection::In)
            .unwrap();
        assert_eq!(endpoint.max_packet_size, 512);
        assert_eq!(endpoint.max_burst, Some(0));
        assert_eq!(endpoint.max_esit_payload, Some(0));
    }

    #[test]
    fn rejects_a_companion_without_an_immediately_preceding_endpoint() {
        const INVALID: [u8; 35] = [
            9, 2, 35, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 0xff, 0, 0, 0, 7, 5,
            0x81, 2, 0, 2, 0, 4, 0x24, 0, 0, 6, 48, 0, 0, 0, 0,
        ];
        assert_eq!(parse_configuration(&INVALID), Err(Error::Descriptor));
    }

    #[test]
    fn parses_multiple_interfaces_and_bulk_interrupt_endpoints() {
        let configuration = parse_configuration(&MULTIPLE).unwrap();
        assert_eq!(configuration.settings().count(), 2);
        assert_eq!(configuration.interface_count, 2);
        assert_eq!(
            configuration
                .get(1, 0)
                .unwrap()
                .get_endpoint(1, EndpointDirection::In)
                .unwrap()
                .transfer_type,
            TransferType::Interrupt
        );

        let configuration = parse_configuration(&BULK_INTERRUPT).unwrap();
        assert_eq!(configuration.get(0, 0).unwrap().endpoints().count(), 3);
    }

    #[test]
    fn alternate_settings_are_distinct_and_sequential() {
        let configuration = parse_configuration(&ALTERNATES).unwrap();
        assert_eq!(configuration.settings().count(), 2);
        assert_eq!(configuration.interface_count, 1);
        assert_eq!(
            configuration
                .get(0, 1)
                .unwrap()
                .get_endpoint(2, EndpointDirection::In)
                .unwrap()
                .transfer_type,
            TransferType::Interrupt
        );

        let mut wrong = ALTERNATES;
        wrong[28] = 2;
        assert_eq!(parse_configuration(&wrong), Err(Error::Descriptor));
    }

    #[test]
    fn rejects_truncated_malformed_duplicate_and_bad_count_descriptors() {
        assert_eq!(parse_configuration(&BULK_INTERRUPT[..38]), Err(Error::Descriptor));
        let mut bad_interface = BULK_INTERRUPT;
        bad_interface[9] = 8;
        assert_eq!(parse_configuration(&bad_interface), Err(Error::Descriptor));
        let mut duplicate = BULK_INTERRUPT;
        duplicate[34] = 0x82;
        assert_eq!(parse_configuration(&duplicate), Err(Error::Descriptor));
        let mut missing = BULK_INTERRUPT;
        missing[13] = 2;
        assert_eq!(parse_configuration(&missing), Err(Error::Descriptor));
        let mut returning = MULTIPLE;
        returning[27] = 0;
        assert_eq!(parse_configuration(&returning), Err(Error::Descriptor));
    }

    #[test]
    fn accepts_interleaved_interfaces_and_alternate_settings() {
        const INTERLEAVED: [u8; 36] = [
            9, 2, 36, 0, 2, 1, 0, 0x80, 50,
            9, 4, 0, 0, 0, 0xff, 0, 0, 0,
            9, 4, 1, 0, 0, 0xff, 0, 0, 0,
            9, 4, 0, 1, 0, 0xff, 0, 0, 0,
        ];
        let configuration = parse_configuration(&INTERLEAVED).unwrap();
        assert_eq!(configuration.interface_count, 2);
        assert_eq!(configuration.settings().count(), 3);
        assert!(configuration.get(0, 1).is_some());
        assert!(configuration.get(1, 0).is_some());

        let mut missing_zero = INTERLEAVED;
        missing_zero[12] = 1;
        missing_zero[30] = 2;
        assert_eq!(parse_configuration(&missing_zero), Err(Error::Descriptor));

        let mut duplicate = INTERLEAVED;
        duplicate[30] = 0;
        assert_eq!(parse_configuration(&duplicate), Err(Error::Descriptor));
    }

    #[test]
    fn rejects_more_interfaces_than_the_fixed_capacity() {
        let mut bytes = [0u8; 9 + 9 * 9];
        bytes[..9].copy_from_slice(&[9, 2, 90, 0, 9, 1, 0, 0x80, 50]);
        for interface in 0..9 {
            let offset = 9 + interface * 9;
            bytes[offset..offset + 9]
                .copy_from_slice(&[9, 4, interface as u8, 0, 0, 0xff, 0, 0, 0]);
        }
        assert_eq!(parse_configuration(&bytes), Err(Error::Unsupported));
    }

    #[test]
    fn rejects_unsupported_endpoint_and_configuration_fields() {
        let mut attributes = BULK_INTERRUPT;
        attributes[21] = 4;
        assert_eq!(parse_configuration(&attributes), Err(Error::Unsupported));
        let mut reserved_address = BULK_INTERRUPT;
        reserved_address[20] = 0xf1;
        assert_eq!(parse_configuration(&reserved_address), Err(Error::Descriptor));
        let mut unsupported = BULK_INTERRUPT;
        unsupported[7] = 0;
        assert_eq!(parse_configuration(&unsupported), Err(Error::Unsupported));
        let mut zero_endpoint = BULK_INTERRUPT;
        zero_endpoint[20] = 0;
        assert_eq!(parse_configuration(&zero_endpoint), Err(Error::Descriptor));
    }
}
