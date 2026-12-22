#![no_std]

pub mod block;
pub mod driver;
pub mod elf32;
pub mod filesystem;
pub mod gpio;
pub mod mmio;
pub mod partition;
pub mod sd;
pub mod sdhost;
pub mod spi;
pub mod st7789;

#[cfg(test)]
mod driver_contracts;

#[no_mangle]
pub extern "C" fn mantos_arm_smoke(value: u32) -> u32 {
    value.wrapping_mul(0x9e37_79b9).rotate_left(7) ^ 0xa5a5_5a5a
}

#[no_mangle]
pub extern "C" fn mantos_arm_smoke_f32(value: f32) -> f32 {
    value * 0.5 + 1.0
}
