#![no_std]
#![no_main]

use mantos_sdk as sdk;

// Unmapped for user programs, so the kernel must reject it.
const KERNEL_ADDRESS: usize = 0x1000;

fn invalid_run() -> i64 {
    unsafe { sdk::raw::run(KERNEL_ADDRESS as *const u8) }
}

fn invalid_write() -> i64 {
    unsafe { sdk::raw::write_bytes(KERNEL_ADDRESS as *const u8, 1) }
}

fn empty_write() -> i64 {
    unsafe { sdk::raw::write_bytes(core::ptr::null(), 0) }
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
    for mode in [
        "fault",
        "execute-data",
        "execute-stack",
        "execute-heap",
        "write-code",
        "write-rodata",
    ] {
        let faulting = sdk::run_with_args("/bin/worker", &[mode]);
        if faulting <= 0 || sdk::wait(faulting as u32) != sdk::EXIT_FAULT {
            sdk::write_str("parent fault isolation failed: ");
            sdk::write_str(mode);
            sdk::write_str("\n");
            return 1;
        }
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
