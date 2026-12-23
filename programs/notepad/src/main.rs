#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

extern crate alloc;

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

mod app;
mod browser;
mod document;
mod editor;
mod markdown;

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let Some(id) = app::initialize_terminal() else {
        return 1;
    };
    app::run(id)
}
