//! What USB controllers of all kernels share.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    Timeout = 0,
    Disconnected = 1,
    Stall = 2,
    Transfer = 3,
    Descriptor = 4,
    Unsupported = 5,
    Buffer = 6,
    Link = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
}

impl Setup {
    pub fn bytes(self, length: u16) -> [u8; 8] {
        let [vl, vh] = self.value.to_le_bytes();
        let [il, ih] = self.index.to_le_bytes();
        let [ll, lh] = length.to_le_bytes();
        [self.request_type, self.request, vl, vh, il, ih, ll, lh]
    }
}

/// The fixed fields of a USB device descriptor.
///
/// This decodes the layout only. Descriptor acceptance and speed policy remain
/// with each controller.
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
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() != 18 {
            return Err(Error::Descriptor);
        }
        Ok(Self {
            usb: u16::from_le_bytes([bytes[2], bytes[3]]),
            class: bytes[4],
            subclass: bytes[5],
            protocol: bytes[6],
            ep0_max_packet: bytes[7],
            vendor: u16::from_le_bytes([bytes[8], bytes[9]]),
            product: u16::from_le_bytes([bytes[10], bytes[11]]),
            configurations: bytes[17],
        })
    }
}

/// The length-bounded descriptors in one configuration body.
///
/// Interface and endpoint policy stays with the caller. Only the framing that
/// every descriptor parser needs is checked here.
pub struct Descriptors<'a> {
    remaining: &'a [u8],
}

impl<'a> Descriptors<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }
}

impl<'a> Iterator for Descriptors<'a> {
    type Item = Result<&'a [u8], Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining.is_empty() {
            return None;
        }
        let length = usize::from(self.remaining[0]);
        if length < 2 || length > self.remaining.len() {
            self.remaining = &[];
            return Some(Err(Error::Descriptor));
        }
        let (descriptor, rest) = self.remaining.split_at(length);
        self.remaining = rest;
        Some(Ok(descriptor))
    }
}

/// The speed classes for which the bulk packet rules are shared.
/// Targets decode their own speed representation into this enum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BulkSpeed {
    Full,
    High,
    SuperSpeed,
    Unsupported,
}

pub fn valid_bulk_packet(packet: u16, speed: BulkSpeed) -> bool {
    match speed {
        BulkSpeed::Full => matches!(packet, 8 | 16 | 32 | 64),
        BulkSpeed::High => packet == 512,
        BulkSpeed::SuperSpeed => packet == 1024,
        BulkSpeed::Unsupported => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_descriptor_decodes_its_fixed_layout() {
        let bytes = [
            18, 1, 0x10, 1, 3, 2, 1, 64, 0x24, 4, 0x01, 0x00, 0, 1, 0, 0, 0, 1,
        ];
        assert_eq!(
            DeviceDescriptor::from_bytes(&bytes),
            Ok(DeviceDescriptor {
                usb: 0x0110,
                class: 3,
                subclass: 2,
                protocol: 1,
                ep0_max_packet: 64,
                vendor: 0x0424,
                product: 1,
                configurations: 1,
            })
        );
        assert_eq!(
            DeviceDescriptor::from_bytes(&bytes[..17]),
            Err(Error::Descriptor)
        );
        let mut longer = [0; 19];
        longer[..18].copy_from_slice(&bytes);
        assert_eq!(
            DeviceDescriptor::from_bytes(&longer),
            Err(Error::Descriptor)
        );
    }

    #[test]
    fn descriptor_framing_accepts_whole_descriptors() {
        let bytes = [9, 4, 0, 0, 1, 0xff, 0, 0, 0, 7, 5, 0x81, 2, 0, 2, 0];
        let mut descriptors = Descriptors::new(&bytes);
        assert_eq!(descriptors.next().unwrap().unwrap(), &bytes[..9]);
        assert_eq!(descriptors.next().unwrap().unwrap(), &bytes[9..]);
        assert!(descriptors.next().is_none());
        assert!(Descriptors::new(&[]).next().is_none());
    }

    #[test]
    fn descriptor_framing_rejects_truncation_and_zero_lengths() {
        for bytes in [&[0, 5][..], &[1, 5][..], &[4, 5, 0][..]] {
            let mut descriptors = Descriptors::new(bytes);
            assert_eq!(descriptors.next(), Some(Err(Error::Descriptor)));
            assert!(descriptors.next().is_none());
        }
        let mut descriptors = Descriptors::new(&[2, 5, 0]);
        assert!(descriptors.next().unwrap().is_ok());
        assert_eq!(descriptors.next(), Some(Err(Error::Descriptor)));
    }

    #[test]
    fn bulk_packet_rules_keep_the_speed_policies_separate() {
        for packet in [8, 16, 32, 64] {
            assert!(valid_bulk_packet(packet, BulkSpeed::Full));
        }
        assert!(!valid_bulk_packet(512, BulkSpeed::Full));
        assert!(valid_bulk_packet(512, BulkSpeed::High));
        assert!(!valid_bulk_packet(64, BulkSpeed::High));
        assert!(valid_bulk_packet(1024, BulkSpeed::SuperSpeed));
        assert!(!valid_bulk_packet(512, BulkSpeed::SuperSpeed));
        assert!(!valid_bulk_packet(8, BulkSpeed::Unsupported));
    }
}
