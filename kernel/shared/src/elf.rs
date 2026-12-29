//! Checks program files in the ELF format, for 32-bit and 64-bit processors.

use crate::pages::PAGE_SIZE;

const ELF64_HEADER_SIZE: usize = 64;
const ELF32_HEADER_SIZE: usize = 52;
const ELF64_PROGRAM_HEADER_SIZE: u16 = 56;
const ELF32_PROGRAM_HEADER_SIZE: u16 = 32;

pub const MAX_LOAD_SEGMENTS: usize = 8;

const ELF_CLASS_32: u8 = 1;
const ELF_CLASS_64: u8 = 2;
const ELF_DATA_LITTLE_ENDIAN: u8 = 1;
const EV_CURRENT: u32 = 1;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const EM_ARM: u16 = 40;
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
    pub const EMPTY: Self = Self {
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
    pub segments: [ProgramSegment; MAX_LOAD_SEGMENTS],
    pub segment_count: usize,
}

impl ElfImage {
    fn used_segments(&self) -> impl Iterator<Item = &ProgramSegment> {
        self.segments[..self.segment_count].iter().filter(|segment| segment.mem_size != 0)
    }

    /// Whether the program uses only addresses from `start` up to `end`.
    pub fn lies_within(&self, start: u64, end: u64) -> bool {
        self.used_segments().all(|segment| {
            let segment_end = segment.vaddr.checked_add(segment.mem_size);
            segment.vaddr >= start && segment_end.is_some_and(|segment_end| segment_end <= end)
        })
    }

    /// What the segments in a page allow together, or `None` if it is unused.
    pub fn page_flags(&self, page: u64) -> Option<u32> {
        self.used_segments()
            .filter(|segment| {
                segment.vaddr < page + PAGE_SIZE && page < segment.vaddr + segment.mem_size
            })
            .map(|segment| segment.flags)
            .reduce(|all, flags| all | flags)
    }

    /// Copies what the file has for a page of zeros.
    pub fn fill_page(&self, file: &[u8], page: u64, output: &mut [u8]) {
        for segment in self.used_segments() {
            let start = segment.vaddr.max(page);
            let end = (segment.vaddr + segment.file_size).min(page + output.len() as u64);
            if start < end {
                let source = (segment.file_offset + start - segment.vaddr) as usize;
                let (target, length) = ((start - page) as usize, (end - start) as usize);
                output[target..target + length].copy_from_slice(&file[source..source + length]);
            }
        }
    }
}

/// Scratch storage for the streaming parser. It fits into one page.
#[repr(C)]
pub struct StreamBuffers {
    header: [u8; ELF64_HEADER_SIZE],
    table: [u8; MAX_LOAD_SEGMENTS * ELF64_PROGRAM_HEADER_SIZE as usize],
    program: [u8; ELF64_PROGRAM_HEADER_SIZE as usize],
}

impl StreamBuffers {
    pub const fn new() -> Self {
        Self {
            header: [0; ELF64_HEADER_SIZE],
            table: [0; MAX_LOAD_SEGMENTS * ELF64_PROGRAM_HEADER_SIZE as usize],
            program: [0; ELF64_PROGRAM_HEADER_SIZE as usize],
        }
    }
}

/// Reads an ELF image piece by piece, without a buffer for it: `fill` gets the address
/// of a prepared page and passes its memory, still zero, to the given function.
/// The caller supplies the file length, or a ceiling known to be at least the length.
pub fn load_stream(
    read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
    image_start: u64,
    image_end: u64,
    large_start: u64,
    max_image_bytes: u64,
    prepare: impl FnMut(u64, u32) -> bool,
    fill: impl FnMut(u64, &mut dyn FnMut(&mut [u8]) -> bool) -> bool,
) -> Option<ElfImage> {
    load_stream_with_length(
        read,
        max_image_bytes,
        image_start,
        image_end,
        large_start,
        max_image_bytes,
        prepare,
        fill,
    )
}

