//! GNU unwind search table for relocated x86-64 MantOS `.eh_frame` records.

use std::collections::BTreeMap;

// Both target CIEs use version 1, alignment factors 1 and -8, return register
// 16 and PC-relative signed 32-bit FDE starts. Only zPLR has an LSDA.
fn lsda_size(cie: &[u8]) -> Result<usize, String> {
    if cie.starts_with(b"\x01zR\0\x01\x78\x10\x01\x1b") {
        return Ok(0);
    }
    // Absolute 8-byte personality and LSDA pointers. The personality address
    // varies with relocation and is not needed to look up an FDE.
    if let Some(data) = cie.strip_prefix(b"\x01zPLR\0\x01\x78\x10\x0b\0") {
        if data.get(8..10) == Some(&[0, 0x1b]) {
            return Ok(8);
        }
    }
    Err("unsupported or truncated .eh_frame CIE".into())
}

fn word(bytes: &mut &[u8]) -> Result<u32, String> {
    let (value, rest) = bytes
        .split_at_checked(4)
        .ok_or("truncated .eh_frame word")?;
    *bytes = rest;
    Ok(u32::from_le_bytes(value.try_into().unwrap()))
}

fn relative(address: u64, base: u64) -> Result<i32, String> {
    i32::try_from(i128::from(address) - i128::from(base))
        .map_err(|_| ".eh_frame_hdr displacement exceeds signed 32 bits".into())
}

/// Return the lookup-header size without interpreting relocated addresses.
/// This is needed while placing the GOT, before `.eh_frame` relocations are applied.
pub fn header_size(frame: &[u8]) -> Result<usize, String> {
    let mut rest = frame;
    let mut entries = 0usize;
    while !rest.is_empty() {
        let length = word(&mut rest)?;
        if length == 0 {
            if rest.iter().any(|&byte| byte != 0) {
                return Err("data after .eh_frame terminator".into());
            }
            break;
        }
        if length == u32::MAX {
            return Err("64-bit .eh_frame record lengths are not supported".into());
        }
        let (mut record, next) = rest
            .split_at_checked(length as usize)
            .ok_or("truncated .eh_frame record")?;
        rest = next;
        let distance = word(&mut record)? as usize;
        if distance != 0 {
            entries = entries.checked_add(1).ok_or("too many .eh_frame entries")?;
        }
    }
    12usize
        .checked_add(entries.checked_mul(8).ok_or("too many .eh_frame entries")?)
        .ok_or("too many .eh_frame entries".into())
}

