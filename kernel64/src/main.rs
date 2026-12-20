#![no_std]
#![no_main]

use core::panic::PanicInfo;

mod arch;
mod drivers;
mod fs;
mod program;
mod sched;
mod shell;

use drivers::{ata::AtaDrive, keyboard, serial, timer, vga};

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

extern "C" fn shell_thread() {
    shell::run();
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

    let mut file_data = [0u8; 65536];
    let fat_ok = if fs::mount(ata) {
        fs::file_system()
            .and_then(|fat| fat.read_file("KERNEL.SYS", &mut file_data))
            .is_some()
    } else {
        false
    };
    serial::write(if fat_ok { b'F' } else { b'f' });
    serial::write(b'\n');

    arch::x86_64::idt::init();
    timer::init();
    keyboard::init();
    arch::x86_64::user::init();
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

    sched::spawn(shell_thread);
    arch::x86_64::idt::disable_interrupts();
    sched::start();
}
