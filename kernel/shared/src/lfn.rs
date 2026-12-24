//! Allocation-free FAT directory-entry and long-file-name decoding.

/// Enough for 255 two-byte UTF-8 characters plus a terminator.
pub const NAME_CAPACITY: usize = 512;
pub const LFN_MAX_ENTRIES: usize = 20;
pub const LFN_CHARS_PER_ENTRY: usize = 13;

const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_LONG_NAME: u8 = 0x0f;
const LFN_MAX_CHARS: usize = LFN_MAX_ENTRIES * LFN_CHARS_PER_ENTRY;
const LFN_OFFSETS: [usize; LFN_CHARS_PER_ENTRY] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectoryEntryInfo {
    pub name: [u8; NAME_CAPACITY],
    pub name_len: usize,
    pub attributes: u8,
    pub first_cluster: u32,
    pub file_size: u32,
    pub modified_time: u64,
    pub has_long_name: bool,
}

impl DirectoryEntryInfo {
    pub const EMPTY: Self = Self {
        name: [0; NAME_CAPACITY],
        name_len: 0,
        attributes: 0,
        first_cluster: 0,
        file_size: 0,
        modified_time: 0,
        has_long_name: false,
    };
}

#[derive(Clone, Copy)]
pub struct DirectoryDecoder {
    chars: [u16; LFN_MAX_CHARS],
    checksum: u8,
    expected_sequence: u8,
    active: bool,
}

impl DirectoryDecoder {
    pub const fn new() -> Self {
        Self {
            chars: [0; LFN_MAX_CHARS],
            checksum: 0,
            expected_sequence: 0,
            active: false,
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.expected_sequence = 0;
        self.checksum = 0;
    }

    pub fn decode_entry(&mut self, entry: &[u8]) -> Option<DirectoryEntryInfo> {
        if entry.len() != 32 {
            self.reset();
            return None;
        }
        let first = entry[0];
        if first == 0x00 || first == 0xe5 {
            self.reset();
            return None;
        }
        let attributes = entry[11];
        if attributes == ATTR_LONG_NAME {
            self.process_lfn(entry);
            return None;
        }
        if attributes & ATTR_VOLUME_ID != 0 {
            self.reset();
            return None;
        }

        let (name, name_len, has_long_name) = self.take_name(entry);
        Some(DirectoryEntryInfo {
            name,
            name_len,
            attributes,
            first_cluster: directory_entry_cluster(entry),
            file_size: u32_at(entry, 28),
            modified_time: crate::time::fat_time(u16_at(entry, 24), u16_at(entry, 22)),
            has_long_name,
        })
    }

    fn process_lfn(&mut self, entry: &[u8]) {
        let sequence = entry[0];
        let ordinal = sequence & 0x1f;
        if ordinal == 0 || ordinal as usize > LFN_MAX_ENTRIES || sequence & 0xa0 != 0 {
            self.reset();
            return;
        }

        if sequence & 0x40 != 0 {
            self.reset();
            self.chars.fill(0);
            self.active = true;
            self.expected_sequence = ordinal;
            self.checksum = entry[13];
        } else if !self.active || ordinal != self.expected_sequence || entry[13] != self.checksum {
            self.reset();
            return;
        }

        let char_offset = (ordinal as usize - 1) * LFN_CHARS_PER_ENTRY;
        for (index, offset) in LFN_OFFSETS.iter().enumerate() {
            self.chars[char_offset + index] = u16_at(entry, *offset);
        }
        self.expected_sequence = ordinal - 1;
    }

    fn take_name(&mut self, short_entry: &[u8]) -> ([u8; NAME_CAPACITY], usize, bool) {
        let long_name = if self.active {
            self.finish_lfn(short_entry)
        } else {
            None
        };
        self.reset();
        match long_name {
            Some((name, name_len)) => (name, name_len, true),
            None => {
                let (name, name_len) = short_name_info(short_entry);
                (name, name_len, false)
            }
        }
    }

    fn finish_lfn(&self, short_entry: &[u8]) -> Option<([u8; NAME_CAPACITY], usize)> {
        if !self.active
            || self.expected_sequence != 0
            || self.checksum != short_name_checksum(&short_entry[..11])
        {
            return None;
        }

        let mut output = [0u8; NAME_CAPACITY];
        let mut output_length = 0usize;
        let mut index = 0usize;
        while index < LFN_MAX_CHARS {
            let first = self.chars[index];
            if first == 0 || first == 0xffff {
                break;
            }
            index += 1;
            let codepoint = if (0xd800..0xdc00).contains(&first) {
                if index >= LFN_MAX_CHARS {
                    return None;
                }
                let second = self.chars[index];
                if !(0xdc00..0xe000).contains(&second) {
                    return None;
                }
                index += 1;
                0x10000 + ((first as u32 - 0xd800) << 10) + (second as u32 - 0xdc00)
            } else if (0xdc00..0xe000).contains(&first) {
                return None;
            } else {
                first as u32
            };
            let character = core::char::from_u32(codepoint)?;
            let mut encoded = [0u8; 4];
            let bytes = character.encode_utf8(&mut encoded).as_bytes();
            if output_length + bytes.len() > NAME_CAPACITY {
                return None;
            }
            output[output_length..output_length + bytes.len()].copy_from_slice(bytes);
            output_length += bytes.len();
        }
        Some((output, output_length))
    }
}

fn short_name_info(entry: &[u8]) -> ([u8; NAME_CAPACITY], usize) {
    let mut name = [0u8; NAME_CAPACITY];
    let mut length = 0usize;
    let base_length = (0..8)
        .rev()
        .find(|index| entry[*index] != b' ')
        .map(|index| index + 1)
        .unwrap_or(0);
    let extension_length = (0..3)
        .rev()
        .find(|index| entry[8 + *index] != b' ')
        .map(|index| index + 1)
        .unwrap_or(0);

    for index in 0..base_length {
        name[length] = entry[index];
        length += 1;
    }
    if extension_length != 0 {
        name[length] = b'.';
        length += 1;
        for index in 0..extension_length {
            name[length] = entry[8 + index];
            length += 1;
        }
    }
    let nt = entry[12];
    for index in 0..base_length {
        if nt & 0x08 != 0 {
            name[index] = name[index].to_ascii_lowercase();
        }
    }
    if extension_length != 0 && nt & 0x10 != 0 {
        for index in 0..extension_length {
            let at = base_length + 1 + index;
            name[at] = name[at].to_ascii_lowercase();
        }
    }
    (name, length)
}

pub fn short_name_checksum(short_name: &[u8]) -> u8 {
    let mut checksum = 0u8;
    for byte in short_name {
        checksum = checksum.rotate_right(1).wrapping_add(*byte);
    }
    checksum
}

pub fn short_name(component: &str) -> Option<[u8; 11]> {
    let bytes = component.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let mut dot = None;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'.' {
            if dot.is_some() {
                return None;
            }
            dot = Some(index);
        }
    }

