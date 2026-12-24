use core::ptr;

pub const ADDRESS: usize = 0x9010;
pub const SIZE: usize = 56;
pub const MAGIC: u64 = 0x4d41_4e53_4f42_4952;
pub const FLAG_RAM_DISK: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RamHandoff {
    pub address: u64,
    pub bytes: u64,
    pub first_sector: u64,
    pub copied_sectors: u64,
    pub partition_sectors: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffError {
    InvalidMagic,
    InvalidFlags,
    InvalidRange,
}

fn read64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = 0u64;
    for index in 0..8 {
        value |= (bytes[offset + index] as u64) << (index * 8);
    }
    value
}

fn read32(bytes: &[u8], offset: usize) -> u32 {
    let mut value = 0u32;
    for index in 0..4 {
        value |= (bytes[offset + index] as u32) << (index * 8);
    }
    value
}

pub fn parse(bytes: &[u8]) -> Result<Option<RamHandoff>, HandoffError> {
    if bytes.len() < SIZE {
        return Err(HandoffError::InvalidRange);
    }
    if read64(bytes, 0) == 0 {
        return Ok(None);
    }
    if read64(bytes, 0) != MAGIC {
        return Err(HandoffError::InvalidMagic);
    }
    if read32(bytes, 8) != FLAG_RAM_DISK {
        return Err(HandoffError::InvalidFlags);
    }
    let handoff = RamHandoff {
        address: read64(bytes, 16),
        bytes: read64(bytes, 24),
        first_sector: read64(bytes, 32),
        copied_sectors: read64(bytes, 40),
        partition_sectors: read64(bytes, 48),
    };
    if handoff.address & 0xfff != 0
        || handoff.bytes == 0
        || handoff.bytes & 0x1ff != 0
        || handoff.copied_sectors == 0
        || handoff.copied_sectors != handoff.bytes / 512
        || handoff.partition_sectors < handoff.copied_sectors
        || handoff.first_sector == 0
        || handoff.first_sector > u32::MAX as u64
        || handoff.partition_sectors > u32::MAX as u64
        || handoff.address.checked_add(handoff.bytes).is_none()
        || handoff.first_sector.checked_add(handoff.partition_sectors).is_none()
    {
        return Err(HandoffError::InvalidRange);
    }
    Ok(Some(handoff))
}

pub fn read() -> Result<Option<RamHandoff>, HandoffError> {
    let mut bytes = [0u8; SIZE];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = unsafe { ptr::read_volatile((ADDRESS + index) as *const u8) };
    }
    parse(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> [u8; SIZE] {
        let mut bytes = [0u8; SIZE];
        bytes[0..8].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[8..12].copy_from_slice(&FLAG_RAM_DISK.to_le_bytes());
        bytes[16..24].copy_from_slice(&0x400000u64.to_le_bytes());
        bytes[24..32].copy_from_slice(&0x20000u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&2048u64.to_le_bytes());
        bytes[40..48].copy_from_slice(&256u64.to_le_bytes());
        bytes[48..56].copy_from_slice(&4096u64.to_le_bytes());
        bytes
    }

    #[test]
    fn accepts_valid_handoff_and_empty_area() {
        assert!(parse(&[0; SIZE]).unwrap().is_none());
        let parsed = parse(&valid()).unwrap().unwrap();
        assert_eq!(parsed.copied_sectors, 256);
        assert_eq!(parsed.partition_sectors, 4096);
    }

    #[test]
    fn rejects_bad_magic_flags_and_ranges() {
        let mut bytes = valid();
        bytes[0] ^= 1;
        assert_eq!(parse(&bytes), Err(HandoffError::InvalidMagic));
        let mut bytes = valid();
        bytes[8] = 0;
        assert_eq!(parse(&bytes), Err(HandoffError::InvalidFlags));
        let mut bytes = valid();
        bytes[24..32].copy_from_slice(&512u64.to_le_bytes());
        assert_eq!(parse(&bytes), Err(HandoffError::InvalidRange));
        let mut bytes = valid();
        bytes[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(parse(&bytes), Err(HandoffError::InvalidRange));
        let mut bytes = valid();
        bytes[32..40].copy_from_slice(&(u32::MAX as u64 + 1).to_le_bytes());
        assert_eq!(parse(&bytes), Err(HandoffError::InvalidRange));
    }
}
