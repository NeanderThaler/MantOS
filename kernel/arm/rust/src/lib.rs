#![no_std]
#![cfg_attr(rtl8188cus_wpa, feature(type_alias_impl_trait))]

pub mod board;
pub mod boot_selection;
pub use mantos_core::{block, fat32, filesystem, partition};
pub mod card;
#[cfg(any(test, feature = "sd-modules"))]
pub mod card_modules;
pub mod card_programs;
#[cfg(target_arch = "arm")]
pub mod clock;
#[cfg(target_arch = "arm")]
pub mod console;
#[cfg(target_arch = "arm")]
pub mod cpu;
pub mod driver;
#[cfg(any(target_arch = "arm", test))]
#[allow(dead_code)]
pub mod dwc;
pub use mantos_core::elf as elf32;
pub mod gpio;
#[cfg(any(test, all(target_arch = "arm", feature = "hdmi")))]
pub mod hdmi;
#[cfg(target_arch = "arm")]
pub mod interrupts;
// The host library has no hardware code which uses it.
#[cfg_attr(not(any(target_arch = "arm", test)), allow(dead_code))]
pub mod memory;
pub mod memory_map;
pub mod mmio;
#[cfg(target_arch = "arm")]
pub mod native_card;
// Both write to the card.
#[cfg(not(feature = "sd-read"))]
pub mod native_log;
#[cfg(target_arch = "arm")]
pub mod network;
#[cfg(any(test, all(target_arch = "arm", feature = "serial-network")))]
mod serial_frame;
pub mod platform;
#[cfg(not(feature = "sd-read"))]
pub mod preallocated_log;
#[cfg(any(target_arch = "arm", feature = "usb-thread"))]
pub mod process;
#[cfg(target_arch = "arm")]
pub mod random;
#[cfg(target_arch = "arm")]
pub mod sched;
#[cfg(any(test, feature = "sd-speed"))]
pub mod sd_speed;
#[cfg(all(target_arch = "arm", not(feature = "tab")))]
pub mod screen;
#[cfg(all(target_arch = "arm", feature = "tab"))]
#[path = "tab/picture.rs"]
pub mod screen;
pub mod sdhost;
// Host builds leave out the adapter below and would report the crate as unused.
use ::smsc95xx as _;
// Only the system's USB thread with real USB calls it.
#[cfg(any(target_arch = "arm", test))]
#[allow(dead_code)]
mod smsc95xx;
pub mod spi;
pub mod st7789;
#[cfg(any(target_arch = "arm", test))]
pub mod usb_diagnosis;
#[cfg(any(target_arch = "arm", test))]
pub mod usb_service;
#[cfg(any(target_arch = "arm", test))]
pub mod usb_storage;
#[cfg(feature = "usb-thread")]
pub mod usb_watchdog;
#[cfg(feature = "usb-thread")]
pub mod usb_files;
#[cfg(feature = "usb-thread")]
pub mod usb_thread;
/// Drivers of the Galaxy Tab S.
pub mod tab;
pub mod target;

#[cfg(test)]
mod driver_contracts;
#[cfg(test)]
mod kernel_fixture;

#[cfg(any(target_arch = "arm", test))]
pub mod discovery;
#[cfg(any(target_arch = "arm", test))]
pub mod enumerate;
#[cfg(any(target_arch = "arm", test))]
pub mod hid;
#[cfg(any(target_arch = "arm", test))]
pub mod input;
#[cfg(any(target_arch = "arm", test))]
#[allow(dead_code)]
pub mod usb;
#[cfg(any(target_arch = "arm", test))]
pub mod usb_descriptors;

#[no_mangle]
pub extern "C" fn mantos_arm_smoke(value: u32) -> u32 {
    value.wrapping_mul(0x9e37_79b9).rotate_left(7) ^ 0xa5a5_5a5a
}

#[no_mangle]
pub extern "C" fn mantos_arm_smoke_f32(value: f32) -> f32 {
    value * 0.5 + 1.0
}
