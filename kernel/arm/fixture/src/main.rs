#![cfg_attr(target_arch = "arm", no_std)]
#![cfg_attr(target_arch = "arm", no_main)]

#[cfg(target_arch = "arm")]
use core::ptr::{addr_of_mut, write_volatile};

#[cfg(target_arch = "arm")]
use mantos_pi_kernel_fixture::{self as fixture, Stage};

#[cfg(target_arch = "arm")]
const RESULT_PASSED: u32 = 0x600d_0000;

#[cfg(target_arch = "arm")]
#[no_mangle]
pub static mut FIXTURE_RESULT: u32 = 0;

#[cfg(target_arch = "arm")]
#[no_mangle]
pub static mut FIXTURE_STAGE: u32 = 0;

#[cfg(target_arch = "arm")]
fn check(result: Result<(), Stage>, stage: u32) -> Result<(), Stage> {
    result?;
    unsafe { write_volatile(addr_of_mut!(FIXTURE_STAGE), stage) };
    Ok(())
}

#[cfg(target_arch = "arm")]
fn run() -> Result<(), Stage> {
    check(fixture::verify_current(), Stage::Current as u32)?;
    check(fixture::verify_fallback(), Stage::Fallback as u32)?;
    check(
        fixture::verify_result_current(),
        Stage::ResultCurrent as u32,
    )?;
    check(
        fixture::verify_result_fallback(),
        Stage::ResultFallback as u32,
    )?;
    check(fixture::verify_boot_state(), Stage::BootState as u32)?;
    Ok(())
}

#[cfg(target_arch = "arm")]
#[no_mangle]
pub extern "C" fn mantos_arm_entry(_dtb: usize) -> ! {
    use mantos_arm_smoke::{board, console};

    unsafe { console::initialize() };
    console::write(b"pi-kernel-fixture: start\n");
    let result = match run() {
        Ok(()) => RESULT_PASSED,
        Err(stage) => stage as u32,
    };
    unsafe { write_volatile(addr_of_mut!(FIXTURE_RESULT), result) };
    board::drain();
    console::write(if result == RESULT_PASSED {
        b"pi-kernel-fixture: passed\n"
    } else {
        b"pi-kernel-fixture: failed\n"
    });
    loop {}
}

#[cfg(target_arch = "arm")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { write_volatile(addr_of_mut!(FIXTURE_RESULT), 0xff) };
    loop {}
}

#[cfg(not(target_arch = "arm"))]
fn main() {}
