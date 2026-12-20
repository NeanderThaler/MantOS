use crate::drivers::block::BlockDevice;
use crate::fs::Fat32;

const PROGRAM_BUFFER_SIZE: usize = 262144;
const USER_START: u64 = 0x400000;
const USER_END: u64 = 0x500000;

static mut PROGRAM_BUFFER: [u8; PROGRAM_BUFFER_SIZE] = [0; PROGRAM_BUFFER_SIZE];

pub fn load<B: BlockDevice>(fs: &mut Fat32<B>, path: &str) -> Option<u64> {
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(PROGRAM_BUFFER) as *mut u8,
            PROGRAM_BUFFER_SIZE,
        )
    };
    let size = fs.read_file(path, bytes)?;
    let image = super::elf::parse_elf64(&bytes[..size])?;

    if image.entry < USER_START || image.entry >= USER_END {
        return None;
    }

    for index in 0..image.segment_count {
        let segment = image.segments[index];
        if segment.mem_size == 0 {
            continue;
        }
        let segment_end = segment.vaddr.checked_add(segment.mem_size)?;
        if segment.vaddr < USER_START || segment_end > USER_END {
            return None;
        }
        let file_end = segment.file_offset.checked_add(segment.file_size)?;
        if file_end > size as u64 {
            return None;
        }

        unsafe {
            let destination = segment.vaddr as *mut u8;
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(segment.file_offset as usize),
                destination,
                segment.file_size as usize,
            );
            core::ptr::write_bytes(
                destination.add(segment.file_size as usize),
                0,
                (segment.mem_size - segment.file_size) as usize,
            );
        }
    }

    Some(image.entry)
}
