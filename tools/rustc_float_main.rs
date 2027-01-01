#![no_std]
#![no_main]

extern crate floatlib;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[no_mangle]
pub extern "C" fn _start() -> usize {
    let sum = floatlib::float_add(1.25, 2.5);
    let product = floatlib::float_multiply(1.5, 2.0);
    if sum == 3.75 && product == 3.0 {
        91
    } else {
        1
    }
}
