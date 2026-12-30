//! USB interface and endpoint parsing shared by discovery and the Ethernet trial.

use crate::usb::Error;
use mantos_core::usb::{valid_bulk_packet, BulkSpeed, Descriptors};

#[derive(Clone, Copy)]
pub enum Function {
    Hub,
    Ethernet,
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

pub fn endpoints(function: Function, descriptors: &[u8]) -> Result<(u8, u8), Error> {
    let hub = matches!(function, Function::Hub);
    let class = if hub { 9 } else { 0xff };
    let mut next_alternate = 0;
    let mut remaining = 0u32;
    let mut seen = 0u32;
    let (mut bulk_in, mut bulk_out) = (0, 0);
    let mut descriptors = Descriptors::new(descriptors);
    while let Some(descriptor) = descriptors.next() {
        let descriptor = descriptor?;
        let len = descriptor.len();
        match descriptor[1] {
            4 if len == 9 => {
                if remaining != 0 || descriptor[2] != 0 || descriptor[3] != next_alternate {
                    return Err(Error::Descriptor);
                }
                if descriptor[5] != class {
                    return Err(Error::Unsupported);
                }
                if hub && descriptor[4] != 1 {
                    return Err(Error::Descriptor);
                }
                next_alternate += 1;
                remaining = u32::from(descriptor[4]);
                seen = 0;
            }
            5 if len == 7 && remaining > 0 => {
                remaining -= 1;
                let number = descriptor[2] & 0x0f;
                let input = descriptor[2] & 0x80 != 0;
                let bit = 1u32 << (number + if input { 16 } else { 0 });
                if number == 0 || descriptor[2] & 0x70 != 0 || seen & bit != 0 {
                    return Err(Error::Descriptor);
                }
                seen |= bit;
                let packet = word(descriptor, 4);
                match descriptor[3] {
                    3 if input
                        && (1..=1024).contains(&packet)
                        && (1..=16).contains(&descriptor[6]) => {}
                    2 if !hub && valid_bulk_packet(packet, BulkSpeed::High) => {
                        if next_alternate == 1 {
                            let endpoint = if input { &mut bulk_in } else { &mut bulk_out };
                            if *endpoint != 0 {
                                return Err(Error::Descriptor);
                            }
                            *endpoint = number;
                        }
                    }
                    _ => return Err(Error::Unsupported),
                }
            }
            _ => return Err(Error::Descriptor),
        }
    }
    if next_alternate == 0 || remaining != 0 || (!hub && (bulk_in == 0 || bulk_out == 0)) {
        return Err(Error::Descriptor);
    }
    Ok((bulk_in, bulk_out))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    const HUB: [u8; 41] = [
        9, 2, 41, 0, 1, 1, 0, 0xe0, 1, 9, 4, 0, 0, 1, 9, 0, 1, 0, 7, 5, 0x81, 3, 1, 0, 12, 9, 4, 0,
        1, 1, 9, 0, 2, 0, 7, 5, 0x81, 3, 1, 0, 12,
    ];
    const NIC: [u8; 39] = [
        9, 2, 39, 0, 1, 3, 0, 0x80, 1, 9, 4, 0, 0, 3, 0xff, 0, 0xff, 0, 7, 5, 0x83, 3, 16, 0, 4, 7,
        5, 4, 2, 0, 2, 0, 7, 5, 0x85, 2, 0, 2, 0,
    ];

    #[test]
    fn hub_alternate_settings_and_nic_endpoints_are_accepted() {
        assert_eq!(endpoints(Function::Hub, &HUB[9..]), Ok((0, 0)));
        assert_eq!(endpoints(Function::Ethernet, &NIC[9..]), Ok((5, 4)));
    }

    #[test]
    fn truncated_or_wrong_alternate_is_rejected() {
        let mut wrong = HUB;
        wrong[28] = 0;
        assert_eq!(
            endpoints(Function::Hub, &wrong[9..]),
            Err(Error::Descriptor)
        );
        assert_eq!(
            endpoints(Function::Ethernet, &NIC[9..20]),
            Err(Error::Descriptor)
        );
    }
}