/// As [`load_stream`], but also rejects files larger than the image limit.
#[inline(never)]
pub fn load_stream_with_length(
    read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
    file_length: u64,
    image_start: u64,
    image_end: u64,
    large_start: u64,
    max_image_bytes: u64,
    prepare: impl FnMut(u64, u32) -> bool,
    fill: impl FnMut(u64, &mut dyn FnMut(&mut [u8]) -> bool) -> bool,
) -> Option<ElfImage> {
    let mut buffers = StreamBuffers::new();
    load_stream_with_length_scratch(
        read, file_length, image_start, image_end, large_start, max_image_bytes,
        prepare, fill, &mut buffers,
    )
}

/// Streaming parser with caller-owned scratch storage.
#[inline(never)]
pub fn load_stream_with_length_scratch(
    mut read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
    file_length: u64,
    image_start: u64,
    image_end: u64,
    large_start: u64,
    max_image_bytes: u64,
    mut prepare: impl FnMut(u64, u32) -> bool,
    mut fill: impl FnMut(u64, &mut dyn FnMut(&mut [u8]) -> bool) -> bool,
    buffers: &mut StreamBuffers,
) -> Option<ElfImage> {
    if file_length > max_image_bytes {
        return None;
    }
    let header = &mut buffers.header;
    let length = read(0, header)?;
    let class = *header.get(4)?;
    let layout = match class {
        ELF_CLASS_64 => &ELF64_LAYOUT,
        ELF_CLASS_32 => &ELF32_LAYOUT,
        _ => return None,
    };
    if length < layout.header_size {
        return None;
    }
    let program_offset = read_word(header, layout.program_offset, class)?;
    let entry_size = u16_at(header, layout.program_entry_size_offset)? as usize;
    let count = u16_at(header, layout.program_count_offset)? as usize;
    if entry_size < usize::from(layout.program_header_size) {
        return None;
    }
    let table_size = entry_size.checked_mul(count)?;
    let table_end = usize::try_from(program_offset).ok()?.checked_add(table_size)?;
    if table_end > 4096 || table_end < layout.header_size {
        return None;
    }
    let program_header_size = usize::from(layout.program_header_size);
    let table_bytes = &mut buffers.table;
    let mut load_count = 0usize;
    for index in 0..count {
        let relative = u64::try_from(index.checked_mul(entry_size)?).ok()?;
        let offset = program_offset.checked_add(relative)?;
        if offset > file_length {
            return None;
        }
        let program_header = &mut buffers.program;
        let header_length = read(offset, &mut program_header[..program_header_size])?;
        if header_length != program_header_size {
            return None;
        }
        let segment_type = u32_at(program_header, 0)?;
        if segment_type == PT_DYNAMIC || segment_type == PT_INTERP {
            return None;
        }
        if segment_type == PT_LOAD {
            if load_count == MAX_LOAD_SEGMENTS {
                return None;
            }
            let start = load_count * program_header_size;
            table_bytes[start..start + program_header_size]
                .copy_from_slice(&program_header[..program_header_size]);
            load_count += 1;
        }
    }
    header[layout.program_entry_size_offset..layout.program_entry_size_offset + 2]
        .copy_from_slice(&layout.program_header_size.to_le_bytes());
    header[layout.program_count_offset..layout.program_count_offset + 2]
        .copy_from_slice(&(load_count as u16).to_le_bytes());
    let table_size = load_count * usize::from(layout.program_header_size);
    let image = match class {
        ELF_CLASS_64 => parse_elf64_header(header, &table_bytes[..table_size], file_length),
        ELF_CLASS_32 => parse_elf32_header(header, &table_bytes[..table_size], file_length),
        _ => None,
    }?;
    let memory_bytes = image.used_segments().try_fold(0u64, |total, segment| {
        total.checked_add(segment.mem_size)
    })?;
    if memory_bytes > max_image_bytes {
        return None;
    }
    let small = image.lies_within(image_start, image_end);
    let large = image.lies_within(large_start, large_start + max_image_bytes);
    if !small && !large {
        return None;
    }
    for segment in image.used_segments() {
        let segment_end = segment.vaddr + segment.mem_size;
        let mut page = segment.vaddr & !(PAGE_SIZE - 1);
        while page < segment_end {
            if !prepare(page, image.page_flags(page).unwrap_or(segment.flags)) {
                return None;
            }
            page += PAGE_SIZE;
        }
    }
    for segment in image.used_segments() {
        let file_end = segment.vaddr + segment.file_size;
        let mut address = segment.vaddr;
        while address < file_end {
            let page = address & !(PAGE_SIZE - 1);
            let end = file_end.min(page + PAGE_SIZE);
            let offset = segment.file_offset + (address - segment.vaddr);
            let part = (address - page) as usize..(end - page) as usize;
            if !fill(page, &mut |bytes| read(offset, &mut bytes[part.clone()]) == Some(part.len())) {
                return None;
            }
            address = end;
        }
    }
    Some(image)
}

