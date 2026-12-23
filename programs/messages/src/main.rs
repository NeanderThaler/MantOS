#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;

#[path = "../../worker/src/messages.rs"]
mod messages;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("messages panic\n");
    sdk::exit(1)
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut command = [0u8; 32];
    let Some(length) = sdk::argument(0, &mut command) else { return 2 };
    let mut text = [0u8; 512];
    let text_length = sdk::argument(1, &mut text).unwrap_or(0);
    messages::run(&command[..length], &text[..text_length])
}
