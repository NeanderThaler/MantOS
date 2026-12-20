#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("panic\n");
    sdk::exit(1);
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    sdk::write_str("Hello from MantOS!\n");
    0
}
