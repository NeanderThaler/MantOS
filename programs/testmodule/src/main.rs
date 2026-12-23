#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;
use sdk::service::{Error, Service};

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::exit(1)
}

fn answer(request: sdk::service::Request<'_>, version: &[u8]) {
    let _ = request.reply(version);
}

fn serve(version: &[u8]) -> u64 {
    let service = match Service::register_module("test-module") {
        Ok(service) => service,
        Err(_) => return 1,
    };
    let mut buffer = [0u8; 64];
    loop {
        match service.receive(&mut buffer, 400) {
            Ok(request) => {
                if service.alive().is_err() {
                    return 1;
                }
                match &buffer[..request.len()] {
                    b"crash" => sdk::exit(139),
                    b"hang" => loop {
                        core::hint::spin_loop()
                    },
                    b"end" => return 0,
                    _ => answer(request, version),
                }
            }
            Err(Error::Timeout) => {
                if service.alive().is_err() {
                    return 1;
                }
            }
            Err(Error::Ended) => return 0,
            Err(_) => return 1,
        }
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut name = [0u8; 64];
    let Some(length) = sdk::argument(0, &mut name) else {
        return 2;
    };
    if &name[..length] == b"never-ready" {
        loop {
            core::hint::spin_loop()
        }
    }
    #[cfg(feature = "fallback")]
    let version = b"fallback";
    #[cfg(not(feature = "fallback"))]
    let version = b"current";
    serve(version)
}