/// Pass one contiguous section, optionally terminated by a zero length.
/// Addresses are final virtual addresses, not file offsets. CFI instructions
/// and the objects referenced by personality and LSDA pointers are opaque.
pub fn header(frame: &[u8], frame_addr: u64, header_addr: u64) -> Result<Vec<u8>, String> {
    frame_addr
        .checked_add(frame.len() as u64)
        .ok_or(".eh_frame address overflow")?;
    let mut cies = BTreeMap::new();
    let mut entries = Vec::new();
    let mut rest = frame;
    while !rest.is_empty() {
        let offset = frame.len() - rest.len();
        let length = word(&mut rest)?;
        if length == 0 {
            if rest.iter().any(|&byte| byte != 0) {
                return Err("data after .eh_frame terminator".into());
            }
            break;
        }
        if length == u32::MAX {
            return Err("64-bit .eh_frame record lengths are not supported".into());
        }
        let (mut record, next) = rest
            .split_at_checked(length as usize)
            .ok_or("truncated .eh_frame record")?;
        rest = next;
        let distance = word(&mut record)? as usize;
        if distance == 0 {
            cies.insert(offset, lsda_size(record)?);
            continue;
        }
        let &lsda = (offset + 4)
            .checked_sub(distance)
            .and_then(|start| cies.get(&start))
            .ok_or("invalid .eh_frame CIE reference")?;
        let fde = frame_addr + offset as u64;
        let delta = word(&mut record)? as i32;
        let start = (fde + 8)
            .checked_add_signed(i64::from(delta))
            .ok_or(".eh_frame function address overflow")?;
        let range = word(&mut record)? as i32;
        if range < 0 || start.checked_add(range as u64).is_none() {
            return Err("invalid .eh_frame function range".into());
        }
        if record.first() != Some(&(lsda as u8)) || record.len() < 1 + lsda {
            return Err("invalid .eh_frame FDE augmentation".into());
        }
        entries.push((relative(start, header_addr)?, relative(fde, header_addr)?));
    }
    entries.sort_unstable();
    let count = u32::try_from(entries.len()).map_err(|_| "too many .eh_frame entries")?;
    header_addr
        .checked_add(12 + 8 * u64::from(count))
        .ok_or(".eh_frame_hdr address overflow")?;
    // Version 1, pcrel/sdata4 frame pointer, udata4 count, datarel/sdata4 table.
    let mut out = vec![1, 0x1b, 3, 0x3b];
    out.extend(relative(frame_addr, header_addr + 4)?.to_le_bytes());
    out.extend(count.to_le_bytes());
    for (start, fde) in entries {
        out.extend(start.to_le_bytes());
        out.extend(fde.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Vec<u8> {
        let mut bytes = b"\x10\0\0\0\0\0\0\0\x01zR\0\x01\x78\x10\x01\x1b\0\0\0".to_vec();
        for start in [0x1100i32, 0xf00] {
            let offset = bytes.len() as i32;
            bytes.extend(16i32.to_le_bytes());
            bytes.extend((offset + 4).to_le_bytes());
            bytes.extend((start - (0x1000 + offset + 8)).to_le_bytes());
            bytes.extend([8, 0, 0, 0, 0, 0, 0, 0]);
        }
        bytes
    }

    #[test]
    fn size_does_not_evaluate_unrelocated_fde_locations() {
        let mut bytes = frame();
        bytes[28..32].copy_from_slice(&i32::MIN.to_le_bytes());
        assert_eq!(header_size(&bytes).unwrap(), 28);
        assert!(header(&bytes, 0x1000, 0x1080).is_err());
    }

    #[test]
    fn sorts_signed_offsets_and_keeps_fde_addresses() {
        let mut bytes = frame();
        bytes.extend([0; 4]);
        let hdr = header(&bytes, 0x1000, 0x1080).unwrap();
        assert_eq!(&hdr[..4], &[1, 0x1b, 3, 0x3b]);
        let words: Vec<_> = hdr[4..]
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(words, [-132, 2, -384, -88, 128, -108]);
    }

    #[test]
    fn requires_the_full_lsda_pointer_for_zplr() {
        let mut bytes = b"\x1c\0\0\0\0\0\0\0\x01zPLR\0\x01\x78\x10\x0b\0".to_vec();
        bytes.extend(0x401000u64.to_le_bytes());
        bytes.extend([0, 0x1b, 0, 0, 0]);
        bytes.extend(21u32.to_le_bytes());
        bytes.extend(36u32.to_le_bytes());
        bytes.extend((-40i32).to_le_bytes());
        bytes.extend(8u32.to_le_bytes());
        bytes.push(8);
        bytes.extend(0x402000u64.to_le_bytes());
        assert_eq!(header(&bytes, 0x401000, 0x403000).unwrap().len(), 20);
        bytes[32] -= 1;
        bytes.pop();
        assert!(header(&bytes, 0x401000, 0x403000).is_err());
    }

    #[test]
    fn rejects_bad_records_and_addresses() {
        let bytes = frame();
        for n in 1..bytes.len() {
            if n % 20 != 0 {
                assert!(header(&bytes[..n], 0x1000, 0x1080).is_err());
            }
        }
        for (index, value) in [
            (16, 0x13),
            (24, 23),
            (24, 25),
            (36, 8),
            (35, 0xff),
            (44, 24),
        ] {
            let mut bad = bytes.clone();
            bad[index] = value;
            assert!(header(&bad, 0x1000, 0x1080).is_err());
        }
        assert!(header(&bytes, 0, 0x1080).is_err());
        assert!(header(&bytes, 0x1000, 1 << 33).is_err());
        assert!(header(&bytes, u64::MAX - 60, 0).is_err());
        assert!(header(&bytes, 0x1000, u64::MAX).is_err());
    }
}
