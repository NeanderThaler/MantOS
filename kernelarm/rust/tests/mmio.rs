use mantos_arm_smoke::mmio::{MmioError, RegisterWindow, SD_HOST_BASE, SD_HOST_WINDOW_SIZE};
use mantos_arm_smoke::sdhost::{SDCMD, SDHBLC};

#[test]
fn validates_model_offsets_and_absolute_addresses() {
    let window = RegisterWindow::new(SD_HOST_BASE, SD_HOST_WINDOW_SIZE).unwrap();
    assert_eq!(window.base(), SD_HOST_BASE);
    assert_eq!(window.size(), SD_HOST_WINDOW_SIZE);
    assert_eq!(window.offset_address(SDCMD), Ok(SD_HOST_BASE + SDCMD));
    assert_eq!(window.offset_address(SDHBLC), Ok(SD_HOST_BASE + SDHBLC));
    assert_eq!(window.address_offset(SD_HOST_BASE + SDHBLC), Ok(SDHBLC));
    assert_eq!(
        window.offset_address(SD_HOST_WINDOW_SIZE - 4),
        Ok(SD_HOST_BASE + SD_HOST_WINDOW_SIZE - 4)
    );
}

#[test]
fn rejects_misaligned_overflowing_and_out_of_bounds_offsets() {
    let window = RegisterWindow::new(SD_HOST_BASE, SD_HOST_WINDOW_SIZE).unwrap();
    assert_eq!(window.offset_address(2), Err(MmioError::MisalignedOffset));
    assert_eq!(
        window.offset_address(SD_HOST_WINDOW_SIZE),
        Err(MmioError::OffsetOutOfBounds)
    );
    assert_eq!(
        window.offset_address(SD_HOST_WINDOW_SIZE + 4),
        Err(MmioError::OffsetOutOfBounds)
    );
    assert_eq!(
        window.offset_address(u32::MAX - 3),
        Err(MmioError::OffsetOverflow)
    );
}

#[test]
fn rejects_misaligned_and_out_of_bounds_addresses() {
    let window = RegisterWindow::new(SD_HOST_BASE, SD_HOST_WINDOW_SIZE).unwrap();
    assert_eq!(
        window.address_offset(SD_HOST_BASE + 2),
        Err(MmioError::MisalignedAddress)
    );
    assert_eq!(
        window.address_offset(SD_HOST_BASE - 4),
        Err(MmioError::AddressOutOfBounds)
    );
    assert_eq!(
        window.address_offset(SD_HOST_BASE + SD_HOST_WINDOW_SIZE),
        Err(MmioError::AddressOutOfBounds)
    );
    assert_eq!(
        window.address_offset(u32::MAX - 3),
        Err(MmioError::AddressOutOfBounds)
    );
}

#[test]
fn rejects_invalid_windows_without_accessing_memory() {
    assert_eq!(RegisterWindow::new(0, 0), Err(MmioError::EmptyWindow));
    assert_eq!(RegisterWindow::new(2, 4), Err(MmioError::UnalignedBase));
    assert_eq!(RegisterWindow::new(0, 2), Err(MmioError::UnalignedSize));
    assert_eq!(
        RegisterWindow::new(u32::MAX - 3, 8),
        Err(MmioError::AddressOverflow)
    );
}

#[test]
fn validates_the_last_physical_register_without_wrapping() {
    let window = RegisterWindow::new(u32::MAX - 3, 4).unwrap();
    assert_eq!(window.offset_address(0), Ok(u32::MAX - 3));
    assert_eq!(window.address_offset(u32::MAX - 3), Ok(0));
    assert_eq!(window.offset_address(4), Err(MmioError::OffsetOutOfBounds));
    assert_eq!(
        window.address_offset(u32::MAX),
        Err(MmioError::MisalignedAddress)
    );
}
