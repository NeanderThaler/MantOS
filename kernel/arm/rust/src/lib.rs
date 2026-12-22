#![no_std]

pub mod board;
pub mod block;
pub mod card;
#[cfg(target_arch = "arm")]
pub mod console;
pub mod driver;
pub mod elf32;
pub mod fat32;
pub mod filesystem;
pub mod gpio;
#[cfg(target_arch = "arm")]
pub mod interrupts;
pub mod lfn;
pub mod memory;
pub mod mmio;
#[cfg(target_arch = "arm")]
pub mod native_card;
pub mod native_log;
pub mod partition;
pub mod preallocated_log;
#[cfg(target_arch = "arm")]
pub mod process;
#[cfg(target_arch = "arm")]
pub mod sched;
pub mod sd;
pub mod sdhost;
pub mod spi;
pub mod st7789;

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
pub mod dwc;
#[cfg(any(target_arch = "arm", test))]
pub mod usb;

#[no_mangle]
pub extern "C" fn mantos_arm_smoke(value: u32) -> u32 {
    value.wrapping_mul(0x9e37_79b9).rotate_left(7) ^ 0xa5a5_5a5a
}

#[no_mangle]
pub extern "C" fn mantos_arm_smoke_f32(value: f32) -> f32 {
    value * 0.5 + 1.0
}
