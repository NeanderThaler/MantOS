//! Bounded USB device discovery for low-, full-, and high-speed routes.
//!
//! The host trait performs transfers; this module owns descriptor validation,
//! address assignment and configuration parsing. No allocation is required.

use mantos_core::hid::{find_boot_hids, HidConfigurations, HidError};

use crate::usb::{Error, Host, Route, Setup, Speed};

pub const MAX_CONFIGURATION_SIZE: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceDescriptor {
    pub usb: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub ep0_max_packet: u8,
    pub vendor: u16,
    pub product: u16,
    pub configurations: u8,
}

impl DeviceDescriptor {
    fn from_bytes(bytes: &[u8], speed: Speed) -> Result<Self, Error> {
        if bytes.len() != 18 || bytes[0] != 18 || bytes[1] != 1 || bytes[17] == 0 {
            return Err(Error::Descriptor);
        }
        let descriptor = Self {
            usb: word(bytes, 2),
            class: bytes[4],
            subclass: bytes[5],
            protocol: bytes[6],
            ep0_max_packet: bytes[7],
            vendor: word(bytes, 8),
            product: word(bytes, 10),
            configurations: bytes[17],
        };
        let valid_ep0 = match speed {
            Speed::Low => descriptor.ep0_max_packet == 8,
            Speed::Full => matches!(descriptor.ep0_max_packet, 8 | 16 | 32 | 64),
            Speed::High => descriptor.ep0_max_packet == 64,
        };
        if !valid_ep0 || !(0x0100..0x0300).contains(&descriptor.usb) {
            return Err(Error::Unsupported);
        }
        Ok(descriptor)
    }
}

pub struct DeviceInfo {
    pub address: u8,
    pub route: Route,
    pub descriptor: DeviceDescriptor,
    pub configuration: [u8; MAX_CONFIGURATION_SIZE],
    pub configuration_len: usize,
    pub hid: HidConfigurations,
}

