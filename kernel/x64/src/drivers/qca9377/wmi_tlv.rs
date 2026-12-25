//! WMI in the TLV layout of this firmware: a command or event is a 32-bit ID
//! followed by elements of a length, a tag and a value.

pub const INIT: u32 = 0x1;
pub const START_SCAN: u32 = 0x3001;
pub const SCAN_CHANNEL_LIST: u32 = 0x3003;
pub const VDEV_CREATE: u32 = 0x5001;

pub const SERVICE_READY_EVENT: u32 = 0x1;
pub const READY_EVENT: u32 = 0x2;
pub const SCAN_EVENT: u32 = 0x3001;
pub const MGMT_RX_EVENT: u32 = 0x7001;

pub const ARRAY_UINT32: u16 = 0x10;
pub const ARRAY_BYTE: u16 = 0x11;
pub const ARRAY_STRUCT: u16 = 0x12;
pub const ARRAY_FIXED_STRUCT: u16 = 0x13;
pub const TAG_SERVICE_READY: u16 = 0x20;
pub const TAG_READY: u16 = 0x23;
pub const TAG_SCAN_EVENT: u16 = 0x24;
pub const TAG_MGMT_RX: u16 = 0x2c;
pub const TAG_INIT: u16 = 0x4a;
pub const TAG_RESOURCE_CONFIG: u16 = 0x4b;
pub const TAG_START_SCAN: u16 = 0x4d;
pub const TAG_SCAN_CHANNEL_LIST: u16 = 0x4f;
pub const TAG_CHANNEL: u16 = 0x50;
pub const TAG_VDEV_CREATE: u16 = 0x56;

/// Writes a command into a fixed buffer. What does not fit is cut off, and
/// `finish` then says so.
pub struct Command<'a> {
    bytes: &'a mut [u8],
    length: usize,
}

impl<'a> Command<'a> {
    pub fn new(bytes: &'a mut [u8], id: u32) -> Self {
        let mut command = Self { bytes, length: 0 };
        command.word(id);
        command
    }

    pub fn raw(&mut self, data: &[u8]) {
        let end = self.length + data.len();
        if let Some(space) = self.bytes.get_mut(self.length..end) {
            space.copy_from_slice(data);
        }
        self.length = end;
    }

    pub fn word(&mut self, value: u32) {
        self.raw(&value.to_le_bytes());
    }

    pub fn words(&mut self, values: &[u32]) {
        for &value in values {
            self.word(value);
        }
    }

    /// A MAC address fills two words.
    pub fn address(&mut self, address: &[u8; 6]) {
        self.raw(address);
        self.raw(&[0; 2]);
    }

    /// The head of an element whose value of `length` bytes follows.
    pub fn element(&mut self, tag: u16, length: usize) {
        self.raw(&(length as u16).to_le_bytes());
        self.raw(&tag.to_le_bytes());
    }

    pub fn finish(self) -> Option<&'a [u8]> {
        let Self { bytes, length } = self;
        bytes.get(..length)
    }
}

/// The elements of an event, after its ID.
pub struct Elements<'a>(pub &'a [u8]);

impl<'a> Iterator for Elements<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let head = self.0.get(..4)?;
        let length = usize::from(u16::from_le_bytes([head[0], head[1]]));
        let tag = u16::from_le_bytes([head[2], head[3]]);
        let value = self.0.get(4..4 + length)?;
        self.0 = &self.0[4 + length..];
        Some((tag, value))
    }
}

/// The value of the first element with a tag.
pub fn find(elements: &[u8], tag: u16) -> Option<&[u8]> {
    Elements(elements).find(|element| element.0 == tag).map(|element| element.1)
}

/// The word at a word index of a value; 0 behind its end.
pub fn word(value: &[u8], index: usize) -> u32 {
    value
        .get(index * 4..index * 4 + 4)
        .map_or(0, |bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Whether the firmware offers a service; each word of the map holds four.
pub fn has_service(map: &[u8], service: usize) -> bool {
    word(map, service / 4) & 1 << (service % 4) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_read_back_as_elements() {
        let mut bytes = [0; 32];
        let mut command = Command::new(&mut bytes, VDEV_CREATE);
        command.element(TAG_VDEV_CREATE, 8);
        command.address(&[1, 2, 3, 4, 5, 6]);
        command.element(ARRAY_BYTE, 0);
        let sent = command.finish().unwrap();
        assert_eq!(word(sent, 0), VDEV_CREATE);
        assert_eq!(find(&sent[4..], TAG_VDEV_CREATE).unwrap(), [1, 2, 3, 4, 5, 6, 0, 0]);
        assert_eq!(find(&sent[4..], ARRAY_BYTE).unwrap(), []);
        assert_eq!(find(&sent[4..], TAG_CHANNEL), None);
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        let mut bytes = [0; 6];
        let mut command = Command::new(&mut bytes, INIT);
        command.word(1);
        assert_eq!(command.finish(), None);
    }

    #[test]
    fn services_use_four_bits_of_a_word() {
        let mut map = [0; 68];
        map[64] = 1 << 1;
        assert!(has_service(&map, 65));
        assert!(!has_service(&map, 64));
    }
}
