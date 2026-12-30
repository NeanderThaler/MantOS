#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;
use sdk::service::{Error, Service};

mod adapter;
mod usb;
mod wifi;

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
    let mut usb = usb::Usb::new();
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
                    command if command.starts_with(b"usb-") => {
                        let mut reply = usb::Line::new();
                        usb.run(command, &mut reply);
                        let _ = request.reply(reply.bytes());
                        // A request may have taken some time.
                        let _ = service.alive();
                    }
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
    // A program which is not the module must not get the device.
    if &name[..length] == b"usb-probe" {
        return usb::probe();
    }
    if &name[..length] == b"adapter" {
        return match Service::register_module("adapter") {
            Ok(service) => adapter::serve(service),
            Err(_) => 1,
        };
    }
    if &name[..length] == b"wifi-probe" {
        let mut what = [0u8; 16];
        let length = sdk::argument(1, &mut what).unwrap_or(0);
        return wifi::probe(&what[..length]);
    }
    if &name[..length] == b"wifi" {
        return match Service::register_module("wifi") {
            Ok(service) => wifi::serve(service),
            Err(_) => 1,
        };
    }
    serve(version)
}
