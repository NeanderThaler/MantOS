#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

mod arch;
mod console;
mod drivers;
mod fault;
mod fs;
mod modules;
mod net;
mod process;
mod program;
mod random;
mod sched;
mod shell;

#[cfg(any(test, not(target_os = "none")))]
mod host_stubs;

use drivers::{ata::AtaDrive, serial, timer, vga};

extern "C" fn shell_thread() {
    shell::run();
}

fn serial_hex(value: u64) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for shift in (0..16).rev() {
        serial::write(HEX[((value >> (shift * 4)) & 0xf) as usize]);
    }
}

fn log_boot_checkpoint(checkpoint: &mantos_core::boot::Checkpoint) {
    serial::write_str("boot: memory checkpoint start=0x");
    serial_hex(checkpoint.window.start());
    serial::write_str(" end=0x");
    serial_hex(checkpoint.window.end());
    serial::write_str(" usable=0x");
    serial_hex(checkpoint.usable_bytes);
    serial::write_str("\n");
}

#[no_mangle]
extern "C" fn kernel_main() -> ! {
    serial::init();
    let selected_set = unsafe { core::ptr::read_volatile(0x9004 as *const u16) };
    arch::x86_64::boot::set_kernel_set(selected_set);
    serial::write_str("boot: kernel set=");
    serial::write_str(match selected_set {
        1 => "current",
        2 => "fallback",
        0 => "legacy",
        _ => "unknown",
    });
    serial::write_str("\n");
    serial::write_str("K6\n");

    vga::clear();
    vga::write_str("MantOS 64");

    process::allocator::init();
    let initialization = match drivers::e1000::network_checkpoint()
        .and_then(arch::x86_64::boot::validate)
    {
        Ok(initialization) => initialization,
        Err(error) => {
            serial::write_str("boot: invalid memory checkpoint; startup stopped\n");
            let _ = error;
            loop {
                core::hint::spin_loop();
            }
        }
    };
    log_boot_checkpoint(&initialization.checkpoint());
    let _network_ready = match arch::x86_64::boot::initialize(initialization) {
        Ok(ready) => {
            if !ready {
                serial::write_str("boot: network DMA disabled\n");
            }
            ready
        }
        Err(error) => {
            serial::write_str("boot: initialization stage failed; startup stopped\n");
            let _ = error;
            loop {
                core::hint::spin_loop();
            }
        }
    };

    let mut ata = AtaDrive::new();
    ata.init();
    let mut sector = [0u8; 512];
    let ata_ok = ata.read_sector(0, &mut sector) && sector[510] == 0x55 && sector[511] == 0xaa;
    serial::write(if ata_ok { b'A' } else { b'a' });
    serial::write(b'\n');

    let mut file_data = [0u8; 65536];
    let fat_ok = if fs::mount(ata) {
        fs::file_system()
            .and_then(|mut fat| fat.read_file("KERNEL.SYS", &mut file_data))
            .is_some()
    } else {
        false
    };
    serial::write(if fat_ok { b'F' } else { b'f' });
    serial::write(b'\n');
    let _ = mantos_core::file_calls::reload_layout::<process::Pc>();
    unsafe { crate::net::configure_from_disk() };

    let module_path = "/modules/example.mod";
    let module_load = modules::load(module_path);
    serial::write(if module_load == 0 { b'L' } else { b'l' });
    let module_unload = modules::unload(module_path);
    serial::write(if module_unload == 0 { b'U' } else { b'u' });
    let module_reload = modules::reload(module_path);
    serial::write(if module_reload == 0 { b'R' } else { b'r' });
    let module_final_unload = modules::unload(module_path);
    serial::write(if module_final_unload == 0 { b'X' } else { b'x' });

    serial::write(b'\n');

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

    let driver_path = "/modules/driver.mod";
    let driver_load = modules::load(driver_path);
    serial::write(if driver_load == 0 { b'D' } else { b'd' });
    let driver_write = crate::drivers::registry::write("example", b'W');
    serial::write(if driver_write == 0 { b'W' } else { b'w' });
    let driver_acquire = crate::drivers::registry::acquire("example");
    let driver_busy = if driver_acquire {
        modules::unload(driver_path)
    } else {
        -1
    };
    serial::write(if driver_busy == -3 { b'B' } else { b'b' });
    if driver_acquire {
        crate::drivers::registry::release("example");
    }
    let driver_interrupt = crate::drivers::registry::enter_interrupt("example");
    let driver_interrupt_busy = if driver_interrupt {
        modules::unload(driver_path)
    } else {
        -1
    };
    serial::write(if driver_interrupt_busy == -3 { b'N' } else { b'n' });
    if driver_interrupt {
        crate::drivers::registry::leave_interrupt("example");
    }
    let driver_unload = modules::unload(driver_path);
    serial::write(if driver_unload == 0 { b'U' } else { b'u' });
    let driver_reload = modules::reload(driver_path);
    serial::write(if driver_reload == 0 { b'R' } else { b'r' });
    let driver_write_reload = crate::drivers::registry::write("example", b'V');
    serial::write(if driver_write_reload == 0 { b'V' } else { b'v' });
    let driver_final_unload = modules::unload(driver_path);
    serial::write(if driver_final_unload == 0 { b'X' } else { b'x' });
    let discovered = modules::load_all("/modules");
    serial::write(if discovered == 2 { b'S' } else { b's' });
    let discovery_example_unload = modules::unload("/modules/example.mod");
    let discovery_driver_unload = modules::unload("/modules/driver.mod");
    serial::write(
        if discovery_example_unload == 0 && discovery_driver_unload == 0 {
            b'X'
        } else {
            b'x'
        },
    );
    serial::write(b'\n');

    sched::spawn(shell_thread);
    arch::x86_64::idt::disable_interrupts();
    sched::start();
}
