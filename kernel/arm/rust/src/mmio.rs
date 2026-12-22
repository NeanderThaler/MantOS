//! Checked MMIO register-window validation and a compile-only ARM adapter.
//!
//! `RegisterWindow` only validates addresses; it never accesses memory.
//! `Mmio` stores a caller-supplied physical mapping and implements
//! `RegisterIo` with volatile accesses only on ARM. Neither type maps memory,
//! initializes a device, or establishes hardware support.

#[cfg(target_arch = "arm")]
use crate::sdhost::{RegisterError, RegisterIo};
use crate::sdhost::{CONTROLLER_BASE, SDHBLC};

pub const SD_HOST_BASE: u32 = CONTROLLER_BASE;
/// Bytes through the last register used by the offline SD-host model.
pub const SD_HOST_WINDOW_SIZE: u32 = SDHBLC + 4;

const REGISTER_SIZE: u32 = 4;
const PHYSICAL_ADDRESS_SPACE_SIZE: u64 = u32::MAX as u64 + 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MmioError {
    EmptyWindow,
    UnalignedBase,
    UnalignedSize,
    AddressOverflow,
    MisalignedOffset,
    MisalignedAddress,
    OffsetOverflow,
    OffsetOutOfBounds,
    AddressOutOfBounds,
}

/// A validated, half-open physical window containing aligned 32-bit registers.
///
/// This type performs no memory access and is suitable for host-side validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegisterWindow {
    base: u32,
    size: u32,
}

impl RegisterWindow {
    /// Validates a window without mapping or accessing it.
    ///
    /// The window must be nonempty, 32-bit aligned, and contained in the u32
    /// physical address space. Its size is a byte count and must be a multiple
    /// of the register width.
    pub const fn new(base: u32, size: u32) -> Result<Self, MmioError> {
        if size == 0 {
            return Err(MmioError::EmptyWindow);
        }
        if base & (REGISTER_SIZE - 1) != 0 {
            return Err(MmioError::UnalignedBase);
        }
        if size & (REGISTER_SIZE - 1) != 0 {
            return Err(MmioError::UnalignedSize);
        }
        if base as u64 + size as u64 > PHYSICAL_ADDRESS_SPACE_SIZE {
            return Err(MmioError::AddressOverflow);
        }
        Ok(Self { base, size })
    }

    pub const fn base(&self) -> u32 {
        self.base
    }

    pub const fn size(&self) -> u32 {
        self.size
    }

    /// Converts a register offset to a checked physical address.
    pub fn offset_address(&self, offset: u32) -> Result<u32, MmioError> {
        if offset & (REGISTER_SIZE - 1) != 0 {
            return Err(MmioError::MisalignedOffset);
        }
        let end = offset
            .checked_add(REGISTER_SIZE)
            .ok_or(MmioError::OffsetOverflow)?;
        if end > self.size {
            return Err(MmioError::OffsetOutOfBounds);
        }
        self.base
            .checked_add(offset)
            .ok_or(MmioError::AddressOverflow)
    }

    /// Converts an aligned physical register address to a checked offset.
    pub fn address_offset(&self, address: u32) -> Result<u32, MmioError> {
        if address & (REGISTER_SIZE - 1) != 0 {
            return Err(MmioError::MisalignedAddress);
        }
        let address = address as u64;
        let base = self.base as u64;
        let end = base + self.size as u64;
        if address < base || address >= end {
            return Err(MmioError::AddressOutOfBounds);
        }
        let offset = address - base;
        if offset + REGISTER_SIZE as u64 > self.size as u64 {
            return Err(MmioError::AddressOutOfBounds);
        }
        Ok(offset as u32)
    }
}

/// A caller-mapped physical register window implementing register I/O traits.
pub struct Mmio {
    window: RegisterWindow,
}

impl Mmio {
    /// Creates an adapter for an existing identity-mapped physical window.
    ///
    /// # Safety
    ///
    /// The caller must ensure that the physical addresses are identity-mapped
    /// for volatile 32-bit accesses, exclusively owned by this adapter, and
    /// valid for its entire lifetime. This constructor only checks arithmetic;
    /// it does not create or verify a mapping.
    pub unsafe fn from_identity_mapped(base: u32, size: u32) -> Result<Self, MmioError> {
        Ok(Self {
            window: RegisterWindow::new(base, size)?,
        })
    }

