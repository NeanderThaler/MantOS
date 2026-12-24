//! Fixed USB 2.0 path on the Pi 1 B+: LAN9514 hub, then its internal port only.

use crate::usb::{Device, Error, Host, Setup};
use crate::usb_descriptors::Function;

const HUB: u8 = 1;
const ETHERNET: u8 = 2;
const PORT: u16 = 1;

fn transfer(
    host: &mut impl Host,
    address: u8,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
) -> Result<(), Error> {
    let setup = Setup {
        request_type,
        request,
        value,
        index,
    };
    if host.control(address, setup, data)? != data.len() {
        return Err(Error::Transfer);
    }
    Ok(())
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

// SET_CONFIGURATION selects alternate zero. The hub can also advertise a
// multi-TT alternate, which is unnecessary for the high-speed internal port.
fn endpoints(function: Function, descriptors: &[u8]) -> Result<(u8, u8), Error> {
    crate::usb_descriptors::endpoints(function, descriptors)
}

fn configure(host: &mut impl Host, address: u8) -> Result<(u8, u8), Error> {
    let mut device = [0; 18];
    transfer(host, 0, 0x80, 6, 0x0100, 0, &mut device)?;
    if device[..2] != [18, 1] {
        return Err(Error::Descriptor);
    }
    let product = if address == HUB { 0x9514 } else { 0xec00 };
    #[cfg(feature = "usb-thread")]
    crate::usb_diagnosis::with_log(|log| {
        log.device(
            crate::usb_diagnosis::time_ms(),
            if address == HUB { 1 } else { 0 },
            word(&device, 8),
            word(&device, 10),
            device[4],
            2,
            address,
        )
    });
    if word(&device, 8) != 0x0424
        || word(&device, 10) != product
        || !(0x0200..0x0300).contains(&word(&device, 2))
        || device[7] != 64
        || device[17] != 1
        || (address == HUB && (device[4] != 9 || !matches!(device[6], 1 | 2)))
    {
        return Err(Error::Unsupported);
    }
    transfer(host, 0, 0, 5, address as u16, 0, &mut [])?;
    host.delay_us(5_000)?;

    let mut header = [0; 9];
    transfer(host, address, 0x80, 6, 0x0200, 0, &mut header)?;
    let total = word(&header, 2) as usize;
    let mut config = [0; 128];
    if header[..2] != [9, 2]
        || header[4] != 1
        || header[5] == 0
        || !(9..=config.len()).contains(&total)
    {
        return Err(Error::Descriptor);
    }
    transfer(host, address, 0x80, 6, 0x0200, 0, &mut config[..total])?;
    if config[..9] != header {
        return Err(Error::Descriptor);
    }
    let function = if address == HUB {
        Function::Hub
    } else {
        Function::Ethernet
    };
    let pair = endpoints(function, &config[9..total])?;
    transfer(host, address, 0, 9, header[5] as u16, 0, &mut [])?;
    Ok(pair)
}

const CONNECTION: u16 = 1;
const ENABLE: u16 = 1 << 1;
const SUSPEND: u16 = 1 << 2;
const OVER_CURRENT: u16 = 1 << 3;
const RESET: u16 = 1 << 4;
const POWER: u16 = 1 << 8;
const LOW_SPEED: u16 = 1 << 9;
const HIGH_SPEED: u16 = 1 << 10;

fn wait_port(host: &mut impl Host, resetting: bool) -> Result<(), Error> {
    let mut stable = 0;
    for _ in 0..100 {
        let mut port = [0; 4];
        transfer(host, HUB, 0xa3, 0, 0, PORT, &mut port)?;
        let status = word(&port, 0);
        let changes = word(&port, 2);
        // Clear latched changes, including any stale C_PORT_RESET before reset.
        for bit in 0..5 {
            if changes & (1 << bit) != 0 {
                transfer(host, HUB, 0x23, 1, 16 + bit, PORT, &mut [])?;
            }
        }
        if (status | changes) & OVER_CURRENT != 0 {
            return Err(Error::Transfer);
        }
        let connected = status & (POWER | CONNECTION) == (POWER | CONNECTION);
        if resetting {
            if !connected || changes & CONNECTION != 0 {
                return Err(Error::Disconnected);
            }
            if changes & RESET != 0 {
                if status & (ENABLE | RESET | SUSPEND) != ENABLE {
                    return Err(Error::Transfer);
                }
                if status & (LOW_SPEED | HIGH_SPEED) != HIGH_SPEED {
                    return Err(Error::Unsupported);
                }
                return host.delay_us(10_000); // USB reset recovery
            }
        } else {
            if !connected || changes & CONNECTION != 0 {
                stable = 0;
            }
            if connected {
                if stable == 10 {
                    return Ok(());
                }
                stable += 1;
            }
        }
        host.delay_us(10_000)?;
    }
    Err(Error::Timeout)
}

/// Enumerates the LAN9514 and returns its hub descriptor for later port scans.
pub fn ethernet_and_hub(host: &mut impl Host) -> Result<(Device, [u8; 9]), Error> {
    configure(host, HUB)?;
    let mut hub = [0; 9];
    transfer(host, HUB, 0xa0, 6, 0x2900, 0, &mut hub)?;
    if hub[..3] != [9, 0x29, 5] {
        return Err(Error::Descriptor);
    }
    transfer(host, HUB, 0x23, 3, 8, PORT, &mut [])?; // PORT_POWER
    host.delay_us((hub[5] as u32 * 2_000).max(100_000))?;
    wait_port(host, false)?;
    transfer(host, HUB, 0x23, 3, 4, PORT, &mut [])?; // PORT_RESET
    wait_port(host, true)?;
    let (bulk_in, bulk_out) = configure(host, ETHERNET)?;
    Ok((
        Device {
            address: ETHERNET,
            bulk_in,
            bulk_out,
        },
        hub,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rustfmt::skip]
    const HUB_CONFIG: [u8; 41] = [
        9, 2, 41, 0, 1, 1, 0, 0xe0, 1,
        9, 4, 0, 0, 1, 9, 0, 1, 0,
        7, 5, 0x81, 3, 1, 0, 12,
        9, 4, 0, 1, 1, 9, 0, 2, 0,
        7, 5, 0x81, 3, 1, 0, 12,
    ];
    #[rustfmt::skip]
    const NIC_CONFIG: [u8; 39] = [
        9, 2, 39, 0, 1, 3, 0, 0x80, 1,
        9, 4, 0, 0, 3, 0xff, 0, 0xff, 0,
        7, 5, 0x83, 3, 16, 0, 4,
        7, 5, 4, 2, 0, 2, 0,
        7, 5, 0x85, 2, 0, 2, 0,
    ];
    const READY: u16 = POWER | CONNECTION | ENABLE | HIGH_SPEED;

    struct Fake {
        addressed: u8,
        configured: u8,
        powered: bool,
        attached: bool,
        reset: bool,
        elapsed: u32,
        changes: u16,
        replies: &'static [(u16, u16)],
        hub: [u8; 18],
        nic: [u8; 18],
        config: [u8; 39],
    }

    impl Fake {
        fn new() -> Self {
            Self {
                addressed: 0,
                configured: 0,
                powered: false,
                attached: true,
                reset: false,
                elapsed: 0,
                changes: CONNECTION | RESET,
                replies: &[(POWER | CONNECTION | RESET, 0), (READY, RESET)],
                hub: [
                    18, 1, 0, 2, 9, 0, 2, 64, 0x24, 4, 0x14, 0x95, 0, 2, 0, 0, 0, 1,
                ],
                nic: [
                    18, 1, 0, 2, 0xff, 0, 1, 64, 0x24, 4, 0, 0xec, 0, 2, 0, 0, 0, 1,
                ],
                config: NIC_CONFIG,
            }
        }
    }

    impl Host for Fake {
        fn control(&mut self, address: u8, s: Setup, data: &mut [u8]) -> Result<usize, Error> {
            match (address, s.request_type, s.request, s.value, s.index) {
                (0, 0x80, 6, 0x0100, 0) if self.addressed == 0 => {
                    data.copy_from_slice(&self.hub);
                }
                (0, 0x80, 6, 0x0100, 0) => {
                    assert!(self.reset && self.changes == 0 && self.elapsed >= 20_000);
                    data.copy_from_slice(&self.nic);
                }
                (0, 0, 5, value, 0) => {
                    self.addressed += 1;
                    assert_eq!(value, self.addressed as u16);
                    self.elapsed = 0;
                }
                (1 | 2, 0x80, 6, 0x0200, 0) => {
                    assert_eq!(address, self.addressed);
                    assert!(self.elapsed >= 2_000);
                    let config: &[u8] = if address == HUB {
                        &HUB_CONFIG
                    } else {
                        &self.config
                    };
                    if data.len() > config.len() {
                        return Ok(config.len());
                    }
                    data.copy_from_slice(&config[..data.len()]);
                }
                (1, 0, 9, 1, 0) | (2, 0, 9, 3, 0) => self.configured = address,
                (1, 0xa0, 6, 0x2900, 0) => {
                    assert_eq!(self.configured, HUB);
                    data.copy_from_slice(&[9, 0x29, 5, 9, 0, 75, 1, 2, 0xff]);
                }
                (1, 0x23, 3, 8, 1) => {
                    self.powered = true;
                    self.elapsed = 0;
                }
                (1, 0xa3, 0, 0, 1) => {
                    assert!(self.powered);
                    let status = if self.reset {
                        let &(status, changes) = self.replies.first().ok_or(Error::Stall)?;
                        if self.replies.len() > 1 {
                            self.replies = &self.replies[1..];
                        }
                        self.changes = changes;
                        status
                    } else {
                        assert!(self.elapsed >= 150_000);
                        if self.attached {
                            POWER | CONNECTION
                        } else {
                            POWER
                        }
                    };
                    data[..2].copy_from_slice(&status.to_le_bytes());
                    data[2..].copy_from_slice(&self.changes.to_le_bytes());
                }
                (1, 0x23, 1, feature @ 16..=20, 1) => {
                    let bit = 1 << (feature - 16);
                    assert_ne!(self.changes & bit, 0);
                    self.changes &= !bit;
                }
                (1, 0x23, 3, 4, 1) => {
                    assert_eq!(self.changes, 0);
                    assert!(self.elapsed >= 250_000);
                    self.reset = true;
                    self.elapsed = 0;
                }
                _ => panic!("unexpected control at {address}: {s:?}"),
            }
            Ok(data.len())
        }

        fn delay_us(&mut self, us: u32) -> Result<(), Error> {
            self.elapsed += us;
            assert!(self.elapsed <= 1_500_000);
            Ok(())
        }

        fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
            panic!()
        }

        fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
            panic!()
        }
    }

    #[test]
    fn enumerates_only_internal_port_and_uses_advertised_configuration_and_endpoints() {
        let mut host = Fake::new();
        assert_eq!(
            ethernet_and_hub(&mut host).map(|(device, _)| device),
            Ok(Device {
                address: 2,
                bulk_in: 5,
                bulk_out: 4
            })
        );
        assert_eq!(host.configured, 2);
    }

    #[test]
    fn absent_internal_function_times_out_without_reset_or_port_scan() {
        let mut host = Fake::new();
        host.attached = false;
        assert_eq!(
            ethernet_and_hub(&mut host).map(|(device, _)| device),
            Err(Error::Timeout)
        );
        assert!(!host.reset);
    }

    #[test]
    fn reset_requires_completion_and_a_connected_high_speed_port() {
        let cases: &[(&'static [(u16, u16)], Error)] = &[
            (&[(READY, 0)], Error::Timeout),
            (&[(POWER, CONNECTION)], Error::Disconnected),
            (&[(READY & !HIGH_SPEED, RESET)], Error::Unsupported),
            (&[(READY & !ENABLE, RESET)], Error::Transfer),
            (&[], Error::Stall),
        ];
        for &(replies, error) in cases {
            let mut host = Fake::new();
            host.replies = replies;
            assert_eq!(
                ethernet_and_hub(&mut host).map(|(device, _)| device),
                Err(error)
            );
            assert_eq!(host.addressed, 1);
        }
    }

    #[test]
    fn rejects_wrong_function_or_ep0_before_addressing_it() {
        for offset in [6, 7, 8, 10] {
            let mut host = Fake::new();
            host.hub[offset] = 0;
            assert_eq!(
                ethernet_and_hub(&mut host).map(|(device, _)| device),
                Err(Error::Unsupported)
            );
            assert_eq!(host.addressed, 0);
        }
        for offset in [7, 8, 10, 17] {
            let mut host = Fake::new();
            host.nic[offset] ^= 1;
            assert_eq!(
                ethernet_and_hub(&mut host).map(|(device, _)| device),
                Err(Error::Unsupported)
            );
            assert_eq!(host.addressed, 1);
        }
    }

    #[test]
    fn malformed_or_inactive_endpoints_never_reach_set_configuration() {
        for (offset, value) in [
            (2, 8),
            (2, 40),
            (2, 129),
            (5, 0),
            (12, 1),
            (13, 4),
            (18, 0),
            (25, 15),
            (27, 0),
            (27, 0x84),
            (30, 1),
            (34, 0x95),
            (34, 0x83),
        ] {
            let mut host = Fake::new();
            host.config[offset] = value;
            assert!(
                ethernet_and_hub(&mut host).is_err(),
                "byte {offset} = {value}"
            );
            assert_eq!(host.configured, 1);
        }
    }
}
