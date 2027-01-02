//! Gives the SMSC95xx driver (drivers/smsc95xx) the kernel's USB host.

use crate::usb::{Device, Error, Host, Setup};

struct Adapter<'a, H> {
    host: &'a mut H,
    device: Device,
}

impl<H: Host> smsc95xx::Usb for Adapter<'_, H> {
    fn control(&mut self, setup: Setup, data: &mut [u8]) -> Result<usize, Error> {
        self.host.control(self.device.address, setup, data)
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<(), Error> {
        self.host.bulk_out(self.device, data)
    }

    fn bulk_in(&mut self, data: &mut [u8]) -> Result<usize, Error> {
        self.host.bulk_in(self.device, data)
    }

    fn delay_us(&mut self, us: u32) -> Result<(), Error> {
        self.host.delay_us(us)
    }
}

// Only mantos-ethernet uses it, not the system's USB thread.
#[cfg_attr(any(test, feature = "usb-thread"), allow(dead_code))]
pub fn init(host: &mut impl Host, device: Device, mac: [u8; 6]) -> Result<(), Error> {
    smsc95xx::init(&mut Adapter { host, device }, mac)
}

// Only the system's USB thread uses these two, not mantos-ethernet.
#[allow(dead_code)]
pub fn prepare(host: &mut impl Host, device: Device, mac: [u8; 6]) -> Result<(), Error> {
    smsc95xx::prepare(&mut Adapter { host, device }, mac)
}

#[allow(dead_code)]
pub fn check_link(host: &mut impl Host, device: Device, active: bool) -> Result<bool, Error> {
    smsc95xx::check_link(&mut Adapter { host, device }, active)
}

#[cfg(feature = "ethernet-log")]
pub fn snapshot(host: &mut impl Host, device: Device) -> Result<[(&'static str, u32); 12], Error> {
    smsc95xx::snapshot(&mut Adapter { host, device })
}

pub fn transmit(host: &mut impl Host, device: Device, frame: &[u8]) -> Result<(), Error> {
    smsc95xx::transmit(&mut Adapter { host, device }, frame)
}

pub fn receive(host: &mut impl Host, device: Device, frame: &mut [u8]) -> Result<usize, Error> {
    smsc95xx::receive(&mut Adapter { host, device }, frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_are_accessed_at_the_address_of_the_adapter() {
        struct Addressed;
        impl Host for Addressed {
            fn control(&mut self, address: u8, _: Setup, _: &mut [u8]) -> Result<usize, Error> {
                assert_eq!(address, 7);
                Err(Error::Timeout)
            }
            fn bulk_out(&mut self, _: Device, _: &[u8]) -> Result<(), Error> {
                unreachable!()
            }
            fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
                unreachable!()
            }
            fn delay_us(&mut self, _: u32) -> Result<(), Error> {
                unreachable!()
            }
        }
        let device = Device {
            address: 7,
            bulk_in: 1,
            bulk_out: 2,
        };
        let result = prepare(&mut Addressed, device, [2, 1, 2, 3, 4, 5]);
        assert_eq!(result, Err(Error::Timeout));
    }
}
