//! BCM2835-only early boot. The firmware supplies a flattened device tree in r2.
use crate::usb::Error;
use mantos_core::{BootInfo, MemoryRange};

const EARLY_IMAGE_END: u64 = 0x18000;
const CHECKPOINT_START: u64 = 0x8000;
const CHECKPOINT_LEN: u64 = EARLY_IMAGE_END - CHECKPOINT_START;
const CHECKPOINT_END: u64 = EARLY_IMAGE_END;
const MAX_DT_RESERVATIONS: usize = 16;

fn word(bytes: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(pos..pos.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn c_string(bytes: &[u8]) -> Option<&[u8]> {
    Some(&bytes[..bytes.iter().position(|b| *b == 0)?])
}

// The image, stack and all DMA buffers are statically linked inside this window.
fn overlaps(start: u64, size: u64) -> bool {
    size != 0 && start < 0x18000 && start.saturating_add(size) > 0x8000
}

fn push_range(
    ranges: &mut [MemoryRange; MAX_DT_RESERVATIONS + 1],
    count: &mut usize,
    base: u64,
    size: u64,
) -> Option<()> {
    if size == 0 || *count >= MAX_DT_RESERVATIONS {
        return None;
    }
    *ranges.get_mut(*count)? = MemoryRange::from_start_len(base, size).ok()?;
    *count += 1;
    Some(())
}

fn tree_matches(tree: &[u8]) -> Option<mantos_core::boot::Initialization> {
    if word(tree, 0)? != 0xd00dfeed || word(tree, 4)? as usize != tree.len() {
        return None;
    }
    let block = |offset, size| {
        let start = word(tree, offset)? as usize;
        tree.get(start..start.checked_add(word(tree, size)? as usize)?)
    };
    let structure = block(8, 36)?;
    let strings = block(12, 32)?;
    let mut reservation_ranges = [MemoryRange::new(0, 0).ok()?; MAX_DT_RESERVATIONS + 1];
    let mut reservation_count = 0;
    let mut reservations = tree.get(word(tree, 16)? as usize..)?;
    loop {
        let row = reservations.get(..16)?;
        let base = u64::from_be_bytes(row[..8].try_into().ok()?);
        let size = u64::from_be_bytes(row[8..].try_into().ok()?);
        if (base, size) == (0, 0) {
            break;
        }
        if size == 0 || overlaps(base, size) {
            return None;
        }
        push_range(
            &mut reservation_ranges,
            &mut reservation_count,
            base,
            size,
        )?;
        reservations = &reservations[16..];
    }

    let (mut board, mut dma, mut mmio) = (false, false, false);
    let mut ram = None;
    let mut pos = 0;
    let mut depth = 0usize;
    let mut branch: &[u8] = b"";
    loop {
        let token = word(structure, pos)?;
        pos = pos.checked_add(4)?;
        match token {
            1 => {
                let name = c_string(structure.get(pos..)?)?;
                pos = pos.checked_add((name.len() + 4) & !3)?;
                depth = depth.checked_add(1)?;
                if depth == 2 {
                    branch = name;
                }
            }
            2 => depth = depth.checked_sub(1)?,
            3 => {
                let len = word(structure, pos)? as usize;
                let name_offset = word(structure, pos.checked_add(4)?)? as usize;
                let name = c_string(strings.get(name_offset..)?)?;
                pos = pos.checked_add(8)?;
                let value = structure.get(pos..pos.checked_add(len)?)?;
                pos = pos.checked_add(len.checked_add(3)? & !3)?;
                match (depth, branch, name) {
                    (1, _, b"compatible") => {
                        board = value
                            .split(|b| *b == 0)
                            .any(|s| s == b"raspberrypi,model-b-plus");
                    }
                    (1, _, b"#address-cells" | b"#size-cells")
                    | (2, b"reserved-memory" | b"soc", b"#address-cells" | b"#size-cells") => {
                        if word(value, 0)? != 1 {
                            return None;
                        }
                    }
                    (2, b"memory@0" | b"memory", b"reg") => {
                        if len != 8 || ram.is_some() {
                            return None;
                        }
                        let base = word(value, 0)? as u64;
                        let size = word(value, 4)? as u64;
                        if base != 0 || size < CHECKPOINT_END {
                            return None;
                        }
                        ram = Some(MemoryRange::from_start_len(base, size).ok()?);
                    }
                    (3, b"reserved-memory", b"reg") => {
                        if len % 8 != 0 {
                            return None;
                        }
                        for range in value.chunks_exact(8) {
                            let base = word(range, 0)? as u64;
                            let size = word(range, 4)? as u64;
                            if size == 0 || overlaps(base, size) {
                                return None;
                            }
                            push_range(
                                &mut reservation_ranges,
                                &mut reservation_count,
                                base,
                                size,
                            )?;
                        }
                    }
                    (2, b"soc", b"dma-ranges") => {
                        dma = word(value, 0)? == 0x80000000
                            && word(value, 4)? == 0
                            && word(value, 8)? as u64 >= CHECKPOINT_END;
                    }
                    (2, b"soc", b"ranges") => {
                        mmio = word(value, 0)? == 0x7e000000
                            && word(value, 4)? == 0x20000000
                            && word(value, 8)? >= 0x990000;
                    }
                    _ => {}
                }
            }
            4 => {}
            9 => {
                if depth != 0 || !board || !dma || !mmio {
                    return None;
                }
                ram?;
                let window = MemoryRange::from_start_len(CHECKPOINT_START, CHECKPOINT_LEN).ok()?;
                // The memory node proves the firmware's real RAM extent. Build
                // only the fixed window as usable; reservations remain checked.
                let usable = [window];
                let info = BootInfo::new(&usable, &reservation_ranges[..reservation_count]).ok()?;
                return mantos_core::boot::Initialization::new(&info, window).ok();
            }
            _ => return None,
        }
    }
}

/// Requires a firmware-provided pointer to readable ARM RAM. Never enable DMA
/// with a raw, unpatched board DTB, an overlapping tree or an unknown mapping.
pub unsafe fn check_tree(address: usize) -> Result<mantos_core::boot::Initialization, Error> {
    // The low-RAM DMA alias assumes identity mapping and no dirty D-cache lines.
    let control: u32;
    core::arch::asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack, preserves_flags));
    if control & 5 != 0 {
        return Err(Error::Unsupported);
    }
    if address == 0 || address & 3 != 0 || address > 0x20000000 - 40 {
        return Err(Error::Descriptor);
    }
    let header = core::slice::from_raw_parts(address as *const u8, 40);
    let size = word(header, 4).ok_or(Error::Descriptor)? as usize;
    if !(40..=1024 * 1024).contains(&size)
        || address + size > 0x20000000
        || overlaps(address as u64, size as u64)
        || (address as u64) < CHECKPOINT_END
            && (address as u64).saturating_add(size as u64) > CHECKPOINT_START
    {
        return Err(Error::Descriptor);
    }
    tree_matches(core::slice::from_raw_parts(address as *const u8, size)).ok_or(Error::Unsupported)
}