#[derive(Clone, Copy)]
struct ElfLayout {
    class: u8,
    machine: u16,
    header_size: usize,
    header_size_offset: usize,
    program_header_size: u16,
    entry_offset: usize,
    program_offset: usize,
    program_entry_size_offset: usize,
    program_count_offset: usize,
    file_offset: usize,
    vaddr_offset: usize,
    file_size_offset: usize,
    mem_size_offset: usize,
    flags_offset: usize,
}

const ELF64_LAYOUT: ElfLayout = ElfLayout {
    class: ELF_CLASS_64,
    machine: EM_X86_64,
    header_size: ELF64_HEADER_SIZE,
    header_size_offset: 52,
    program_header_size: ELF64_PROGRAM_HEADER_SIZE,
    entry_offset: 24,
    program_offset: 32,
    program_entry_size_offset: 54,
    program_count_offset: 56,
    file_offset: 8,
    vaddr_offset: 16,
    file_size_offset: 32,
    mem_size_offset: 40,
    flags_offset: 4,
};

const ELF32_LAYOUT: ElfLayout = ElfLayout {
    class: ELF_CLASS_32,
    machine: EM_ARM,
    header_size: ELF32_HEADER_SIZE,
    header_size_offset: 40,
    program_header_size: ELF32_PROGRAM_HEADER_SIZE,
    entry_offset: 24,
    program_offset: 28,
    program_entry_size_offset: 42,
    program_count_offset: 44,
    file_offset: 4,
    vaddr_offset: 8,
    file_size_offset: 16,
    mem_size_offset: 20,
    flags_offset: 24,
};

pub fn parse_elf64(bytes: &[u8]) -> Option<ElfImage> {
    parse(bytes, &ELF64_LAYOUT, bytes.len() as u64)
}

pub fn parse_elf32(bytes: &[u8]) -> Option<ElfImage> {
    parse(bytes, &ELF32_LAYOUT, bytes.len() as u64)
}

/// Parses an ELF header and its program-header table without the file body.
pub fn parse_elf64_header(
    header: &[u8],
    table: &[u8],
    file_length: u64,
) -> Option<ElfImage> {
    parse_parts(header, table, &ELF64_LAYOUT, file_length)
}

/// Parses an ELF32 header and its program-header table without the file body.
pub fn parse_elf32_header(
    header: &[u8],
    table: &[u8],
    file_length: u64,
) -> Option<ElfImage> {
    parse_parts(header, table, &ELF32_LAYOUT, file_length)
}

fn parse(bytes: &[u8], layout: &ElfLayout, file_size: u64) -> Option<ElfImage> {
    let program_offset = read_word(bytes, layout.program_offset, layout.class)? as usize;
    let entry_size = usize::from(u16_at(bytes, layout.program_entry_size_offset)?);
    let count = usize::from(u16_at(bytes, layout.program_count_offset)?);
    let table_size = entry_size.checked_mul(count)?;
    let table_end = program_offset.checked_add(table_size)?;
    let table = bytes.get(program_offset..table_end)?;
    parse_parts(bytes, table, layout, file_size)
}

