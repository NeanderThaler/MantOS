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
mod handoff;
mod kernel_reload;
mod kernel_update;
mod net;
mod process;
mod program;
mod random;
mod sched;
mod shell;

#[cfg(any(test, not(target_os = "none")))]
mod host_stubs;

use drivers::{ata::AtaDrive, serial, timer, vga};
use mantos_core::files::FileSystem;

extern "C" fn shell_thread() {
    shell::run();
}

fn serial_hex(value: u64) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for shift in (0..16).rev() {
        serial::write(HEX[((value >> (shift * 4)) & 0xf) as usize]);
    }
}

fn ram_handoff_is_usable(description: &handoff::RamHandoff) -> bool {
    let Some(end) = description.address.checked_add(description.bytes) else {
        return false;
    };
    if description.address >= crate::process::physical::DIRECT_MAP_LIMIT
        || end > crate::process::physical::DIRECT_MAP_LIMIT
        || crate::process::physical::range_overlaps_reserved(description.address, end)
    {
        return false;
    }
    let Some(entries) = process::allocator::memory_map() else {
        return false;
    };
    process::allocator::range_is_usable(entries, description.address, end)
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
    kernel_update::initialize_early(selected_set);
    serial::write_str("boot: kernel set=");
    if selected_set & kernel_update::RELOADED_BIT != 0 {
        serial::write_str("(started by reload) ");
    }
    serial::write_str(match selected_set & kernel_update::SLOT_BITS {
        1 => "current",
        2 => "fallback",
        0 => "legacy",
        3 => "slot a",
        4 => "slot b",
        5 => "slot c",
        6 => "slot d",
        _ => "unknown",
    });
    serial::write_str("\n");
    serial::write_str("K6\n");

    vga::clear();
    vga::write_str("MantOS 64");

    process::allocator::init();
    let ram_handoff = match handoff::read() {
        Ok(value) => value,
        Err(_) => {
            serial::write_str("boot: invalid RAM disk handoff; startup stopped\n");
            loop { core::hint::spin_loop(); }
        }
    };
    if let Some(description) = &ram_handoff {
        if !ram_handoff_is_usable(description) {
            serial::write_str("boot: invalid RAM disk range; startup stopped\n");
            loop { core::hint::spin_loop(); }
        }
    }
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

    let mut file_data = [0u8; 65536];
    let ahci = drivers::ahci::AhciDrive::new();
    let ahci_mounted = ahci.is_some_and(|disk| fs::mount(fs::PcDisk::Ahci(disk)));
    if ahci_mounted {
        serial::write_str("boot: AHCI disk mounted\n");
    }
    let fat_ok = if ahci_mounted {
        true
    } else if let Some(description) = ram_handoff {
        serial::write_str("boot: RAM disk changes are lost at restart\n");
        vga::write_str("RAM disk: changes are lost at restart\n");
        fs::mount(fs::PcDisk::Ram(drivers::ram::RamDisk::new(description)))
    } else {
        let mut ata = AtaDrive::new();
        ata.init();
        let mut sector = [0u8; 512];
        let ata_ok = ata.read_sector(0, &mut sector) && sector[510] == 0x55 && sector[511] == 0xaa;
        serial::write(if ata_ok { b'A' } else { b'a' });
        serial::write(b'\n');
        fs::mount(fs::PcDisk::Ata(ata))
    };
    let fat_ok = if fat_ok {
        fs::file_system()
            .and_then(|mut fat| fat.read("KERNEL.SYS", &mut file_data))
            .is_some()
    } else {
        false
    };
    serial::write(if fat_ok { b'F' } else { b'f' });
    serial::write(b'\n');
    let _ = mantos_core::file_calls::reload_layout::<process::Pc>();
    kernel_update::watch();
    kernel_update::initialize(selected_set);
    unsafe { crate::net::configure_from_disk() };

    arch::x86_64::idt::enable_interrupts();
    mantos_core::modules::initialize::<process::Pc>();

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
    kernel_update::spawn_confirmation();
    arch::x86_64::idt::disable_interrupts();
    sched::start();
}
