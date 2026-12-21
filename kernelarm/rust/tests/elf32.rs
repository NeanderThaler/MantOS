use mantos_arm_smoke::elf32::{parse_elf32, ProgramSegment, MAX_LOAD_SEGMENTS};

const IMAGE_SIZE: usize = 1024;
const ELF_HEADER_SIZE: usize = 52;
const PROGRAM_HEADER_SIZE: usize = 32;
const PROGRAM_OFFSET: usize = ELF_HEADER_SIZE;

const ELF_CLASS_32: u8 = 1;
const ELF_DATA_LITTLE_ENDIAN: u8 = 1;
const EV_CURRENT: u32 = 1;
const ET_EXEC: u16 = 2;
const EM_ARM: u16 = 40;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;

fn image(program_count: usize) -> [u8; IMAGE_SIZE] {
    let mut bytes = [0; IMAGE_SIZE];
    bytes[0..4].copy_from_slice(b"\x7fELF");
    bytes[4] = ELF_CLASS_32;
    bytes[5] = ELF_DATA_LITTLE_ENDIAN;
    bytes[6] = 1;
    put_u16(&mut bytes, 16, ET_EXEC);
    put_u16(&mut bytes, 18, EM_ARM);
    put_u32(&mut bytes, 20, EV_CURRENT);
    put_u32(&mut bytes, 24, 0x0040_0000);
    put_u32(&mut bytes, 28, PROGRAM_OFFSET as u32);
    put_u16(&mut bytes, 40, ELF_HEADER_SIZE as u16);
    put_u16(&mut bytes, 42, PROGRAM_HEADER_SIZE as u16);
    put_u16(&mut bytes, 44, program_count as u16);

    for index in 0..program_count {
        let header = PROGRAM_OFFSET + index * PROGRAM_HEADER_SIZE;
        put_u32(&mut bytes, header, PT_LOAD);
        put_u32(&mut bytes, header + 4, (256 + index * 16) as u32);
        put_u32(
            &mut bytes,
            header + 8,
            0x0040_0000 + (index * 0x1000) as u32,
        );
        put_u32(&mut bytes, header + 12, 0x0040_0000 + (index * 0x1000) as u32);
        put_u32(&mut bytes, header + 16, 4);
        put_u32(&mut bytes, header + 20, 8);
        put_u32(&mut bytes, header + 24, if index == 0 { 5 } else { 4 });
        put_u32(&mut bytes, header + 28, 0x1000);
    }
    bytes
}

#[test]
fn parses_load_segments() {
    let bytes = image(2);
    let parsed = parse_elf32(&bytes).unwrap();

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
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    bytes[4] = 2;
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    bytes[5] = 2;
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    bytes[6] = 0;
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u16(&mut bytes, 16, 3);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u16(&mut bytes, 18, 62);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u32(&mut bytes, 20, 0);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u16(&mut bytes, 40, ELF_HEADER_SIZE as u16 - 1);
    assert!(parse_elf32(&bytes).is_none());
}

#[test]
fn rejects_truncated_or_overflowing_program_tables() {
    let bytes = image(1);
    assert!(parse_elf32(&bytes[..ELF_HEADER_SIZE - 1]).is_none());
    assert!(parse_elf32(&bytes[..PROGRAM_OFFSET + PROGRAM_HEADER_SIZE - 1]).is_none());

    let mut bytes = image(1);
    put_u32(&mut bytes, 28, u32::MAX);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(2);
    put_u32(&mut bytes, 28, u32::MAX - 31);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u32(&mut bytes, 28, IMAGE_SIZE as u32);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u16(&mut bytes, 42, PROGRAM_HEADER_SIZE as u16 - 1);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u16(&mut bytes, 44, 100);
    assert!(parse_elf32(&bytes).is_none());
}

#[test]
fn accepts_extended_program_header_entries() {
    let mut bytes = image(1);
    put_u16(&mut bytes, 42, PROGRAM_HEADER_SIZE as u16 + 8);
    assert!(parse_elf32(&bytes).is_some());
}

#[test]
fn rejects_dynamic_and_interpreter_segments() {
    for segment_type in [PT_DYNAMIC, PT_INTERP] {
        let mut bytes = image(1);
        put_u32(&mut bytes, PROGRAM_OFFSET, segment_type);
        assert!(parse_elf32(&bytes).is_none());
    }
}

#[test]
fn rejects_invalid_load_segments() {
    let mut bytes = image(1);
    put_u32(&mut bytes, PROGRAM_OFFSET + 4, u32::MAX);
    put_u32(&mut bytes, PROGRAM_OFFSET + 16, 1);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u32(&mut bytes, PROGRAM_OFFSET + 4, IMAGE_SIZE as u32 - 3);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u32(&mut bytes, PROGRAM_OFFSET + 20, 3);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(1);
    put_u32(&mut bytes, PROGRAM_OFFSET + 8, u32::MAX);
    put_u32(&mut bytes, PROGRAM_OFFSET + 20, 2);
    assert!(parse_elf32(&bytes).is_none());
}

#[test]
fn rejects_entry_outside_executable_segments() {
    let mut bytes = image(2);
    put_u32(&mut bytes, 24, 0x0040_2000);
    assert!(parse_elf32(&bytes).is_none());

    let mut bytes = image(2);
    put_u32(&mut bytes, 24, 0x0040_1000);
    assert!(parse_elf32(&bytes).is_none());
}

#[test]
fn rejects_overlapping_load_segments() {
    let mut bytes = image(2);
    put_u32(&mut bytes, PROGRAM_OFFSET + PROGRAM_HEADER_SIZE + 8, 0x0040_0004);
    assert!(parse_elf32(&bytes).is_none());
}

#[test]
fn accepts_adjacent_and_zero_sized_load_segments() {
    let mut bytes = image(3);
    put_u32(&mut bytes, PROGRAM_OFFSET + PROGRAM_HEADER_SIZE + 8, 0x0040_0008);
    put_u32(&mut bytes, PROGRAM_OFFSET + 2 * PROGRAM_HEADER_SIZE + 8, 0x0040_0010);
    put_u32(&mut bytes, PROGRAM_OFFSET + 2 * PROGRAM_HEADER_SIZE + 16, 0);
    put_u32(&mut bytes, PROGRAM_OFFSET + 2 * PROGRAM_HEADER_SIZE + 20, 0);
    assert!(parse_elf32(&bytes).is_some());
}

#[test]
fn enforces_load_segment_capacity() {
    let bytes = image(MAX_LOAD_SEGMENTS);
    assert_eq!(
        parse_elf32(&bytes).unwrap().segment_count,
        MAX_LOAD_SEGMENTS
    );

    let bytes = image(MAX_LOAD_SEGMENTS + 1);
    assert!(parse_elf32(&bytes).is_none());
}

#[test]
fn ignores_non_load_segments() {
    let mut bytes = image(MAX_LOAD_SEGMENTS + 1);
    let last = PROGRAM_OFFSET + MAX_LOAD_SEGMENTS * PROGRAM_HEADER_SIZE;
    put_u32(&mut bytes, last, 4);
    put_u32(&mut bytes, last + 4, u32::MAX);
    put_u32(&mut bytes, last + 16, u32::MAX);
    put_u32(&mut bytes, last + 20, 0);

    let parsed = parse_elf32(&bytes).unwrap();
    assert_eq!(parsed.segment_count, MAX_LOAD_SEGMENTS);
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
