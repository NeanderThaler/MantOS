#![no_std]
#![cfg_attr(not(test), no_main)]

mod core;
mod protocol;
mod service;

#[cfg(test)]
extern crate std;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &::core::panic::PanicInfo) -> ! {
    // Abnormal process termination is reclaimed by the kernel. Normal service
    // exits use the mixer shutdown guard in the service loop.
    mantos_sdk::exit(1)
}

// The kernel broker owns device periods and the handle mapping. This supervised
// module only serves the fixed message protocol and never accesses audio hardware.
#[cfg(not(test))]
static mut MIXER: core::Mixer = core::Mixer::new();
#[cfg(not(test))]
static mut MESSAGE_BUFFER: [u8; protocol::MAX_MESSAGE_SIZE] = [0; protocol::MAX_MESSAGE_SIZE];

#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let service = match mantos_sdk::service::Service::register_module("audio-service") {
        Ok(service) => service,
        Err(_) => return 1,
    };
    let mut bus = service::ServiceBus::new(&service);
    // The mixer is static because its fixed rings are larger than a small
    // program stack. The service has one instance and no concurrent access.
    let mixer = unsafe { &mut *::core::ptr::addr_of_mut!(MIXER) };
    let buffer = unsafe { &mut *::core::ptr::addr_of_mut!(MESSAGE_BUFFER) };
    service::run(&mut bus, mixer, buffer)
}
