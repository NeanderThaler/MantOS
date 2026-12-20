pub const HEADER_SIZE: usize = 36;
pub const MODULE_MAGIC: u32 = 0x4d414e53;
pub const MODULE_FORMAT_VERSION: u16 = 1;
pub const MODULE_ABI_VERSION: u16 = 1;
pub const MODULE_ARCH_X86_64: u32 = 0x3864;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleLayout {
    pub init_offset: usize,
    pub exit_offset: usize,
    pub image_size: usize,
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

pub fn validate_image(image: &[u8]) -> Result<ModuleLayout, i32> {
    if image.len() < HEADER_SIZE {
        return Err(-4);
    }
    if u32_at(image, 0) != MODULE_MAGIC {
        return Err(-5);
    }
    if u16_at(image, 4) != MODULE_FORMAT_VERSION || u16_at(image, 6) != MODULE_ABI_VERSION {
        return Err(-6);
    }
    if u32_at(image, 8) != MODULE_ARCH_X86_64 || u32_at(image, 12) != 0 {
        return Err(-7);
    }

    let code_size = u32_at(image, 24) as usize;
    let data_size = u32_at(image, 28) as usize;
    let relocation_count = u32_at(image, 32) as usize;
    if code_size == 0 || relocation_count != 0 {
        return Err(-8);
    }
    let image_size = HEADER_SIZE
        .checked_add(code_size)
        .and_then(|size| size.checked_add(data_size))
        .ok_or(-9)?;
    if image_size > image.len() {
        return Err(-10);
    }

    let init_offset = u32_at(image, 16) as usize;
    let exit_offset = u32_at(image, 20) as usize;
    if init_offset < HEADER_SIZE
        || exit_offset < HEADER_SIZE
        || init_offset >= image_size
        || exit_offset >= image_size
    {
        return Err(-11);
    }

    Ok(ModuleLayout {
        init_offset,
        exit_offset,
        image_size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_image() -> [u8; 64] {
        let mut image = [0u8; 64];
        image[0..4].copy_from_slice(&MODULE_MAGIC.to_le_bytes());
        image[4..6].copy_from_slice(&MODULE_FORMAT_VERSION.to_le_bytes());
        image[6..8].copy_from_slice(&MODULE_ABI_VERSION.to_le_bytes());
        image[8..12].copy_from_slice(&MODULE_ARCH_X86_64.to_le_bytes());
        image[16..20].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        image[20..24].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        image[24..28].copy_from_slice(&1u32.to_le_bytes());
        image
    }

    #[test]
    fn accepts_valid_layout() {
        let layout = validate_image(&valid_image()).unwrap();
        assert_eq!(layout.init_offset, HEADER_SIZE);
        assert_eq!(layout.exit_offset, HEADER_SIZE);
        assert_eq!(layout.image_size, HEADER_SIZE + 1);
    }

    #[test]
    fn rejects_truncated_header() {
        assert_eq!(validate_image(&[0u8; 35]), Err(-4));
    }

    #[test]
    fn rejects_bad_magic() {
        let mut image = valid_image();
        image[0] ^= 0xff;
        assert_eq!(validate_image(&image), Err(-5));
    }

    #[test]
    fn rejects_relocations_for_now() {
        let mut image = valid_image();
        image[32..36].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(validate_image(&image), Err(-8));
    }

    #[test]
    fn rejects_entry_past_image() {
        let mut image = valid_image();
        image[20..24].copy_from_slice(&37u32.to_le_bytes());
        assert_eq!(validate_image(&image), Err(-11));
    }

    #[test]
    fn rejects_truncated_sections() {
        let mut image = valid_image();
        image[24..28].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(validate_image(&image), Err(-10));
    }
}
