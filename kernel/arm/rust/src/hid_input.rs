//! Standalone ARM USB HID diagnostic. It does not install input syscalls.
#![no_std]
#![no_main]

use core::ptr::{addr_of_mut, write_volatile};

use mantos_arm_smoke::{
    board,
    discovery::{enumerate_device, enumerate_hub_port, read_hub},
    dwc::{Bounce, Dwc},
    hid::HidDevice,
    usb::{Error, Host},
};

const MAX_DEVICES: usize = 8;
const POLL_REPORTS: usize = 64;
const RESULT_PASSED: u32 = 0x600d_0000;

#[no_mangle]
pub static mut MANTOS_DTB: usize = 0;
#[no_mangle]
pub static mut HID_RESULT: u32 = 0;

fn register(
    host: &mut Dwc,
    devices: &mut [Option<HidDevice>; MAX_DEVICES],
    info: &mantos_arm_smoke::discovery::DeviceInfo,
) -> Result<usize, Error> {
    let mut added = 0;
    for index in 0..info.hid.len() {
        let configuration = info.hid.get(index).ok_or(Error::Descriptor)?;
        let mut device = HidDevice::with_route(info.route, info.address, configuration)
            .map_err(|_| Error::Unsupported)?;
        device.initialize(host)?;
        let slot = devices
            .iter_mut()
            .position(|slot| slot.is_none())
            .ok_or(Error::Buffer)?;
        devices[slot] = Some(device);
        added += 1;
    }
    Ok(added)
}

fn consume(events: mantos_arm_smoke::hid::InputEvents) {
    for event in events.as_slice() {
        mantos_arm_smoke::input::push(*event);
    }
}

fn run(host: &mut Dwc) -> Result<usize, Error> {
    mantos_arm_smoke::input::reset();
    let route = host.root_route()?;
    let mut devices: [Option<HidDevice>; MAX_DEVICES] = core::array::from_fn(|_| None);
    let mut found = 0;
    let info = enumerate_device(host, route, 1)?;
    if info.descriptor.class == 9 {
        // The B+ has its LAN9514 hub on the root port. Enumerate that hub with
        // the legacy high-speed control path, then scan its downstream ports.
        let hub = read_hub(host, 1)?;
        for port in 1..=hub.ports {
            let address = 1u8.checked_add(port).ok_or(Error::Buffer)?;
            if let Some(info) = enumerate_hub_port(host, &hub, port, address)? {
                found += register(host, &mut devices, &info)?;
            }
        }
    } else {
        found += register(host, &mut devices, &info)?;
    }

    let mut report = [0u8; 64];
    for _ in 0..POLL_REPORTS {
        let now_ms = u64::from(board::now() / 1000);
        for index in 0..MAX_DEVICES {
            let Some(device) = devices[index].as_mut() else {
                continue;
            };
            let disconnected = match device.poll(host, &mut report, now_ms) {
                Ok(Some(events)) => {
                    consume(events);
                    false
                }
                Ok(None) => false,
                Err(Error::Disconnected) => true,
                Err(error) => return Err(error),
            };
            if disconnected {
                consume(device.disconnect());
                devices[index] = None;
            } else {
                consume(device.repeat(now_ms));
            }
        }
        host.delay_us(10_000)?;
    }
    Ok(found)
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
    unsafe {
        write_volatile(addr_of_mut!(MANTOS_DTB), dtb);
        // The linker script reserves this low-RAM window. Caches are off here.
        static mut DMA: Bounce = Bounce::new();
        let result = match Dwc::init(addr_of_mut!(DMA), None) {
            Ok(mut host) => match run(&mut host) {
                Ok(found) if found != 0 => RESULT_PASSED,
                Ok(_) => 0x100 | Error::Unsupported as u32,
                Err(error) => 0x100 | error as u32,
            },
            Err(error) => 0x100 | error as u32,
        };
        write_volatile(addr_of_mut!(HID_RESULT), result);
        board::drain();
        loop {}
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