    let (base_length, extension_length) = match dot {
        Some(index) => (index, bytes.len() - index - 1),
        None => (bytes.len(), 0),
    };
    if base_length == 0
        || base_length > 8
        || extension_length > 3
        || (dot.is_some() && extension_length == 0)
    {
        return None;
    }

    let mut result = [b' '; 11];
    for index in 0..base_length {
        result[index] = valid_short_name_byte(bytes[index])?;
    }
    if let Some(index) = dot {
        for extension_index in 0..extension_length {
            result[8 + extension_index] =
                valid_short_name_byte(bytes[index + 1 + extension_index])?;
        }
    }
    Some(result)
}

/// Returns the number of on-disk long-name entries needed by `name`.
pub fn long_entry_count(name: &str) -> Option<usize> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
    {
        return None;
    }
    let units = name.encode_utf16().count();
    let entries = units / LFN_CHARS_PER_ENTRY + 1;
    if units == 0
        || units > 255
        || entries > LFN_MAX_ENTRIES
        || name.len() >= NAME_CAPACITY
    {
        return None;
    }
    if name.chars().any(|character| {
        character <= '\u{1f}'
            || matches!(character, '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|')
    }) {
        return None;
    }
    Some(entries)
}

/// Writes one long-name slot without keeping a UCS-2 copy of the name.
pub fn write_long_entry(
    name: &str,
    sequence: usize,
    total: usize,
    checksum: u8,
    entry: &mut [u8; 32],
) -> bool {
    if sequence == 0 || sequence > total || total > LFN_MAX_ENTRIES || entry.len() != 32 {
        return false;
    }
    entry.fill(0);
    entry[0] = sequence as u8 | if sequence == total { 0x40 } else { 0 };
    entry[11] = ATTR_LONG_NAME;
    entry[13] = checksum;
    let start = (sequence - 1) * LFN_CHARS_PER_ENTRY;
    let length = name.encode_utf16().count();
    let mut units = name.encode_utf16().skip(start);
    for (index, offset) in LFN_OFFSETS.iter().enumerate() {
        let value = units.next().unwrap_or(if start + index == length {
            0
        } else {
            0xffff
        });
        entry[*offset..*offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    true
}

/// Uppercases an 8.3 name and returns the NT case flags for all-lower names.
pub fn short_name_for_write(component: &str) -> Option<([u8; 11], u8)> {
    if !component.is_ascii() {
        return None;
    }
    let mut base_case = None;
    let mut extension_case = None;
    let mut dot = false;
    for byte in component.bytes() {
        if byte == b'.' {
            dot = true;
            continue;
        }
        let case = if byte.is_ascii_uppercase() {
            Some(false)
        } else if byte.is_ascii_lowercase() {
            Some(true)
        } else {
            None
        };
        if let Some(case) = case {
            let current = if dot { &mut extension_case } else { &mut base_case };
            if current.is_some_and(|old| old != case) {
                return None;
            }
            *current = Some(case);
        }
    }
    let mut name = short_name(component)?;
    for byte in &mut name {
        *byte = byte.to_ascii_uppercase();
    }
    let flags = (if base_case == Some(true) { 0x08 } else { 0 })
        | (if extension_case == Some(true) { 0x10 } else { 0 });
    Some((name, flags))
}

fn valid_short_name_byte(byte: u8) -> Option<u8> {
    if byte < 0x21 || byte > 0x7e {
        return None;
    }
    match byte {
        b'"' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'<' | b'=' | b'>' | b'?' | b'['
        | b'\\' | b']' | b'|' => None,
        _ => Some(byte),
    }
}

pub fn short_name_matches(entry_name: &[u8], wanted_name: &[u8; 11]) -> bool {
    entry_name.len() >= 11
        && entry_name[..11]
            .iter()
            .zip(wanted_name.iter())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

pub fn case_insensitive_eq(left: &str, right: &str) -> bool {
    left.chars()
        .flat_map(|character| character.to_lowercase())
        .eq(right.chars().flat_map(|character| character.to_lowercase()))
}

pub fn entry_matches(info: &DirectoryEntryInfo, component: &str, short_entry: &[u8]) -> bool {
    let name_matches = core::str::from_utf8(&info.name[..info.name_len])
        .map(|stored| case_insensitive_eq(stored, component))
        .unwrap_or(false);
    if info.has_long_name {
        // Its short name is taken as well, or two entries could get the same one.
        return name_matches
            || short_name(component).is_some_and(|wanted| short_name_matches(short_entry, &wanted));
    }

    name_matches
        || short_name(component)
            .as_ref()
            .map(|wanted| short_name_matches(short_entry, wanted))
            .unwrap_or(false)
}

fn directory_entry_cluster(entry: &[u8]) -> u32 {
    let high = u16_at(entry, 20) as u32;
    let low = u16_at(entry, 26) as u32;
    (high << 16) | low
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short_entry(name: &[u8; 11]) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[..11].copy_from_slice(name);
        entry[11] = 0x20;
        entry
    }

    fn lfn_entry(sequence: u8, checksum: u8, chars: [u16; 13]) -> [u8; 32] {
        let mut entry = [0u8; 32];
        entry[0] = sequence;
        entry[11] = ATTR_LONG_NAME;
        entry[13] = checksum;
        for (index, offset) in LFN_OFFSETS.iter().enumerate() {
            let value = chars[index].to_le_bytes();
            entry[*offset] = value[0];
            entry[*offset + 1] = value[1];
        }
        entry
    }

    fn ascii_chars(text: &str) -> [u16; 13] {
        let mut chars = [0u16; 13];
        for (index, byte) in text.bytes().enumerate() {
            if index < chars.len() {
                chars[index] = byte as u16;
            }
        }
        chars
    }

    #[test]
    fn decodes_long_name_case_insensitively() {
        let short = short_entry(b"HELLO   TXT");
        let checksum = short_name_checksum(&short[..11]);
        let mut decoder = DirectoryDecoder::new();
        assert!(decoder
            .decode_entry(&lfn_entry(0x41, checksum, ascii_chars("hello.txt")))
            .is_none());
        let info = decoder.decode_entry(&short).unwrap();
        assert_eq!(&info.name[..info.name_len], b"hello.txt");
        assert!(info.has_long_name);
        assert!(entry_matches(&info, "hello.txt", &short[..11]));
        assert!(entry_matches(&info, "HELLO.TXT", &short[..11]));
    }

    #[test]
    fn decodes_multiple_long_name_entries() {
        let text = "long-file-name.txt";
        let short = short_entry(b"LONGFI~1TXT");
        let checksum = short_name_checksum(&short[..11]);
        let mut first = [0u16; 13];
        let mut second = [0u16; 13];
        for (index, byte) in text.bytes().enumerate() {
            if index < 13 {
                first[index] = byte as u16;
            } else {
                second[index - 13] = byte as u16;
            }
        }
        let mut decoder = DirectoryDecoder::new();
        assert!(decoder
            .decode_entry(&lfn_entry(0x42, checksum, second))
            .is_none());
        assert!(decoder
            .decode_entry(&lfn_entry(0x01, checksum, first))
            .is_none());
        let info = decoder.decode_entry(&short).unwrap();
        assert_eq!(&info.name[..info.name_len], text.as_bytes());
    }

    #[test]
    fn bad_checksum_falls_back_to_exact_short_name() {
        let short = short_entry(b"HELLO   TXT");
        let mut decoder = DirectoryDecoder::new();
        assert!(decoder
            .decode_entry(&lfn_entry(0x41, 0, ascii_chars("hello.txt")))
            .is_none());
        let info = decoder.decode_entry(&short).unwrap();
        assert_eq!(&info.name[..info.name_len], b"HELLO.TXT");
        assert!(!info.has_long_name);
        assert!(entry_matches(&info, "HELLO.TXT", &short[..11]));
        assert!(entry_matches(&info, "hello.txt", &short[..11]));
    }

    #[test]
    fn short_names_match_ascii_case_insensitively() {
        let wanted = short_name("hello.txt").unwrap();
        assert!(short_name_matches(b"hello   txt", &wanted));
        assert!(short_name_matches(b"HELLO   TXT", &wanted));
        assert!(short_name_matches(b"HeLlO   TxT", &wanted));
    }
}
