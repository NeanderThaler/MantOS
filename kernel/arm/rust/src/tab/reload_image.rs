//! Checks a kernel image before the tablet starts it.
//!
//! The bootloader accepts an Android boot image, but a damaged or foreign image
//! can crash the tablet. This module reads the image header and the zImage header
//! of the raw kernel. It makes sure that the sizes agree and that the kernel fits
//! in the memory window reserved for it. It does not hash the image.

const PAGE: usize = 2048;
const MAGIC: &[u8; 8] = b"ANDROID!";
const TRAILER: &[u8; 16] = b"SEANDROIDENFORCE";
const KERNEL_SIZE: usize = 8;
const PAGE_SIZE: usize = 36;
const ZIMAGE_MAGIC_OFFSET: usize = 36;
const ZIMAGE_START_OFFSET: usize = 40;
const ZIMAGE_END_OFFSET: usize = 44;
/// Bytes needed to read the magic, start and end words.
const ZIMAGE_HEADER: usize = 48;
const ZIMAGE_MAGIC: u32 = 0x016f_2818;
const LOAD_ADDRESS: u32 = 0x2000_8000;
const IMAGE_LIMIT: u32 = 0x2040_0000;
/// The raw kernel must fit between the load address and the image limit.
const MAX_KERNEL: usize = (IMAGE_LIMIT - LOAD_ADDRESS) as usize;

/// Why an image was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// There are not enough bytes for the image or its zImage header.
    TooShort,
    /// The Android boot image magic or Samsung trailer is wrong.
    NotBootImage,
    /// Sizes in the headers do not agree.
    WrongSizes,
    /// The raw kernel is not a MantOS tablet kernel.
    NotMantosTabletKernel,
    /// The raw kernel is larger than its memory window.
    TooLarge,
}

