#![no_std]

#[inline(never)]
#[no_mangle]
pub fn pair_add(left: usize, right: usize) -> usize {
    left.wrapping_add(right)
}
