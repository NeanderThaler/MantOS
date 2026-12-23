#![no_std]

pub mod board;
pub use mantos_core::{block, fat32, filesystem, partition};
pub mod card;
#[cfg(target_arch = "arm")]
pub mod console;
#[cfg(target_arch = "arm")]
pub mod cpu;
pub mod driver;
#[cfg(any(target_arch = "arm", test))]
#[allow(dead_code)]
pub mod dwc;
pub use mantos_core::elf as elf32;
#[cfg(target_arch = "arm")]
mod enumerate;
pub mod gpio;
#[cfg(target_arch = "arm")]
pub mod interrupts;
pub mod memory;
pub mod memory_map;
pub mod mmio;
#[cfg(target_arch = "arm")]
pub mod native_card;
pub mod native_log;
#[cfg(target_arch = "arm")]
pub mod network;
pub mod platform;
pub mod preallocated_log;
#[cfg(target_arch = "arm")]
pub mod process;
#[cfg(target_arch = "arm")]
pub mod sched;
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
pub mod screen;
#[cfg(all(target_arch = "arm", feature = "tab"))]
#[path = "tab/picture.rs"]
pub mod screen;
pub mod sd;
pub mod sdhost;
#[cfg(target_arch = "arm")]
mod smsc95xx;
pub mod spi;
pub mod st7789;
/// Drivers of the Galaxy Tab S.
pub mod tab;

#[cfg(test)]
mod driver_contracts;

#[cfg(any(target_arch = "arm", test))]
pub mod hid;
#[cfg(any(target_arch = "arm", test))]
pub mod input;
#[cfg(any(target_arch = "arm", test))]
pub mod discovery;
#[cfg(any(target_arch = "arm", test))]
#[allow(dead_code)]
pub mod usb;

#[no_mangle]
pub extern "C" fn mantos_arm_smoke(value: u32) -> u32 {
    value.wrapping_mul(0x9e37_79b9).rotate_left(7) ^ 0xa5a5_5a5a
}

#[no_mangle]
pub extern "C" fn mantos_arm_smoke_f32(value: f32) -> f32 {
    value * 0.5 + 1.0
}
