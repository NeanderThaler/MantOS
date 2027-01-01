#![no_std]

#[inline(never)]
#[no_mangle]
pub fn float_add(left: f64, right: f64) -> f64 {
    left + right
}

#[inline(never)]
#[no_mangle]
pub fn float_multiply(left: f32, right: f32) -> f32 {
    left * right
}
