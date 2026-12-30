#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}

#[no_mangle]
pub extern "C" fn _start() -> usize {
    core::num::NonZeroUsize::new(21).map_or(1, |n| n.get() * 2)
}
