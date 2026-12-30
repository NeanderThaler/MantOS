//! USB endpoint selection for the RTL8188CUS high-speed configuration.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoints {
    /// Endpoint number, without the direction bit.
    pub bulk_in: u8,
    pub bulk_out: [u8; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Descriptor,
    Unsupported,
}

/// Select the bulk pipes of the vendor interface at its default alternate
/// setting. The interrupt pipe is not needed for passive bulk reception.
pub fn endpoints(configuration: &[u8]) -> Result<Endpoints, Error> {
    let header = configuration.get(..9).ok_or(Error::Descriptor)?;
    if header[..2] != [9, 2]
        || usize::from(u16::from_le_bytes([header[2], header[3]])) != configuration.len()
    {
        return Err(Error::Descriptor);
    }
    let mut remaining = &configuration[9..];
    let mut active = false;
    let mut found = false;
    let mut seen = 0u32;
    let mut input = None;
    let mut output = [0; 2];
    let mut outputs = 0;
    while !remaining.is_empty() {
        let len = usize::from(remaining[0]);
        let descriptor = remaining
            .get(..len)
            .filter(|d| d.len() >= 2)
            .ok_or(Error::Descriptor)?;
        remaining = &remaining[len..];
        match descriptor[1] {
            4 => {
                if descriptor.len() != 9 {
                    return Err(Error::Descriptor);
                }
                active = descriptor[3] == 0 && descriptor[5..8] == [255; 3];
                if active && core::mem::replace(&mut found, true) {
                    return Err(Error::Unsupported);
                }
            }
            5 if active => {
                if descriptor.len() != 7 {
                    return Err(Error::Descriptor);
                }
                let address = descriptor[2];
                let number = address & 15;
                if number == 0 || address & 0x70 != 0 {
                    return Err(Error::Descriptor);
                }
                let in_pipe = address & 0x80 != 0;
                let bit = 1 << (number + if in_pipe { 16 } else { 0 });
                if seen & bit != 0 {
                    return Err(Error::Descriptor);
                }
                seen |= bit;
                if descriptor[3] & 3 != 2 {
                    continue;
                }
                if descriptor[4..6] != [0, 2] {
                    return Err(Error::Unsupported);
                }
                if in_pipe {
                    if input.replace(number).is_some() {
                        return Err(Error::Unsupported);
                    }
                } else {
                    *output.get_mut(outputs).ok_or(Error::Unsupported)? = number;
                    outputs += 1;
                }
            }
            _ => {}
        }
    }
    if outputs != output.len() {
        return Err(Error::Unsupported);
    }
    Ok(Endpoints {
        bulk_in: input.ok_or(Error::Unsupported)?,
        bulk_out: output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const STICK: [u8; 46] = [
        9, 2, 46, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 4, 255, 255, 255, 0, 7, 5, 0x81, 2, 0, 2, 0, 7,
        5, 2, 2, 0, 2, 0, 7, 5, 3, 2, 0, 2, 0, 7, 5, 0x84, 3, 64, 0, 1,
    ];

    #[test]
    fn picks_bulk_pipes_and_ignores_interrupt_pipe() {
        assert_eq!(
            endpoints(&STICK),
            Ok(Endpoints {
                bulk_in: 1,
                bulk_out: [2, 3]
            })
        );
    }

    #[test]
    fn rejects_truncation_and_duplicate_addresses() {
        assert_eq!(endpoints(&STICK[..45]), Err(Error::Descriptor));
        let mut bytes = STICK;
        bytes[41] = 0x81;
        assert_eq!(endpoints(&bytes), Err(Error::Descriptor));
    }

    #[test]
    fn does_not_use_endpoints_from_a_nondefault_alternate_setting() {
        let mut bytes = STICK;
        bytes[12] = 1;
        assert_eq!(endpoints(&bytes), Err(Error::Unsupported));
    }
}
