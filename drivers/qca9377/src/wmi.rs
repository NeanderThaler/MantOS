//! Generic WMI framing.
//!
//! The supplied ath10k sources contain several firmware WMI layouts. A firmware
//! WMI operation-version element is required before command-specific layouts can
//! be interpreted, so this module deliberately does not invent scan structures.

pub const HEADER_LEN: usize = 4;
pub const COMMAND_ID_MASK: u32 = 0x00ff_ffff;
pub const PLATFORM_PRIVATE_MASK: u32 = 0xff00_0000;
pub const PLATFORM_PRIVATE_SHIFT: u32 = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub id: u32,
    pub platform_private: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    TruncatedHeader,
    UnsupportedFirmwareVariant,
}

pub fn encode_command(id: u32, platform_private: u8, output: &mut [u8; HEADER_LEN]) {
    let raw = (id & COMMAND_ID_MASK) | ((platform_private as u32) << PLATFORM_PRIVATE_SHIFT);
    output.copy_from_slice(&raw.to_le_bytes());
}

pub fn parse_header(frame: &[u8]) -> Result<Header, Error> {
    if frame.len() < HEADER_LEN {
        return Err(Error::TruncatedHeader);
    }
    let raw = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    Ok(Header {
        id: raw & COMMAND_ID_MASK,
        platform_private: (raw >> PLATFORM_PRIVATE_SHIFT) as u8,
    })
}

pub fn command_payload(frame: &[u8]) -> Result<&[u8], Error> {
    parse_header(frame)?;
    Ok(&frame[HEADER_LEN..])
}

/// Events use the same generic 32-bit identifier header in this interface.
pub fn parse_event_header(frame: &[u8]) -> Result<Header, Error> {
    parse_header(frame)
}

pub fn event_payload(frame: &[u8]) -> Result<&[u8], Error> {
    command_payload(frame)
}

pub fn unsupported_firmware_variant() -> Error {
    Error::UnsupportedFirmwareVariant
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_header_uses_little_endian_and_private_bits() {
        let mut bytes = [0; HEADER_LEN];
        encode_command(0x12_3456, 0xab, &mut bytes);
        assert_eq!(bytes, [0x56, 0x34, 0x12, 0xab]);
        assert_eq!(
            parse_header(&bytes).unwrap(),
            Header {
                id: 0x12_3456,
                platform_private: 0xab
            }
        );
        assert_eq!(command_payload(&bytes).unwrap(), &[]);
    }

    #[test]
    fn short_headers_are_rejected() {
        assert_eq!(parse_header(&[1, 2, 3]), Err(Error::TruncatedHeader));
    }
}
