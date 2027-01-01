//! Static module-to-device assignments from `/MantOS/conf/devices.yml`.
//!
//! This parser only records configuration. It does not grant or access a device.

use crate::config::{id, is_name, MAX_MODULES};
use crate::yaml::{self, Value};

pub const MAX_DEVICE_ENTRIES: usize = MAX_MODULES;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceResource {
    Usb {
        vendor: u16,
        product: u16,
    },
    /// PC serial port number: 0 is COM1 and 1 is COM2.
    PcSerial {
        port: u8,
    },
    /// Raspberry Pi status light: 0 is the ACT LED.
    PiStatusLight {
        index: u8,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceAssignment<'a> {
    pub module: &'a str,
    pub resource: DeviceResource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceConfig<'a> {
    entries: [DeviceAssignment<'a>; MAX_DEVICE_ENTRIES],
    len: usize,
}

impl<'a> DeviceConfig<'a> {
    pub const fn empty() -> Self {
        Self {
            entries: [DeviceAssignment {
                module: "",
                resource: DeviceResource::Usb {
                    vendor: 0,
                    product: 0,
                },
            }; MAX_DEVICE_ENTRIES],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, index: usize) -> Option<&DeviceAssignment<'a>> {
        (index < self.len).then(|| &self.entries[index])
    }
}

/// Parses the flat `module: resource` entries without allocating.
pub fn parse_devices(text: &str) -> Result<DeviceConfig<'_>, usize> {
    let mut config = DeviceConfig::empty();
    yaml::read(text, &mut |path, value| {
        let (&[module], Value::Text(value)) = (path, value) else {
            return false;
        };
        if !is_name(module)
            || config.len == MAX_DEVICE_ENTRIES
            || config.entries[..config.len]
                .iter()
                .any(|entry| entry.module == module)
        {
            return false;
        }
        let Some(resource) = resource(value) else {
            return false;
        };
        if config.entries[..config.len]
            .iter()
            .any(|entry| entry.resource == resource)
        {
            return false;
        }
        config.entries[config.len] = DeviceAssignment { module, resource };
        config.len += 1;
        true
    })?;
    Ok(config)
}

fn resource(text: &str) -> Option<DeviceResource> {
    if let Some(ids) = text.strip_prefix("usb ") {
        let (vendor, product) = ids.split_once(':')?;
        return Some(DeviceResource::Usb {
            vendor: id(vendor)?,
            product: id(product)?,
        });
    }
    if let Some(port) = text.strip_prefix("serial ") {
        return Some(DeviceResource::PcSerial {
            port: decimal(port).filter(|port| *port <= 1)?,
        });
    }
    if let Some(index) = text.strip_prefix("status-light ") {
        return Some(DeviceResource::PiStatusLight {
            index: decimal(index).filter(|index| *index == 0)?,
        });
    }
    None
}

fn decimal(text: &str) -> Option<u8> {
    if text.is_empty() || text.len() > 3 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut value = 0u8;
    for byte in text.bytes() {
        value = value.checked_mul(10)?.checked_add(byte - b'0')?;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::String;

    #[test]
    fn valid_static_assignments_are_recorded() {
        let config = parse_devices(
            "wifi: usb 057c:8602\nconsole: serial 0\nother-console: serial 1\nled: status-light 0\n",
        )
        .unwrap();
        assert_eq!(config.len(), 4);
        assert_eq!(
            config.get(0),
            Some(&DeviceAssignment {
                module: "wifi",
                resource: DeviceResource::Usb {
                    vendor: 0x057c,
                    product: 0x8602
                },
            })
        );
        assert_eq!(
            config.get(1).map(|entry| entry.resource),
            Some(DeviceResource::PcSerial { port: 0 })
        );
        assert_eq!(
            config.get(2).map(|entry| entry.resource),
            Some(DeviceResource::PcSerial { port: 1 })
        );
        assert_eq!(
            config.get(3).map(|entry| entry.resource),
            Some(DeviceResource::PiStatusLight { index: 0 })
        );
        assert!(config.get(4).is_none());
        assert!(parse_devices("").unwrap().is_empty());
    }

    #[test]
    fn duplicate_modules_and_resources_are_rejected() {
        for text in [
            "a: usb 0001:0002\na: serial 0\n",
            "a: usb 0001:0002\nb: usb 0001:0002\n",
            "a: serial 0\nb: serial 0\n",
            "a: status-light 0\nb: status-light 0\n",
        ] {
            assert!(parse_devices(text).is_err(), "{text}");
        }
    }

    #[test]
    fn unknown_missing_and_extra_fields_are_rejected() {
        for text in [
            "a: network 0\n",
            "a:\n",
            "a: usb\n",
            "a: usb 0001\n",
            "a: usb 0001:0002:0003\n",
            "a: serial\n",
            "a: serial 0 extra\n",
            "a: status-light\n",
            "a:\n  device: usb 0001:0002\n",
            "a: usb 0001:0002\n  extra: value\n",
            "a: [usb 0001:0002]\n",
            "a: usb 0001:0002\n\tb: serial 0\n",
        ] {
            assert!(parse_devices(text).is_err(), "{text}");
        }
    }

    #[test]
    fn bad_names_and_malformed_numbers_are_rejected() {
        for text in [
            "Wifi: usb 0001:0002\n",
            "bad_name: usb 0001:0002\n",
            "abcdefghijklmnopqrstuvwxyzabcdef: usb 0001:0002\n",
            "a: usb 10000:0001\n",
            "a: usb 0001:10000\n",
            "a: serial 2\n",
            "a: serial 256\n",
            "a: serial 999999999999999999999999\n",
            "a: status-light 1\n",
            "a: status-light 999999999999999999999999\n",
            "a: serial -1\n",
        ] {
            assert!(parse_devices(text).is_err(), "{text}");
        }
    }

    #[test]
    fn capacity_is_fixed_and_checked() {
        let mut text = String::new();
        for index in 0..MAX_DEVICE_ENTRIES {
            text.push_str(&std::format!("m{index}: usb {index:04x}:0002\n"));
        }
        assert_eq!(parse_devices(&text).unwrap().len(), MAX_DEVICE_ENTRIES);
        text.push_str(&std::format!(
            "overflow: usb {:04x}:0002\n",
            MAX_DEVICE_ENTRIES
        ));
        assert!(parse_devices(&text).is_err());
    }
}