    /// Creates an adapter for the offline model's SD-host register window.
    ///
    /// # Safety
    ///
    /// The same identity-mapping requirements as [`Mmio::from_identity_mapped`]
    /// apply. This does not initialize a card or claim that the physical device
    /// is usable.
    pub unsafe fn sd_host() -> Result<Self, MmioError> {
        Self::from_identity_mapped(SD_HOST_BASE, SD_HOST_WINDOW_SIZE)
    }

    /// Creates an adapter for the BCM2835 GPIO register window.
    ///
    /// # Safety
    ///
    /// The caller must provide an identity-mapped, exclusively owned GPIO
    /// window valid for the adapter's entire lifetime.
    pub unsafe fn gpio() -> Result<Self, MmioError> {
        Self::from_identity_mapped(crate::gpio::GPIO_BASE, crate::gpio::GPIO_WINDOW_SIZE)
    }

    /// Creates an adapter for the BCM2835 SPI0 register window.
    ///
    /// # Safety
    ///
    /// The caller must provide an identity-mapped, exclusively owned SPI0
    /// window valid for the adapter's entire lifetime.
    pub unsafe fn spi() -> Result<Self, MmioError> {
        Self::from_identity_mapped(crate::spi::SPI_BASE, crate::spi::SPI_WINDOW_SIZE)
    }

    pub fn window(&self) -> &RegisterWindow {
        &self.window
    }
}

#[cfg(target_arch = "arm")]
impl Mmio {
    fn pointer(&self, address: u32) -> Result<*mut u32, MmioError> {
        let offset = self.window.address_offset(address)?;
        let address = self.window.offset_address(offset)?;
        Ok(address as *mut u32)
    }
}

#[cfg(target_arch = "arm")]
impl RegisterIo for Mmio {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        let pointer = self.pointer(address).map_err(|_| RegisterError::Failed)?;
        // SAFETY: The unsafe constructor requires a valid exclusive mapping,
        // and `pointer` validates alignment and the complete register bounds.
        Ok(unsafe { core::ptr::read_volatile(pointer) })
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        let pointer = self.pointer(address).map_err(|_| RegisterError::Failed)?;
        // SAFETY: The unsafe constructor requires a valid exclusive mapping,
        // and `pointer` validates alignment and the complete register bounds.
        unsafe { core::ptr::write_volatile(pointer, value) };
        Ok(())
    }

    fn micros(&mut self) -> Option<u32> {
        Some(crate::board::now())
    }
}

#[cfg(target_arch = "arm")]
impl RegisterIo for &mut Mmio {
    fn read(&mut self, address: u32) -> Result<u32, RegisterError> {
        RegisterIo::read(&mut **self, address)
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), RegisterError> {
        RegisterIo::write(&mut **self, address, value)
    }

    fn micros(&mut self) -> Option<u32> {
        RegisterIo::micros(&mut **self)
    }
}

#[cfg(target_arch = "arm")]
impl crate::gpio::RegisterIo for Mmio {
    fn read(&mut self, address: u32) -> Result<u32, crate::driver::DriverError> {
        let pointer = self
            .pointer(address)
            .map_err(|_| crate::driver::DriverError::Io)?;
        // SAFETY: The constructor requires an exclusive valid mapping, and
        // `pointer` checks alignment and the complete register bounds.
        Ok(unsafe { core::ptr::read_volatile(pointer) })
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), crate::driver::DriverError> {
        let pointer = self
            .pointer(address)
            .map_err(|_| crate::driver::DriverError::Io)?;
        // SAFETY: The constructor requires an exclusive valid mapping, and
        // `pointer` checks alignment and the complete register bounds.
        unsafe { core::ptr::write_volatile(pointer, value) };
        Ok(())
    }
}

#[cfg(target_arch = "arm")]
impl crate::spi::RegisterIo for Mmio {
    fn read(&mut self, address: u32) -> Result<u32, crate::driver::DriverError> {
        let pointer = self
            .pointer(address)
            .map_err(|_| crate::driver::DriverError::Io)?;
        // SAFETY: The constructor requires an exclusive valid mapping, and
        // `pointer` checks alignment and the complete register bounds.
        Ok(unsafe { core::ptr::read_volatile(pointer) })
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), crate::driver::DriverError> {
        let pointer = self
            .pointer(address)
            .map_err(|_| crate::driver::DriverError::Io)?;
        // SAFETY: The constructor requires an exclusive valid mapping, and
        // `pointer` checks alignment and the complete register bounds.
        unsafe { core::ptr::write_volatile(pointer, value) };
        Ok(())
    }
}