impl DeviceInfo {
    fn empty(address: u8, route: Route, descriptor: DeviceDescriptor) -> Self {
        Self {
            address,
            route,
            descriptor,
            configuration: [0; MAX_CONFIGURATION_SIZE],
            configuration_len: 0,
            hid: HidConfigurations::new(),
        }
    }
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

pub(crate) fn control_raw(
    host: &mut impl Host,
    route: Route,
    address: u8,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
) -> Result<usize, Error> {
    let setup = Setup {
        request_type,
        request,
        value,
        index,
    };
    if route.hub_address == 0 {
        host.control(address, setup, data)
    } else {
        host.routed_control(route, address, setup, data)
    }
}

fn control(
    host: &mut impl Host,
    route: Route,
    address: u8,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
) -> Result<(), Error> {
    let actual = control_raw(
        host,
        route,
        address,
        request_type,
        request,
        value,
        index,
        data,
    )?;
    if actual != data.len() {
        return Err(Error::Transfer);
    }
    Ok(())
}

fn hid_error(error: HidError) -> Error {
    match error {
        HidError::InvalidDescriptor | HidError::InvalidReport => Error::Descriptor,
        HidError::Unsupported => Error::Unsupported,
    }
}

/// Enumerates one device at `address`. The initial route describes its physical
/// location; full-speed EP0 starts at 64 bytes and low-speed EP0 at 8 bytes.
pub fn enumerate_device(
    host: &mut impl Host,
    mut route: Route,
    address: u8,
) -> Result<DeviceInfo, Error> {
    if address == 0 || address >= 128 {
        return Err(Error::Descriptor);
    }
    route.ep0_max_packet = match route.speed {
        Speed::Low => 8,
        Speed::Full | Speed::High => 64,
    };

    let mut first = [0u8; 8];
    control(host, route, 0, 0x80, 6, 0x0100, 0, &mut first)?;
    if first[0] != 18 || first[1] != 1 {
        return Err(Error::Descriptor);
    }
    let ep0 = first[7];
    let valid_ep0 = match route.speed {
        Speed::Low => ep0 == 8,
        Speed::Full => matches!(ep0, 8 | 16 | 32 | 64),
        Speed::High => ep0 == 64,
    };
    if !valid_ep0 {
        return Err(Error::Unsupported);
    }
    route.ep0_max_packet = usize::from(ep0);

    control(host, route, 0, 0, 5, u16::from(address), 0, &mut [])?;
    host.delay_us(2_000)?;
    let mut device_bytes = [0u8; 18];
    control(host, route, address, 0x80, 6, 0x0100, 0, &mut device_bytes)?;
    let descriptor = DeviceDescriptor::from_bytes(&device_bytes, route.speed)?;
    if descriptor.ep0_max_packet != ep0 {
        return Err(Error::Descriptor);
    }

    let mut header = [0u8; 9];
    control(host, route, address, 0x80, 6, 0x0200, 0, &mut header)?;
    if header[0] != 9 || header[1] != 2 || header[4] == 0 {
        return Err(Error::Descriptor);
    }
    let total = usize::from(word(&header, 2));
    if !(9..=MAX_CONFIGURATION_SIZE).contains(&total) {
        return Err(Error::Descriptor);
    }
    let mut info = DeviceInfo::empty(address, route, descriptor);
    control(
        host,
        route,
        address,
        0x80,
        6,
        0x0200,
        0,
        &mut info.configuration[..total],
    )?;
    if info.configuration[..9] != header {
        return Err(Error::Descriptor);
    }
    info.configuration_len = total;
    info.hid = match find_boot_hids(&info.configuration[..total]) {
        Ok(configurations) => configurations,
        Err(HidError::Unsupported) => HidConfigurations::new(),
        Err(error) => return Err(hid_error(error)),
    };

    control(host, route, address, 0, 9, u16::from(header[5]), 0, &mut [])?;
    host.delay_us(2_000)?;
    Ok(info)
}

pub const HUB_PORT_CONNECTION: u16 = 1;
pub const HUB_PORT_ENABLE: u16 = 1 << 1;
pub const HUB_PORT_SUSPEND: u16 = 1 << 2;
pub const HUB_PORT_OVER_CURRENT: u16 = 1 << 3;
pub const HUB_PORT_RESET: u16 = 1 << 4;
pub const HUB_PORT_POWER: u16 = 1 << 8;
pub const HUB_PORT_LOW_SPEED: u16 = 1 << 9;
pub const HUB_PORT_HIGH_SPEED: u16 = 1 << 10;
pub const HUB_FEATURE_RESET: u16 = 4;
pub const HUB_FEATURE_POWER: u16 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubInfo {
    pub address: u8,
    pub ports: u8,
    pub power_on_to_power_good: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PortState {
    pub connected: bool,
    pub changed: bool,
}

impl HubInfo {
    fn from_bytes(address: u8, bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 7
            || bytes[0] < 7
            || usize::from(bytes[0]) > bytes.len()
            || bytes[1] != 0x29
            || bytes[2] == 0
        {
            return Err(Error::Descriptor);
        }
        Ok(Self {
            address,
            ports: bytes[2],
            power_on_to_power_good: bytes[5],
        })
    }
}

/// Returns the current connection and whether a connection change was latched.
pub fn port_connected(
    host: &mut impl Host,
    hub: &HubInfo,
    port: u8,
) -> Result<PortState, Error> {
    if port == 0 || port > hub.ports {
        return Err(Error::Descriptor);
    }
    let (status, changes) = port_status(host, hub.address, port)?;
    clear_port_changes(host, hub.address, port, changes)?;
    let mut changed = changes & HUB_PORT_CONNECTION != 0;
    if status & HUB_PORT_OVER_CURRENT != 0 {
        return Ok(PortState {
            connected: false,
            changed,
        });
    }
    if status & HUB_PORT_POWER == 0 {
        set_port_feature(host, hub.address, port, HUB_FEATURE_POWER)?;
        host.delay_us((u32::from(hub.power_on_to_power_good) * 2_000).max(100_000))?;
    }
    let (status, changes) = port_status(host, hub.address, port)?;
    clear_port_changes(host, hub.address, port, changes)?;
    changed |= changes & HUB_PORT_CONNECTION != 0;
    Ok(PortState {
        connected: status & HUB_PORT_CONNECTION != 0,
        changed,
    })
}

/// Extracts the two bulk endpoints of an enumerated LAN9514 network function.
pub fn ethernet_device(info: &DeviceInfo) -> Result<crate::usb::Device, Error> {
    if info.descriptor.vendor != 0x0424 || info.descriptor.product != 0xec00 {
        return Err(Error::Unsupported);
    }
    let (bulk_in, bulk_out) = crate::usb_descriptors::endpoints(
        crate::usb_descriptors::Function::Ethernet,
        &info.configuration[9..info.configuration_len],
    )?;
    Ok(crate::usb::Device {
        address: info.address,
        bulk_in,
        bulk_out,
    })
}

fn hub_route(host: &mut impl Host) -> Route {
    host.root_route().unwrap_or(Route::direct(Speed::High))
}

pub fn read_hub(host: &mut impl Host, address: u8) -> Result<HubInfo, Error> {
    if address == 0 || address >= 128 {
        return Err(Error::Descriptor);
    }
    let route = hub_route(host);
    let mut bytes = [0u8; 16];
    let count = control_raw(host, route, address, 0xa0, 6, 0x2900, 0, &mut bytes)?;
    if count < 7 || count > bytes.len() {
        return Err(Error::Descriptor);
    }
    HubInfo::from_bytes(address, &bytes[..count])
}

fn port_status(host: &mut impl Host, hub: u8, port: u8) -> Result<(u16, u16), Error> {
    let route = hub_route(host);
    let mut bytes = [0u8; 4];
    let count = control_raw(host, route, hub, 0xa3, 0, 0, u16::from(port), &mut bytes)?;
    if count != 4 {
        return Err(Error::Transfer);
    }
    Ok((word(&bytes, 0), word(&bytes, 2)))
}

fn clear_port_changes(host: &mut impl Host, hub: u8, port: u8, changes: u16) -> Result<(), Error> {
    let route = hub_route(host);
    for bit in 0..5 {
        if changes & (1 << bit) != 0 {
            control(
                host,
                route,
                hub,
                0x23,
                1,
                16 + bit,
                u16::from(port),
                &mut [],
            )?;
        }
    }
    Ok(())
}

fn set_port_feature(host: &mut impl Host, hub: u8, port: u8, feature: u16) -> Result<(), Error> {
    let route = hub_route(host);
    control(
        host,
        route,
        hub,
        0x23,
        3,
        feature,
        u16::from(port),
        &mut [],
    )
}

fn reset_hub_port(host: &mut impl Host, hub: u8, port: u8) -> Result<Speed, Error> {
    let (status, changes) = port_status(host, hub, port)?;
    clear_port_changes(host, hub, port, changes & !HUB_PORT_CONNECTION)?;
    if status & HUB_PORT_OVER_CURRENT != 0
        || status & (HUB_PORT_POWER | HUB_PORT_CONNECTION) != (HUB_PORT_POWER | HUB_PORT_CONNECTION)
    {
        return Err(Error::Disconnected);
    }
    set_port_feature(host, hub, port, HUB_FEATURE_RESET)?;
    for _ in 0..100 {
        host.delay_us(10_000)?;
        let (status, changes) = port_status(host, hub, port)?;
        clear_port_changes(host, hub, port, changes & !HUB_PORT_CONNECTION)?;
        if status & HUB_PORT_CONNECTION == 0 {
            return Err(Error::Disconnected);
        }
        if changes & HUB_PORT_RESET != 0 {
            if status & (HUB_PORT_ENABLE | HUB_PORT_RESET | HUB_PORT_SUSPEND) != HUB_PORT_ENABLE {
                return Err(Error::Transfer);
            }
            host.delay_us(10_000)?;
            return match status & (HUB_PORT_LOW_SPEED | HUB_PORT_HIGH_SPEED) {
                HUB_PORT_LOW_SPEED => Ok(Speed::Low),
                HUB_PORT_HIGH_SPEED => Ok(Speed::High),
                0 => Ok(Speed::Full),
                _ => Err(Error::Descriptor),
            };
        }
    }
    Err(Error::Timeout)
}

/// Resets and enumerates one hub port with a caller-assigned USB address.
/// `Ok(None)` means no device should be created on this port (empty,
/// disconnected, or over-current). High-speed devices are included; they use
/// the ordinary non-split control path. The caller remains responsible for
/// unique addresses and for deciding which discovered classes to keep.
pub fn enumerate_hub_port(
    host: &mut impl Host,
    hub: &HubInfo,
    port: u8,
    address: u8,
) -> Result<Option<DeviceInfo>, Error> {
    if port == 0 || port > hub.ports || address == 0 || address >= 128 {
        return Err(Error::Descriptor);
    }
    let (status, changes) = port_status(host, hub.address, port)?;
    clear_port_changes(host, hub.address, port, changes & !HUB_PORT_CONNECTION)?;
    if status & HUB_PORT_OVER_CURRENT != 0 {
        return Ok(None);
    }
    if status & HUB_PORT_POWER == 0 {
        set_port_feature(host, hub.address, port, HUB_FEATURE_POWER)?;
        host.delay_us((u32::from(hub.power_on_to_power_good) * 2_000).max(100_000))?;
    }
    let (status, _) = port_status(host, hub.address, port)?;
    if status & HUB_PORT_CONNECTION == 0 {
        return Ok(None);
    }
    let speed = match reset_hub_port(host, hub.address, port) {
        Ok(speed) => speed,
        Err(Error::Disconnected) => return Ok(None),
        Err(error) => return Err(error),
    };
    let route = if hub_route(host).speed == Speed::High {
        Route::via_hub(hub.address, port, speed, 0)
    } else {
        Route::direct(speed)
    };
    enumerate_device(host, route, address).map(Some)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    const KEYBOARD_CONFIG: [u8; 34] = [
        9, 2, 34, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 3, 1, 1, 0, 9, 0x21, 0x11, 1, 0, 1, 0x22,
        63, 0, 7, 5, 0x81, 3, 8, 0, 10,
    ];

    fn descriptor(ep0: u8) -> [u8; 18] {
        [
            18, 1, 0x10, 1, 0, 0, 0, ep0, 0x24, 4, 0x01, 0x00, 0, 1, 0, 0, 0, 1,
        ]
    }

    struct Fake {
        device: [u8; 18],
        addressed: u8,
        configured: u8,
        routes: Vec<Route>,
        delays: u32,
        port_status: u16,
        port_changes: u16,
        reset_pending: bool,
        connection_during_reset: bool,
    }

    impl Fake {
        fn new(ep0: u8) -> Self {
            Self {
                device: descriptor(ep0),
                addressed: 0,
                configured: 0,
                routes: Vec::new(),
                delays: 0,
                port_status: HUB_PORT_POWER | HUB_PORT_CONNECTION,
                port_changes: HUB_PORT_CONNECTION,
                reset_pending: false,
                connection_during_reset: false,
            }
        }

        fn reply(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
            if setup.request_type == 0x80 && setup.request == 6 && setup.value == 0x0100 {
                let source = &self.device;
                if data.len() > source.len() {
                    return Ok(source.len());
                }
                data.copy_from_slice(&source[..data.len()]);
            } else if setup.request_type == 0x80 && setup.request == 6 && setup.value == 0x0200 {
                assert_eq!(address, self.addressed);
                if data.len() > KEYBOARD_CONFIG.len() {
                    data[..KEYBOARD_CONFIG.len()].copy_from_slice(&KEYBOARD_CONFIG);
                    return Ok(KEYBOARD_CONFIG.len());
                }
                data.copy_from_slice(&KEYBOARD_CONFIG[..data.len()]);
            } else if setup.request_type == 0 && setup.request == 5 {
                assert_eq!(address, 0);
                self.addressed = setup.value as u8;
            } else if setup.request_type == 0 && setup.request == 9 {
                assert_eq!(address, self.addressed);
                self.configured = address;
            } else if address == 1 && setup.request_type == 0xa3 && setup.request == 0 {
                if self.reset_pending {
                    self.reset_pending = false;
                    self.port_changes |= HUB_PORT_RESET;
                    if self.connection_during_reset {
                        self.port_changes |= HUB_PORT_CONNECTION;
                    }
                    self.port_status = HUB_PORT_POWER
                        | HUB_PORT_CONNECTION
                        | HUB_PORT_ENABLE
                        | if self.device[7] == 8 {
                            HUB_PORT_LOW_SPEED
                        } else {
                            0
                        };
                }
                data[..2].copy_from_slice(&self.port_status.to_le_bytes());
                data[2..4].copy_from_slice(&self.port_changes.to_le_bytes());
            } else if address == 1 && setup.request_type == 0x23 && setup.request == 1 {
                self.port_changes &= !(1 << (setup.value - 16));
            } else if address == 1 && setup.request_type == 0x23 && setup.request == 3 {
                match setup.value {
                    HUB_FEATURE_POWER => self.port_status |= HUB_PORT_POWER,
                    HUB_FEATURE_RESET => {
                        assert_eq!(self.port_changes & !HUB_PORT_CONNECTION, 0);
                        self.reset_pending = true;
                    }
                    _ => return Err(Error::Unsupported),
                }
            } else {
                panic!("unexpected discovery control at {address}: {setup:?}");
            }
            Ok(data.len())
        }
    }

    impl Host for Fake {
        fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
            self.reply(address, setup, data)
        }

        fn routed_control(
            &mut self,
            route: Route,
            address: u8,
            setup: Setup,
            data: &mut [u8],
        ) -> Result<usize, Error> {
            self.routes.push(route);
            self.reply(address, setup, data)
        }

        fn bulk_out(&mut self, _: crate::usb::Device, _: &[u8]) -> Result<(), Error> {
            unreachable!()
        }

        fn bulk_in(&mut self, _: crate::usb::Device, _: &mut [u8]) -> Result<usize, Error> {
            unreachable!()
        }

        fn delay_us(&mut self, us: u32) -> Result<(), Error> {
            self.delays += us;
            Ok(())
        }
    }

    #[test]
    fn discovers_low_speed_hid_and_negotiates_full_speed_ep0() {
        let mut low = Fake::new(8);
        let info = enumerate_device(&mut low, Route::direct(Speed::Low), 2).unwrap();
        assert_eq!(info.address, 2);
        assert_eq!(info.hid.len(), 1);
        assert_eq!(info.route.ep0_max_packet, 8);
        assert_eq!(low.configured, 2);
        assert!(low.routes.is_empty());

        let mut full = Fake::new(8);
        let info = enumerate_device(&mut full, Route::direct(Speed::Full), 3).unwrap();
        assert_eq!(info.route.ep0_max_packet, 8);
        assert!(full.routes.is_empty());
        assert_eq!(full.addressed, 3);
    }

    #[test]
    fn enumerates_a_reset_low_speed_hub_port_and_skips_empty_ports() {
        let mut host = Fake::new(8);
        let hub = HubInfo {
            address: 1,
            ports: 2,
            power_on_to_power_good: 2,
        };
        let info = enumerate_hub_port(&mut host, &hub, 1, 2).unwrap().unwrap();
        assert_eq!(info.route.speed, Speed::Low);
        assert_eq!(info.route.hub_address, 1);
        assert_eq!(info.route.hub_port, 1);
        assert_eq!(info.address, 2);
        assert!(host.routes.iter().any(|route| route.hub_port == 1));

        let mut empty = Fake::new(8);
        empty.port_status = HUB_PORT_POWER;
        empty.port_changes = 0;
        assert!(enumerate_hub_port(&mut empty, &hub, 2, 3)
            .unwrap()
            .is_none());
        assert_eq!(empty.addressed, 0);
    }

    #[test]
    fn port_connection_change_is_returned_and_cleared() {
        let mut host = Fake::new(8);
        let hub = HubInfo {
            address: 1,
            ports: 2,
            power_on_to_power_good: 2,
        };
        host.port_changes = HUB_PORT_CONNECTION;
        let state = port_connected(&mut host, &hub, 1).unwrap();
        assert!(state.connected);
        assert!(state.changed);
        assert_eq!(host.port_changes, 0);
        let state = port_connected(&mut host, &hub, 1).unwrap();
        assert!(state.connected);
        assert!(!state.changed);
    }

    #[test]
    fn replacement_during_reset_remains_visible_to_the_next_scan() {
        let mut host = Fake::new(8);
        host.connection_during_reset = true;
        let hub = HubInfo {
            address: 1,
            ports: 2,
            power_on_to_power_good: 2,
        };
        enumerate_hub_port(&mut host, &hub, 1, 2).unwrap();
        assert_ne!(host.port_changes & HUB_PORT_CONNECTION, 0);
        let state = port_connected(&mut host, &hub, 1).unwrap();
        assert!(state.connected);
        assert!(state.changed);
    }

    #[test]
    fn preserves_hub_route_and_rejects_invalid_ep0_before_addressing() {
        let mut hub = Fake::new(8);
        let route = Route::via_hub(1, 2, Speed::Low, 8);
        let info = enumerate_device(&mut hub, route, 4).unwrap();
        assert_eq!(info.route, route);
        assert!(hub
            .routes
            .iter()
            .all(|route| route.hub_address == 1 && route.hub_port == 2));

        let mut invalid = Fake::new(7);
        assert!(matches!(
            enumerate_device(&mut invalid, Route::direct(Speed::Full), 2),
            Err(Error::Unsupported)
        ));
        assert_eq!(invalid.addressed, 0);
    }
}
