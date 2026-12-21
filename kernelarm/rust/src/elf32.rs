const ELF_HEADER_SIZE: usize = 52;
const PROGRAM_HEADER_SIZE: u16 = 32;

pub const MAX_LOAD_SEGMENTS: usize = 8;

const ELF_CLASS_32: u8 = 1;
const ELF_DATA_LITTLE_ENDIAN: u8 = 1;
const EV_CURRENT: u32 = 1;
const ET_EXEC: u16 = 2;
const EM_ARM: u16 = 40;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PF_X: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProgramSegment {
    pub vaddr: u32,
    pub mem_size: u32,
    pub file_offset: u32,
    pub file_size: u32,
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
    pub entry: u32,
    pub segments: [ProgramSegment; MAX_LOAD_SEGMENTS],
    pub segment_count: usize,
}

pub fn parse_elf32(bytes: &[u8]) -> Option<ElfImage> {
    if bytes.len() < ELF_HEADER_SIZE || bytes.get(0..4)? != b"\x7fELF" {
        return None;
    }
    if bytes[4] != ELF_CLASS_32
        || bytes[5] != ELF_DATA_LITTLE_ENDIAN
        || bytes[6] != 1
        || u16_at(bytes, 16)? != ET_EXEC
        || u16_at(bytes, 18)? != EM_ARM
        || u32_at(bytes, 20)? != EV_CURRENT
        || u16_at(bytes, 40)? != ELF_HEADER_SIZE as u16
    {
        return None;
    }

    let entry = u32_at(bytes, 24)?;
    let program_offset = u32_at(bytes, 28)?;
    let program_entry_size = u16_at(bytes, 42)?;
    let program_count = u16_at(bytes, 44)?;
    if program_entry_size < PROGRAM_HEADER_SIZE {
        return None;
    }

    let table_size = (program_entry_size as u32).checked_mul(program_count as u32)?;
    let table_end = program_offset.checked_add(table_size)?;
    if table_end as u64 > bytes.len() as u64 {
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

        let file_offset = u32_at(header, 4)?;
        let vaddr = u32_at(header, 8)?;
        let file_size = u32_at(header, 16)?;
        let mem_size = u32_at(header, 20)?;
        let file_end = file_offset.checked_add(file_size)?;
        if file_end as u64 > bytes.len() as u64 || mem_size < file_size {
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
            flags: u32_at(header, 24)?,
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