#[cfg(target_arch = "arm")]
pub fn drain() {
    unsafe {
        core::arch::asm!("mcr p15, 0, {}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags));
    }
}

#[cfg(target_arch = "arm")]
pub fn now() -> u32 {
    drain();
    let time = unsafe { core::ptr::read_volatile(0x20003004 as *const u32) };
    drain();
    time
}

/// B+ ACT only. The watchdog stays armed even if the timer or USB has stopped.
pub unsafe fn signal(stage: u8) {
    use core::ptr::{read_volatile, write_volatile};
    const SELECT: *mut u32 = 0x20200010 as *mut u32;
    const SET: *mut u32 = 0x20200020 as *mut u32;
    const CLEAR: *mut u32 = 0x2020002c as *mut u32;
    const ACT: u32 = 1 << 15;
    write_volatile(CLEAR, ACT);
    write_volatile(SELECT, (read_volatile(SELECT) & !(7 << 21)) | (1 << 21));
    if stage == 0 {
        write_volatile(SET, ACT);
        drain();
        return;
    }
    let delay = |us| {
        let start = now();
        while now().wrapping_sub(start) < us {}
    };
    // Repeat until hardware reset, leaving a visible gap between groups.
    loop {
        delay(950_000);
        for _ in 0..stage {
            write_volatile(SET, ACT);
            delay(250_000);
            write_volatile(CLEAR, ACT);
            delay(250_000);
        }
    }
}

#[cfg(target_arch = "arm")]
pub unsafe fn power_and_mac() -> Result<[u8; 6], Error> {
    use core::ptr::{addr_of_mut, read_volatile, write_volatile};
    const MBOX: usize = 0x2000b880;
    const POWER: u32 = 0x28001;
    const MAC: u32 = 0x10003;
    const RESPONSE: u32 = 1 << 31;
    #[repr(align(16))]
    struct Property([u32; 13]);
    // Static even on timeout: the firmware can still own the request buffer.
    static mut REQUEST: Property = Property([0; 13]);
    let ptr = addr_of_mut!(REQUEST.0).cast::<u32>();
    // Old USB power domain 3, on + wait, followed by the board MAC tag.
    let words = [52, 0, POWER, 8, 0, 3, 3, MAC, 8, 0, 0, 0, 0];
    for (i, value) in words.into_iter().enumerate() {
        write_volatile(ptr.add(i), value);
    }
    let message = ptr as u32 | 0x80000000 | 8;
    let start = now();
    let mut sent = false;
    for _ in 0..1_000_000 {
        if now().wrapping_sub(start) >= 500000 {
            break;
        }
        if !sent {
            if read_volatile((MBOX + 0x38) as *const u32) & (1 << 31) == 0 {
                write_volatile((MBOX + 0x20) as *mut u32, message);
                sent = true;
            }
        } else if read_volatile((MBOX + 0x18) as *const u32) & (1 << 30) == 0
            && read_volatile(MBOX as *const u32) == message
        {
            drain();
            let get = |index| read_volatile(ptr.add(index));
            if get(1) != RESPONSE
                || get(2) != POWER
                || get(4) != RESPONSE | 8
                || get(5) != 3
                || get(6) & 3 != 1
                || get(7) != MAC
                || get(9) != RESPONSE | 6
            {
                return Err(Error::Transfer);
            }
            let mut mac = [0; 6];
            mac[..4].copy_from_slice(&get(10).to_le_bytes());
            mac[4..].copy_from_slice(&get(11).to_le_bytes()[..2]);
            if mac == [0; 6] || mac[0] & 1 != 0 {
                return Err(Error::Descriptor);
            }
            return Ok(mac);
        }
    }
    Err(Error::Timeout)
}
