//! USB interface and endpoint parsing shared by discovery and the Ethernet trial.

use crate::usb::Error;

#[derive(Clone, Copy)]
pub enum Function {
    Hub,
    Ethernet,
}

fn word(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

pub fn endpoints(function: Function, mut descriptors: &[u8]) -> Result<(u8, u8), Error> {
    let hub = matches!(function, Function::Hub);
    let class = if hub { 9 } else { 0xff };
    let mut next_alternate = 0;
    let mut remaining = 0u32;
    let mut seen = 0u32;
    let (mut bulk_in, mut bulk_out) = (0, 0);
    while !descriptors.is_empty() {
        let len = descriptors[0] as usize;
        if len < 2 || len > descriptors.len() {
            return Err(Error::Descriptor);
        }
        let (descriptor, rest) = descriptors.split_at(len);
        descriptors = rest;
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
                    2 if !hub && packet == 512 => {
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
