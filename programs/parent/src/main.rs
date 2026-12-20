#![no_std]
#![no_main]

use core::arch::asm;

use mantos_sdk as sdk;

fn invalid_run() -> i64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") 14u64 => result,
            in("rdi") 0x1000u64
        );
    }
    result as i64
}

fn invalid_write() -> i64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") 22u64 => result,
            in("rdi") 0x1000u64,
            in("rsi") 1u64
        );
    }
    result as i64
}

fn empty_write() -> i64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") 22u64 => result,
            in("rdi") 0u64,
            in("rsi") 0u64
        );
    }
    result as i64
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("parent panic\n");
    sdk::exit(1);
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let pid = sdk::run("/bin/WORKER");
    if pid <= 0 {
        if pid == -1 {
            sdk::write_str("parent run invalid path\n");
        } else if pid == -2 {
            sdk::write_str("parent run table full\n");
        } else if pid == -4 {
            sdk::write_str("parent run not found\n");
        } else {
            sdk::write_str("parent run unknown error\n");
        }
        return 1;
    }
    sdk::write_str("parent waiting\n");
    let status = sdk::wait(pid as u32);
    if status != 42 {
        sdk::write_str("parent wait failed\n");
        return 1;
    }
    if invalid_run() != -1 {
        sdk::write_str("parent invalid pointer failed\n");
        return 1;
    }
    if invalid_write() != -1 {
        sdk::write_str("parent invalid write failed\n");
        return 1;
    }
    if empty_write() != 0 {
        sdk::write_str("parent empty write failed\n");
        return 1;
    }
    if sdk::wait(pid as u32) != -4 {
        sdk::write_str("parent missing wait failed\n");
        return 1;
    }
    if sdk::run("/bin/MISSING") != -4 {
        sdk::write_str("parent missing run failed\n");
        return 1;
    }
    if sdk::run("/hello.txt") != -1 {
        sdk::write_str("parent invalid ELF failed\n");
        return 1;
    }
    sdk::write_str("parent wait ok\n");
    0
}
