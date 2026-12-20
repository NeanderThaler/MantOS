#![no_std]
#![no_main]

use core::panic::PanicInfo;

use mantos_sdk as sdk;

mod desktop;
mod window_manager;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::exit(1)
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut info = sdk::GraphicsInfo::EMPTY;
    if !sdk::graphics_info(&mut info) {
        return 1;
    }
    desktop::run(info)
}
