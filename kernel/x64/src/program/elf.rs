const ELF_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: u16 = 56;
const MAX_LOAD_SEGMENTS: usize = 8;

const ELF_CLASS_64: u8 = 2;
const ELF_DATA_LITTLE_ENDIAN: u8 = 1;
const EV_CURRENT: u32 = 1;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PF_X: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProgramSegment {
    pub vaddr: u64,
    pub mem_size: u64,
    pub file_offset: u64,
    pub file_size: u64,
    pub flags: u32,
}

impl ProgramSegment {
    const EMPTY: Self = Self {
        vaddr: 0,
        mem_size: 0,
        file_offset: 0,
        file_size: 0,
        flags: 0,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ElfImage {
    pub entry: u64,
    pub segments: [ProgramSegment; 8],
    pub segment_count: usize,
}

pub fn parse_elf64(bytes: &[u8]) -> Option<ElfImage> {
    if bytes.len() < ELF_HEADER_SIZE || bytes.get(0..4)? != b"\x7fELF" {
        return None;
    }
    if bytes[4] != ELF_CLASS_64
        || bytes[5] != ELF_DATA_LITTLE_ENDIAN
        || bytes[6] != 1
        || u16_at(bytes, 16)? != ET_EXEC
        || u16_at(bytes, 18)? != EM_X86_64
        || u32_at(bytes, 20)? != EV_CURRENT
    {
        return None;
    }

    let entry = u64_at(bytes, 24)?;
    let program_offset = u64_at(bytes, 32)?;
    let program_entry_size = u16_at(bytes, 54)?;
    let program_count = u16_at(bytes, 56)?;
    if program_entry_size < PROGRAM_HEADER_SIZE {
        return None;
    }

    let table_size = (program_entry_size as u64).checked_mul(program_count as u64)?;
    let table_end = program_offset.checked_add(table_size)?;
    if table_end > bytes.len() as u64 {
        return None;
    }
    let table_start = usize::try_from(program_offset).ok()?;
    let entry_size = usize::from(program_entry_size);

    let mut segments = [ProgramSegment::EMPTY; MAX_LOAD_SEGMENTS];
    let mut segment_count = 0;
    for index in 0..usize::from(program_count) {
        let relative_offset = index.checked_mul(entry_size)?;
        let header_offset = table_start.checked_add(relative_offset)?;
        let header_end = header_offset.checked_add(usize::from(PROGRAM_HEADER_SIZE))?;
        let header = bytes.get(header_offset..header_end)?;

        let segment_type = u32_at(header, 0)?;
        if segment_type == PT_DYNAMIC || segment_type == PT_INTERP {
            return None;
        }
        if segment_type != PT_LOAD {
            continue;
        }
        if segment_count == MAX_LOAD_SEGMENTS {
            return None;
        }

        let file_offset = u64_at(header, 8)?;
        let vaddr = u64_at(header, 16)?;
        let file_size = u64_at(header, 32)?;
        let mem_size = u64_at(header, 40)?;
        let file_end = file_offset.checked_add(file_size)?;
        if file_end > bytes.len() as u64 || mem_size < file_size {
            return None;
        }
        let segment_end = vaddr.checked_add(mem_size)?;
        for previous in &segments[..segment_count] {
            if previous.mem_size == 0 || mem_size == 0 {
                continue;
            }
            let previous_end = previous.vaddr.checked_add(previous.mem_size)?;
            if vaddr < previous_end && previous.vaddr < segment_end {
                return None;
            }
        }

        segments[segment_count] = ProgramSegment {
            vaddr,
            mem_size,
            file_offset,
            file_size,
            flags: u32_at(header, 4)?,
        };
        segment_count += 1;
    }

    let entry_is_executable = segments[..segment_count].iter().any(|segment| {
        segment.flags & PF_X != 0
            && entry >= segment.vaddr
            && entry - segment.vaddr < segment.mem_size
    });
    if !entry_is_executable {
        return None;
    }

    Some(ElfImage {
        entry,
        segments,
        segment_count,
    })
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    let end = offset.checked_add(N)?;
    let mut result = [0; N];
    result.copy_from_slice(bytes.get(offset..end)?);
    Some(result)
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(read_array(bytes, offset)?))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn u64_at(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(read_array(bytes, offset)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE_SIZE: usize = 1024;
    const PROGRAM_OFFSET: usize = ELF_HEADER_SIZE;

    fn image(program_count: usize) -> [u8; IMAGE_SIZE] {
        let mut bytes = [0; IMAGE_SIZE];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = ELF_CLASS_64;
        bytes[5] = ELF_DATA_LITTLE_ENDIAN;
        bytes[6] = 1;
        put_u16(&mut bytes, 16, ET_EXEC);
        put_u16(&mut bytes, 18, EM_X86_64);
        put_u32(&mut bytes, 20, EV_CURRENT);
        put_u64(&mut bytes, 24, 0x0040_0000);
        put_u64(&mut bytes, 32, PROGRAM_OFFSET as u64);
        put_u16(&mut bytes, 52, ELF_HEADER_SIZE as u16);
        put_u16(&mut bytes, 54, PROGRAM_HEADER_SIZE);
        put_u16(&mut bytes, 56, program_count as u16);

        for index in 0..program_count {
            let header = PROGRAM_OFFSET + index * usize::from(PROGRAM_HEADER_SIZE);
            put_u32(&mut bytes, header, PT_LOAD);
            put_u32(&mut bytes, header + 4, if index == 0 { 5 } else { 4 });
            put_u64(&mut bytes, header + 8, (256 + index * 16) as u64);
            put_u64(
                &mut bytes,
                header + 16,
                0x0040_0000 + (index * 0x1000) as u64,
            );
            put_u64(&mut bytes, header + 32, 4);
            put_u64(&mut bytes, header + 40, 8);
            put_u64(&mut bytes, header + 48, 0x1000);
        }
        bytes
    }

    #[test]
    fn parses_load_segments() {
        let bytes = image(2);
        let parsed = parse_elf64(&bytes).unwrap();

        assert_eq!(parsed.entry, 0x0040_0000);
        assert_eq!(parsed.segment_count, 2);
        assert_eq!(
            parsed.segments[0],
            ProgramSegment {
                vaddr: 0x0040_0000,
                mem_size: 8,
                file_offset: 256,
                file_size: 4,
                flags: 5,
            }
        );
        assert_eq!(parsed.segments[1].vaddr, 0x0040_1000);
        assert_eq!(parsed.segments[1].flags, 4);
    }

    #[test]
    fn rejects_invalid_elf_headers() {
        let mut bytes = image(1);
        bytes[0] = 0;
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        bytes[4] = 1;
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        bytes[5] = 2;
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        bytes[6] = 0;
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u16(&mut bytes, 16, 3);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u16(&mut bytes, 18, 40);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u32(&mut bytes, 20, 0);
        assert!(parse_elf64(&bytes).is_none());
    }

    #[test]
    fn rejects_out_of_bounds_program_headers() {
        let mut bytes = image(1);
        put_u64(&mut bytes, 32, u64::MAX);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u64(&mut bytes, 32, IMAGE_SIZE as u64);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u16(&mut bytes, 54, PROGRAM_HEADER_SIZE - 1);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u16(&mut bytes, 56, 100);
        assert!(parse_elf64(&bytes).is_none());
    }

    #[test]
    fn accepts_extended_program_header_entries() {
        let mut bytes = image(1);
        put_u16(&mut bytes, 54, PROGRAM_HEADER_SIZE + 8);
        assert!(parse_elf64(&bytes).is_some());
    }

    #[test]
    fn rejects_invalid_load_segments() {
        let mut bytes = image(1);
        put_u64(&mut bytes, PROGRAM_OFFSET + 8, u64::MAX);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u64(&mut bytes, PROGRAM_OFFSET + 8, IMAGE_SIZE as u64 - 3);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(1);
        put_u64(&mut bytes, PROGRAM_OFFSET + 40, 3);
        assert!(parse_elf64(&bytes).is_none());
    }

    #[test]
    fn rejects_entry_outside_executable_segments() {
        let mut bytes = image(2);
        put_u64(&mut bytes, 24, 0x0040_2000);
        assert!(parse_elf64(&bytes).is_none());

        let mut bytes = image(2);
        put_u64(&mut bytes, 24, 0x0040_1000);
        assert!(parse_elf64(&bytes).is_none());
    }

    #[test]
    fn rejects_dynamic_and_interpreter_segments() {
        for segment_type in [PT_DYNAMIC, PT_INTERP] {
            let mut bytes = image(1);
            put_u32(&mut bytes, PROGRAM_OFFSET, segment_type);
            assert!(parse_elf64(&bytes).is_none());
        }
    }

    #[test]
    fn rejects_overlapping_load_segments() {
        let mut bytes = image(2);
        put_u64(&mut bytes, PROGRAM_OFFSET + 56 + 16, 0x0040_0004);
        assert!(parse_elf64(&bytes).is_none());
    }

    #[test]
    fn enforces_load_segment_capacity() {
        let bytes = image(MAX_LOAD_SEGMENTS);
        assert_eq!(
            parse_elf64(&bytes).unwrap().segment_count,
            MAX_LOAD_SEGMENTS
        );

        let bytes = image(MAX_LOAD_SEGMENTS + 1);
        assert!(parse_elf64(&bytes).is_none());
    }

    #[test]
    fn ignores_non_load_segments() {
        let mut bytes = image(MAX_LOAD_SEGMENTS + 1);
        let last = PROGRAM_OFFSET + MAX_LOAD_SEGMENTS * usize::from(PROGRAM_HEADER_SIZE);
        put_u32(&mut bytes, last, 4);
        put_u64(&mut bytes, last + 8, u64::MAX);
        put_u64(&mut bytes, last + 32, u64::MAX);
        put_u64(&mut bytes, last + 40, 0);

        let parsed = parse_elf64(&bytes).unwrap();
        assert_eq!(parsed.segment_count, MAX_LOAD_SEGMENTS);
    }

    fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
}