fn parse_parts(
    bytes: &[u8],
    table: &[u8],
    layout: &ElfLayout,
    file_length: u64,
) -> Option<ElfImage> {
    if bytes.len() < layout.header_size || bytes.get(0..4)? != b"\x7fELF" {
        return None;
    }
    if bytes[4] != layout.class
        || bytes[5] != ELF_DATA_LITTLE_ENDIAN
        || bytes[6] != 1
        || u16_at(bytes, 16)? != ET_EXEC
        || u16_at(bytes, 18)? != layout.machine
        || u32_at(bytes, 20)? != EV_CURRENT
    {
        return None;
    }
    if layout.class == ELF_CLASS_32
        && u16_at(bytes, layout.header_size_offset)?
            != u16::try_from(layout.header_size).ok()?
    {
        return None;
    }

    let entry = read_word(bytes, layout.entry_offset, layout.class)?;
    let program_entry_size = u16_at(bytes, layout.program_entry_size_offset)?;
    let program_count = u16_at(bytes, layout.program_count_offset)?;
    if program_entry_size < layout.program_header_size {
        return None;
    }

    let table_size = u64::from(program_entry_size)
        .checked_mul(u64::from(program_count))?;
    if table.len() < table_size as usize {
        return None;
    }
    let entry_size = usize::from(program_entry_size);

    let mut segments = [ProgramSegment::EMPTY; MAX_LOAD_SEGMENTS];
    let mut segment_count = 0;
    for index in 0..usize::from(program_count) {
        let relative_offset = index.checked_mul(entry_size)?;
        let header_offset = relative_offset.checked_add(0)?;
        let header_end = header_offset.checked_add(usize::from(layout.program_header_size))?;
        let header = table.get(header_offset..header_end)?;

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

        let file_offset = read_word(header, layout.file_offset, layout.class)?;
        let vaddr = read_word(header, layout.vaddr_offset, layout.class)?;
        let file_size = read_word(header, layout.file_size_offset, layout.class)?;
        let mem_size = read_word(header, layout.mem_size_offset, layout.class)?;
        let file_end = checked_add(file_offset, file_size, layout.class)?;
        if file_end > file_length || mem_size < file_size {
            return None;
        }
        let segment_end = checked_add(vaddr, mem_size, layout.class)?;
        for previous in &segments[..segment_count] {
            if previous.mem_size == 0 || mem_size == 0 {
                continue;
            }
            let previous_end = checked_add(
                previous.vaddr,
                previous.mem_size,
                layout.class,
            )?;
            if vaddr < previous_end && previous.vaddr < segment_end {
                return None;
            }
        }

        segments[segment_count] = ProgramSegment {
            vaddr,
            mem_size,
            file_offset,
            file_size,
            flags: u32_at(header, layout.flags_offset)?,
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

fn checked_add(left: u64, right: u64, class: u8) -> Option<u64> {
    let sum = left.checked_add(right)?;
    if class == ELF_CLASS_32 && sum > u64::from(u32::MAX) {
        None
    } else {
        Some(sum)
    }
}

fn read_word(bytes: &[u8], offset: usize, class: u8) -> Option<u64> {
    if class == ELF_CLASS_32 {
        u32_at(bytes, offset).map(u64::from)
    } else {
        u64_at(bytes, offset)
    }
}

#[derive(Clone, Copy)]
struct LoadPlan {
    source_start: usize,
    source_end: usize,
    destination_start: usize,
    destination_end: usize,
    file_size: usize,
}

impl LoadPlan {
    const EMPTY: Self = Self {
        source_start: 0,
        source_end: 0,
        destination_start: 0,
        destination_end: 0,
        file_size: 0,
    };
}

/// Loads an ELF32 image into a caller-provided buffer without executing it.
///
/// `load_buffer[0]` corresponds to virtual address `load_base`. The complete
/// image is validated before any bytes are written to `load_buffer`.
pub fn load_elf32(bytes: &[u8], load_buffer: &mut [u8], load_base: u64) -> Option<ElfImage> {
    let image = parse_elf32(bytes)?;
    load_segments(&image, bytes, load_buffer, load_base)?;
    Some(image)
}

/// Validates and loads the active segments of an already parsed ELF32 image.
///
/// The destination is unchanged if any segment is invalid, overlaps another
/// segment, overflows an address calculation, or does not fit in the buffer.
pub fn load_segments(
    image: &ElfImage,
    bytes: &[u8],
    load_buffer: &mut [u8],
    load_base: u64,
) -> Option<()> {
    if image.segment_count > MAX_LOAD_SEGMENTS {
        return None;
    }

    let buffer_len = u64::try_from(load_buffer.len()).ok()?;
    let load_end = load_base.checked_add(buffer_len)?;
    if load_end > u64::from(u32::MAX) + 1 {
        return None;
    }

    let mut plans = [LoadPlan::EMPTY; MAX_LOAD_SEGMENTS];
    for index in 0..image.segment_count {
        let segment = image.segments[index];
        if segment.mem_size < segment.file_size {
            return None;
        }

        let source_end = segment.file_offset.checked_add(segment.file_size)?;
        let file_offset = usize::try_from(segment.file_offset).ok()?;
        let file_size = usize::try_from(segment.file_size).ok()?;
        let source_end = usize::try_from(source_end).ok()?;
        if source_end > bytes.len() {
            return None;
        }

        let segment_end = checked_add(segment.vaddr, segment.mem_size, ELF_CLASS_32)?;
        for previous in &image.segments[..index] {
            if previous.mem_size == 0 || segment.mem_size == 0 {
                continue;
            }
            let previous_end = checked_add(
                previous.vaddr,
                previous.mem_size,
                ELF_CLASS_32,
            )?;
            if segment.vaddr < previous_end && previous.vaddr < segment_end {
                return None;
            }
        }

        let (destination_start, destination_end) = if segment.mem_size == 0 {
            (0, 0)
        } else {
            if segment.vaddr < load_base {
                return None;
            }
            let destination_start = usize::try_from(segment.vaddr - load_base).ok()?;
            let memory_size = usize::try_from(segment.mem_size).ok()?;
            let destination_end = destination_start.checked_add(memory_size)?;
            if destination_end > load_buffer.len() {
                return None;
            }
            (destination_start, destination_end)
        };

        plans[index] = LoadPlan {
            source_start: file_offset,
            source_end,
            destination_start,
            destination_end,
            file_size,
        };
    }

    for plan in &plans[..image.segment_count] {
        let source = &bytes[plan.source_start..plan.source_end];
        let destination = &mut load_buffer[plan.destination_start..plan.destination_end];
        destination[..plan.file_size].copy_from_slice(source);
        destination[plan.file_size..].fill(0);
    }

    Some(())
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
    extern crate std;

    use super::*;
    use crate::files::FileSystem;

    const IMAGE_SIZE: usize = 1024;
    const PROGRAM_OFFSET: usize = ELF64_HEADER_SIZE;
    const ELF_HEADER_SIZE: usize = ELF64_HEADER_SIZE;
    const PROGRAM_HEADER_SIZE: u16 = ELF64_PROGRAM_HEADER_SIZE;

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
    fn streams_segments_without_a_file_buffer() {
        let mut bytes = image(2);
        bytes[256..].fill(1);
        let entries = [crate::files::RamEntry::file("program", &bytes)];
        let mut fs = crate::files::RamFileSystem::new(&entries);
        let mut prepared = 0;
        let mut copied = 0;
        let loaded = load_stream(
            |offset, output| fs.read_range("program", offset, output),
            0x400000,
            0x500000,
            0x1000000,
            0x100000,
            |_, _| { prepared += 1; true },
            |_, load| {
                let mut page = [0; 4096];
                let loaded = load(&mut page);
                copied += page.iter().filter(|byte| **byte != 0).count();
                loaded
            },
        ).unwrap();
        assert_eq!(loaded.segment_count, 2);
        assert_eq!(prepared, 2);
        assert_eq!(copied, 8);
    }

    #[test]
    fn streaming_refuses_truncation_overlap_and_huge_sizes() {
        let bytes = image(1);
        let entries = [crate::files::RamEntry::file("program", &bytes[..200])];
        let mut fs = crate::files::RamFileSystem::new(&entries);
        assert!(load_stream(
            |offset, output| fs.read_range("program", offset, output),
            0x400000, 0x500000, 0x10000000, 0x100000, |_, _| true, |_, load| load(&mut [0; 4096]),
        ).is_none());

        let mut overlap = image(2);
        put_u64(&mut overlap, PROGRAM_OFFSET + 56 + 16, 0x400004);
        let entries = [crate::files::RamEntry::file("program", &overlap)];
        let mut fs = crate::files::RamFileSystem::new(&entries);
        assert!(load_stream(
            |offset, output| fs.read_range("program", offset, output),
            0x400000, 0x500000, 0x10000000, 0x100000, |_, _| true, |_, load| load(&mut [0; 4096]),
        ).is_none());

        let mut huge = image(1);
        put_u64(&mut huge, PROGRAM_OFFSET + 40, u64::MAX);
        let entries = [crate::files::RamEntry::file("program", &huge)];
        let mut fs = crate::files::RamFileSystem::new(&entries);
        assert!(load_stream(
            |offset, output| fs.read_range("program", offset, output),
            0x400000, 0x500000, 0x10000000, 0x100000, |_, _| true, |_, load| load(&mut [0; 4096]),
        ).is_none());
    }

    #[test]
    fn streaming_refuses_segments_outside_the_program_ranges() {
        for address in [0x10_0000, 0x4f_fffc, 0x60_0000, 0x1010_0000] {
            let mut bytes = image(1);
            put_u64(&mut bytes, 24, address);
            put_u64(&mut bytes, PROGRAM_OFFSET + 16, address);
            put_u64(&mut bytes, PROGRAM_OFFSET + 48, 4);
            let entries = [crate::files::RamEntry::file("program", &bytes)];
            let mut fs = crate::files::RamFileSystem::new(&entries);
            let mut prepared = 0;
            assert!(load_stream(
                |offset, output| fs.read_range("program", offset, output),
                0x400000, 0x500000, 0x10000000, 0x100000,
                |_, _| { prepared += 1; true },
                |_, load| load(&mut [0; 4096]),
            ).is_none(), "{address:#x}");
            assert_eq!(prepared, 0);
        }
    }

    #[test]
    fn streaming_refuses_short_reads_and_write_failures() {
        let bytes = image(1);
        let entries = [crate::files::RamEntry::file("program", &bytes)];
        let mut fs = crate::files::RamFileSystem::new(&entries);
        assert!(load_stream(
            |offset, output| fs.read_range("program", offset, output).map(|length| {
                if offset >= 256 { length.saturating_sub(1) } else { length }
            }),
            0x400000, 0x500000, 0x10000000, 0x100000, |_, _| true, |_, load| load(&mut [0; 4096]),
        ).is_none());

        let mut fs = crate::files::RamFileSystem::new(&entries);
        assert!(load_stream(
            |offset, output| fs.read_range("program", offset, output),
            0x400000, 0x500000, 0x10000000, 0x100000, |_, _| true, |_, _| false,
        ).is_none());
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

    fn elf32_image(program_count: usize) -> [u8; IMAGE_SIZE] {
        let mut bytes = [0; IMAGE_SIZE];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = ELF_CLASS_32;
        bytes[5] = ELF_DATA_LITTLE_ENDIAN;
        bytes[6] = 1;
        put_u16(&mut bytes, 16, ET_EXEC);
        put_u16(&mut bytes, 18, EM_ARM);
        put_u32(&mut bytes, 20, EV_CURRENT);
        put_u32(&mut bytes, 24, 0x0040_0000);
        put_u32(&mut bytes, 28, ELF32_HEADER_SIZE as u32);
        put_u16(&mut bytes, 40, ELF32_HEADER_SIZE as u16);
        put_u16(&mut bytes, 42, ELF32_PROGRAM_HEADER_SIZE);
        put_u16(&mut bytes, 44, program_count as u16);

        for index in 0..program_count {
            let header = ELF32_HEADER_SIZE + index * usize::from(ELF32_PROGRAM_HEADER_SIZE);
            put_u32(&mut bytes, header, PT_LOAD);
            put_u32(&mut bytes, header + 4, (256 + index * 16) as u32);
            put_u32(&mut bytes, header + 8, 0x0040_0000 + (index * 0x1000) as u32);
            put_u32(&mut bytes, header + 12, 0x0040_0000 + (index * 0x1000) as u32);
            put_u32(&mut bytes, header + 16, 4);
            put_u32(&mut bytes, header + 20, 8);
            put_u32(&mut bytes, header + 24, if index == 0 { 5 } else { 4 });
            put_u32(&mut bytes, header + 28, 0x1000);
        }
        bytes
    }

    #[test]
    fn programs_are_loaded_page_by_page() {
        const TEXT: u64 = 0x40_0000;
        let file: std::vec::Vec<u8> = (0..=255).cycle().take(0x3000).collect();
        let segment = |vaddr, mem_size, file_offset, file_size, flags| ProgramSegment {
            vaddr, mem_size, file_offset, file_size, flags,
        };
        let mut segments = [ProgramSegment::EMPTY; MAX_LOAD_SEGMENTS];
        segments[0] = segment(TEXT + 0x10, 0x1ff0, 0x20, 0x1ff0, 5);
        segments[1] = segment(TEXT + 0x2ffe, 0x1003, 0x2101, 4, 6);
        segments[2] = segment(TEXT + 0x9000, 0, 0, 0, 7);
        let program = ElfImage { entry: TEXT, segments, segment_count: 3 };

        let flags = [0, 1, 2, 3, 4, 9].map(|page| program.page_flags(TEXT + page * PAGE_SIZE));
        assert_eq!(flags, [Some(5), Some(5), Some(6), Some(6), Some(6), None]);
        let page = |number: u64| {
            let mut output = std::vec![0; PAGE_SIZE as usize];
            program.fill_page(&file, TEXT + number * PAGE_SIZE, &mut output);
            output
        };
        assert_eq!((page(0)[0xf], &page(0)[0x10..]), (0, &file[0x20..0x1010]));
        assert_eq!(page(1), file[0x1010..0x2010]);
        assert_eq!((page(2)[0xffd], &page(2)[0xffe..]), (0, &file[0x2101..0x2103]));
        assert_eq!(page(3)[..3], [file[0x2103], file[0x2104], 0]);
        assert_eq!(page(4), [0; PAGE_SIZE as usize]);

        assert!(program.lies_within(TEXT + 0x10, TEXT + 0x4001));
        assert!(!program.lies_within(TEXT + 0x11, TEXT + 0x4001));
        assert!(!program.lies_within(TEXT, TEXT + 0x4000));
    }

    #[test]
    fn rejects_files_from_the_other_elf_class() {
        let bytes64 = image(1);
        let bytes32 = elf32_image(1);
        assert!(parse_elf32(&bytes64).is_none());
        assert!(parse_elf64(&bytes32).is_none());
        assert!(parse_elf64(&bytes64).is_some());
        assert!(parse_elf32(&bytes32).is_some());
    }

    #[test]
    fn rejects_elf32_sums_above_u32_max() {
        let mut bytes = elf32_image(1);
        put_u32(&mut bytes, ELF32_HEADER_SIZE + 4, u32::MAX);
        put_u32(&mut bytes, ELF32_HEADER_SIZE + 16, 1);
        assert!(parse_elf32(&bytes).is_none());

        let mut bytes = elf32_image(1);
        put_u32(&mut bytes, ELF32_HEADER_SIZE + 8, u32::MAX);
        put_u32(&mut bytes, ELF32_HEADER_SIZE + 20, 2);
        assert!(parse_elf32(&bytes).is_none());

        let mut bytes = elf32_image(2);
        put_u32(&mut bytes, 28, u32::MAX - 31);
        assert!(parse_elf32(&bytes).is_none());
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
