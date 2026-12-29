#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(not(test), target_os = "none"))]
mod app;
#[cfg(all(not(test), target_os = "none"))]
mod text;

#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    mantos_sdk::exit(1)
}

#[cfg(all(not(test), target_os = "none"))]
#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    // The desktop names the terminal of its window; a shell does not.
    match app::initialize_terminal() {
        Some(id) => app::run(id),
        None => text::run(),
    }
}
