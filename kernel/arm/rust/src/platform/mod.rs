//! What differs between the boards: where their memory is, and in `pi.rs` or
//! `tab.rs` the devices that the kernel itself needs. The feature `tab` selects the
//! Galaxy Tab S; without it this is the Raspberry Pi. What differs between the
//! processors is in `cpu.rs`.

const MIB: usize = 1 << 20;

/// Where a board has its memory. All ranges are whole MiB.
pub struct MemoryLayout {
    /// The kernel image is in the first MiB from here.
    pub ram_start: usize,
    /// MiB of the kernel's code and data, below the memory that devices use.
    pub kernel_sections: usize,
    /// MiB from the start of RAM that are never handed out.
    pub reserved: usize,
    /// The kernel uses no RAM from here on.
    pub ram_limit: usize,
    /// Start and end of the device registers.
    pub devices: (usize, usize),
    /// Start and end of RAM that keeps its content across a restart. It is never
    /// handed out or cached.
    pub kept: &'static [(usize, usize)],
    /// Memory that the kernel sees at another address: virtual, physical and
    /// length. It is never cached. The virtual address must be below 1 GiB, and
    /// neither in RAM, at the devices nor from 4 to 8 MiB.
    pub windows: &'static [(usize, usize, usize)],
}

/// Raspberry Pi 1. The firmware's device tree says how much of the RAM is its own.
pub const PI: MemoryLayout = MemoryLayout {
    ram_start: 0,
    kernel_sections: 3,
    reserved: 8,
    ram_limit: 0x2000_0000,
    devices: (0x2000_0000, 0x2100_0000),
    kept: &[],
    windows: &[],
};

/// Where the kernel sees the screen memory of the tablet and Android's
/// ram_console, the log that survives a restart. Both are physically in the
/// addresses of the programs' extra memory: 0x6700_0000 and 0x4000_0000.
pub const TAB_SCREEN: usize = 0x1800_0000;
pub const TAB_LOG: usize = 0x1a00_0000;
/// 16 MiB of cached RAM for the picture of the desktop, which the 2D accelerator
/// shows on the screen. The kernel sees it at its physical address.
pub const TAB_PICTURE: usize = 0x2080_0000;
/// Cached RAM behind the picture for the Wi-Fi chip's firmware and settings
/// from the microSD card. The kernel's 4 MiB have no room for them, and they
/// are larger than the largest block of the allocator.
pub const TAB_WIFI_FILES: usize = TAB_PICTURE + 16 * MIB;
pub const TAB_WIFI_FILES_BYTES: usize = MIB;

/// Galaxy Tab S 10.5. It has 3 GiB, but extra memory of programs starts at 1 GiB.
pub const TAB: MemoryLayout = MemoryLayout {
    ram_start: 0x2000_0000,
    // With the Wi-Fi firmware.
    kernel_sections: 4,
    // Up to the end of [`TAB_WIFI_FILES`].
    reserved: 25,
    ram_limit: 0x4000_0000,
    devices: (0x1000_0000, 0x1500_0000),
    // Holds other logs that survive a restart, from 0x25ff_0000 to 0x2644_0000.
    kept: &[(0x25f0_0000, 0x2650_0000)],
    windows: &[(TAB_SCREEN, 0x6700_0000, 16 * MIB), (TAB_LOG, 0x4000_0000, 2 * MIB)],
};

const _: () = {
    use crate::tab::wifi_files::{FIRMWARE_ROOM, NVRAM_ROOM};

    assert!(FIRMWARE_ROOM + NVRAM_ROOM <= TAB_WIFI_FILES_BYTES);
    assert!(TAB_WIFI_FILES + TAB_WIFI_FILES_BYTES <= TAB.ram_start + TAB.reserved * MIB);
};

/// Where the kernel accesses the physical memory of a window now: in the window
/// while memory protection is on, else where it is.
#[cfg(target_arch = "arm")]
pub fn window_address(physical: usize) -> usize {
    let window = LAYOUT.windows.iter().find(|&&(_, start, length)| {
        (start..start + length).contains(&physical)
    });
    match window {
        Some(&(address, start, _)) if crate::cpu::memory_protected() => address + (physical - start),
        _ => physical,
    }
}

#[cfg(not(feature = "tab"))]
pub const LAYOUT: MemoryLayout = PI;
#[cfg(feature = "tab")]
pub const LAYOUT: MemoryLayout = TAB;

#[cfg(all(target_arch = "arm", not(feature = "tab")))]
mod pi;
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
pub use pi::*;
#[cfg(all(target_arch = "arm", feature = "tab"))]
mod tab;
#[cfg(all(target_arch = "arm", feature = "tab"))]
pub use tab::*;
