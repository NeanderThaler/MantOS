#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

const GPFSEL4: *mut u32 = 0x2020_0010 as *mut u32;
const GPSET1: *mut u32 = 0x2020_0020 as *mut u32;
const GPCLR1: *mut u32 = 0x2020_002c as *mut u32;
const TIMER_CLO: *const u32 = 0x2000_3004 as *const u32;
const ACT: u32 = 1 << (47 - 32);
const ACT_SHIFT: u32 = (47 - 40) * 3;

#[no_mangle]
pub static mut MANTOS_DTB: usize = 0;

fn drain() {
    // ARMv6: drain the write buffer before switching peripherals.
    unsafe {
        asm!("mcr p15, 0, {}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags));
    }
}

fn delay_us(duration: u32) {
    drain();
    unsafe {
        let start = read_volatile(TIMER_CLO);
        while read_volatile(TIMER_CLO).wrapping_sub(start) < duration {}
    }
    drain();
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
    unsafe {
        write_volatile(addr_of_mut!(MANTOS_DTB), dtb);

        // Preload the active-high ACT latch low before selecting GPIO47 output.
        write_volatile(GPCLR1, ACT);
        let select = read_volatile(GPFSEL4);
        write_volatile(GPFSEL4, (select & !(7 << ACT_SHIFT)) | (1 << ACT_SHIFT));

        for _ in 0..2 {
            delay_us(1_000_000);
            write_volatile(GPSET1, ACT);
            delay_us(2_500_000);
            write_volatile(GPCLR1, ACT);
        }
    }
    drain();
    loop {}
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}
