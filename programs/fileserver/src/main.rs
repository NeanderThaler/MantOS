#![no_std]
#![cfg_attr(not(test), no_main)]

mod auth;
mod connection;
mod path;
mod request;
mod upload;

#[cfg(not(test))]
mod runtime;

#[cfg(test)]
extern crate std;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    mantos_sdk::write_str("fileserver panic\n");
    mantos_sdk::exit(1)
}

#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    runtime::main()
}
