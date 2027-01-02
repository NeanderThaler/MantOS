//! Reads the registers of a system call and answers those that need a PC driver.

use mantos_core::program_memory;
use mantos_core::runtime::Target;
use mantos_core::switching::Hardware;
use mantos_core::screen;
use mantos_core::syscall::*;

use crate::drivers::framebuffer::Display;
use crate::process::Pc;

fn kernel_install(address: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let Some(path) = copy_path::<Pc>(address, &mut path) else {
        return u64::MAX;
    };
    // Copying takes a while, and the clock must go on.
    let saved = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::enable_interrupts();
    let result = crate::kernel_update::install(path);
    let _ = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::interrupt_restore(saved);
    result as u64
}

fn kernel_reload(address: u64, digest_address: u64) -> u64 {
    let mut path = [0u8; PATH_CAPACITY];
    let Some(path) = copy_path::<Pc>(address, &mut path) else {
        return u64::MAX;
    };
    let mut digest = [0u8; 32];
    if digest_address != 0 && !<Pc as Target>::copy_from_user(digest_address, &mut digest) {
        return u64::MAX;
    }
    let saved = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::enable_interrupts();
    let result = crate::kernel_reload::reload(path, (digest_address != 0).then_some(&digest));
    let _ = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::interrupt_restore(saved);
    result as u64
}

fn kernel_usb(target: u64, source: u64, integrity: u64) -> u64 {
    let mut target_path = [0; PATH_CAPACITY];
    let mut source_path = [0; PATH_CAPACITY];
    let mut expected = [0; 36];
    let Some(target) = copy_path::<Pc>(target, &mut target_path) else { return u64::MAX };
    let source = if source != 0 {
        let Some(path) = copy_path::<Pc>(source, &mut source_path) else { return u64::MAX };
        Some(path)
    } else { None };
    if !<Pc as Target>::copy_from_user(integrity, &mut expected) {
        return u64::MAX;
    }
    let size = u32::from_le_bytes(expected[..4].try_into().unwrap());
    let digest = expected[4..].try_into().unwrap();
    let saved = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::enable_interrupts();
    let result = crate::usb_kernel_update::call(target, source, size, digest);
    let _ = <Pc as Hardware>::interrupt_save();
    <Pc as Hardware>::interrupt_restore(saved);
    result as u64
}

#[no_mangle]
pub extern "C" fn syscall_handler(number: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    match number {
        SYS_MEMORY_MAP => program_memory::map::<Pc>(arg1) as u64,
        SYS_MEMORY_UNMAP => program_memory::unmap::<Pc>(arg1, arg2) as u64,
        SYS_MEMORY_GUARD => program_memory::guard::<Pc>(arg1) as u64,
        SYS_RANDOM => crate::random::call(arg1, arg2, arg3),
        SYS_USB => crate::drivers::xhci::call(arg1),
        SYS_NET_ADAPTER => mantos_core::net_adapter::call::<Pc>(arg1),
        SYS_WIFI_DRIVER => crate::wifi::driver_call(arg1),
        SYS_SATA => crate::fs::sata_call(arg1, arg2, arg3),
        SYS_RESTART => crate::process::restart(),
        SYS_KERNEL_INSTALL => kernel_install(arg1),
        SYS_KERNEL_RELOAD => kernel_reload(arg1, arg2),
        SYS_KERNEL_USB => kernel_usb(arg1, arg2, arg3),
        SYS_WIFI_SCAN => crate::wifi::scan(),
        SYS_WIFI_NETWORKS => crate::wifi::networks(arg1, arg2),
        SYS_WIFI_CONNECT => crate::wifi::connect(arg1),
        SYS_WIFI_STATUS => crate::wifi::status(arg1),
        _ => screen::dispatch::<Pc, Display>(number, arg1, arg2, arg3),
    }
}
