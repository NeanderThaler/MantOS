#![no_std]
#![no_main]

use core::panic::PanicInfo;

mod arch;
mod drivers;

use drivers::{ata::AtaDrive, keyboard, serial, timer, vga};

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[no_mangle]
extern "C" fn kernel_main() -> ! {
    serial::init();
    serial::write_str("K6\n");

    vga::clear();
    vga::write_str("MantOS 64");

    let mut ata = AtaDrive::new();
    ata.init();
    let mut sector = [0u8; 512];
    let ata_ok = ata.read_sector(0, &mut sector) && sector[510] == 0x55 && sector[511] == 0xaa;
    serial::write(if ata_ok { b'A' } else { b'a' });
    serial::write(b'\n');

    arch::x86_64::idt::init();
    timer::init();
    keyboard::init();
    arch::x86_64::idt::enable_interrupts();

    let start = timer::ticks();
    let mut spins = 0u32;
    while timer::ticks() - start < 10 && spins < 10_000_000 {
        spins += 1;
        core::hint::spin_loop();
    }

    if timer::ticks() - start >= 10 {
        serial::write(b'T');
    } else {
        serial::write(b'F');
    }
    serial::write(b'\n');

    let key_start = timer::ticks();
    let mut scanned = None;
    while scanned.is_none() && timer::ticks() - key_start < 200 {
        scanned = keyboard::read();
        if scanned.is_none() {
            core::hint::spin_loop();
        }
    }
    if let Some(scancode) = scanned {
        serial::write(b'K');
        serial::write(scancode);
        serial::write(b'\n');
    }

    loop {
        core::hint::spin_loop();
    }
}