/// Returns the raw kernel in `file`, or why the image was refused.
///
/// The bootloader loads the kernel at `LOAD_ADDRESS`, whatever the Android header
/// says. Bytes after the trailer are ignored. The linker checks the BSS and stack;
/// this function checks the size of the raw kernel in the file.
pub fn kernel_of(file: &[u8]) -> Result<&[u8], Refused> {
    if file.len() < PAGE + TRAILER.len() {
        return Err(Refused::TooShort);
    }
    if file.get(..MAGIC.len()) != Some(&MAGIC[..]) {
        return Err(Refused::NotBootImage);
    }
    let kernel_size = word(file, KERNEL_SIZE).ok_or(Refused::TooShort)? as usize;
    let page_size = word(file, PAGE_SIZE).ok_or(Refused::TooShort)? as usize;
    if page_size != PAGE {
        return Err(Refused::WrongSizes);
    }
    if kernel_size > MAX_KERNEL {
        return Err(Refused::TooLarge);
    }
    let kernel_end = PAGE.checked_add(kernel_size).ok_or(Refused::WrongSizes)?;
    if kernel_end > file.len() {
        return Err(Refused::WrongSizes);
    }
    let padded = kernel_size
        .checked_add(PAGE - 1)
        .map(|size| size / PAGE * PAGE)
        .ok_or(Refused::WrongSizes)?;
    let trailer_at = PAGE.checked_add(padded).ok_or(Refused::WrongSizes)?;
    let trailer_end = trailer_at
        .checked_add(TRAILER.len())
        .ok_or(Refused::WrongSizes)?;
    if file.get(trailer_at..trailer_end) != Some(&TRAILER[..]) {
        return Err(Refused::NotBootImage);
    }
    let kernel = file.get(PAGE..kernel_end).ok_or(Refused::WrongSizes)?;
    if kernel.len() < ZIMAGE_HEADER {
        return Err(Refused::TooShort);
    }
    if word(kernel, ZIMAGE_MAGIC_OFFSET) != Some(ZIMAGE_MAGIC) {
        return Err(Refused::NotMantosTabletKernel);
    }
    // MantOS uses a relative start of zero, unlike a Linux zImage's absolute address.
    if word(kernel, ZIMAGE_START_OFFSET) != Some(0) {
        return Err(Refused::NotMantosTabletKernel);
    }
    // image.py writes the raw kernel's size into the end word.
    if word(kernel, ZIMAGE_END_OFFSET).map(|end| end as usize) != Some(kernel.len()) {
        return Err(Refused::WrongSizes);
    }
    Ok(kernel)
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_le_bytes(
        bytes.get(offset..end)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    fn put_word(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Makes the boot image format of image.py around a raw kernel.
    fn raw_image(kernel: &[u8]) -> Vec<u8> {
        let padded = (kernel.len() + PAGE - 1) / PAGE * PAGE;
        let mut image = std::vec![0; PAGE + padded + TRAILER.len()];
        image[..MAGIC.len()].copy_from_slice(MAGIC);
        put_word(&mut image, KERNEL_SIZE, kernel.len() as u32);
        put_word(&mut image, PAGE_SIZE, PAGE as u32);
        image[PAGE..PAGE + kernel.len()].copy_from_slice(kernel);
        image[PAGE + padded..].copy_from_slice(TRAILER);
        image
    }

    /// Makes a raw kernel with the header that entry.S and image.py write.
    fn mantos_kernel(size: usize) -> Vec<u8> {
        let mut kernel = std::vec![0; size];
        put_word(&mut kernel, ZIMAGE_MAGIC_OFFSET, ZIMAGE_MAGIC);
        put_word(&mut kernel, ZIMAGE_START_OFFSET, 0);
        put_word(&mut kernel, ZIMAGE_END_OFFSET, size as u32);
        kernel
    }

    #[test]
    fn accepts_a_good_image() {
        let kernel = mantos_kernel(64);
        let mut image = raw_image(&kernel);
        assert_eq!(kernel_of(&image), Ok(&kernel[..]));
        // A partition read can have bytes after the image's trailer.
        image.extend_from_slice(&[0; 32]);
        assert_eq!(kernel_of(&image), Ok(&kernel[..]));
    }

    #[test]
    fn refuses_too_short_images() {
        assert_eq!(kernel_of(&[]), Err(Refused::TooShort));
        assert_eq!(kernel_of(&raw_image(&[])), Err(Refused::TooShort));
        assert_eq!(kernel_of(&raw_image(&[0; 47])), Err(Refused::TooShort));
    }

    #[test]
    fn refuses_images_without_the_boot_format() {
        let kernel = mantos_kernel(64);
        let mut image = raw_image(&kernel);
        image[0] = b'X';
        assert_eq!(kernel_of(&image), Err(Refused::NotBootImage));

        let mut image = raw_image(&kernel);
        let last = image.len() - 1;
        image[last] ^= 1;
        assert_eq!(kernel_of(&image), Err(Refused::NotBootImage));
    }

    #[test]
    fn refuses_sizes_that_do_not_agree() {
        let kernel = mantos_kernel(64);
        let mut image = raw_image(&kernel);
        put_word(&mut image, PAGE_SIZE, PAGE as u32 * 2);
        assert_eq!(kernel_of(&image), Err(Refused::WrongSizes));

        let mut image = raw_image(&kernel);
        put_word(&mut image, KERNEL_SIZE, (kernel.len() + PAGE) as u32);
        assert_eq!(kernel_of(&image), Err(Refused::WrongSizes));

        let mut kernel = mantos_kernel(64);
        put_word(&mut kernel, ZIMAGE_END_OFFSET, 63);
        assert_eq!(
            kernel_of(&raw_image(&kernel)),
            Err(Refused::WrongSizes)
        );
    }

    #[test]
    fn refuses_a_kernel_without_the_mantos_zimage_header() {
        let mut kernel = mantos_kernel(64);
        put_word(&mut kernel, ZIMAGE_MAGIC_OFFSET, 0);
        assert_eq!(
            kernel_of(&raw_image(&kernel)),
            Err(Refused::NotMantosTabletKernel)
        );

        let mut kernel = mantos_kernel(64);
        put_word(&mut kernel, ZIMAGE_START_OFFSET, LOAD_ADDRESS);
        assert_eq!(
            kernel_of(&raw_image(&kernel)),
            Err(Refused::NotMantosTabletKernel)
        );
    }

    #[test]
    fn refuses_a_kernel_beyond_the_memory_window() {
        let mut image = raw_image(&mantos_kernel(64));
        put_word(&mut image, KERNEL_SIZE, (MAX_KERNEL + 1) as u32);
        assert_eq!(kernel_of(&image), Err(Refused::TooLarge));
        put_word(&mut image, KERNEL_SIZE, u32::MAX);
        assert_eq!(kernel_of(&image), Err(Refused::TooLarge));
    }
}
