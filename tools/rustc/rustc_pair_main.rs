#![no_std]
#![no_main]

extern crate pair;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[no_mangle]
pub extern "C" fn _start() -> usize {
    pair::pair_add(40, 47)
}
