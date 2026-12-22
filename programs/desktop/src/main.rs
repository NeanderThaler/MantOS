#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

mod bmp;
mod canvas;
mod clipboard;
mod desktop;
mod geometry;
mod gui_screen;
mod label;
mod logo;
mod scene;
mod session_manager;
mod settings;
mod terminal_screen;
mod wallpaper;

#[cfg(all(not(test), target_os = "none"))]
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
