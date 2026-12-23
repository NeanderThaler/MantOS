#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

#[cfg(all(not(test), target_os = "none"))]
use mantos_sdk as sdk;

mod app;
mod browser;
mod document;
mod editor;
mod markdown;

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::exit(1)
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let Some(id) = app::initialize_terminal() else {
        return 1;
    };
    app::run(id)
}
