#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

const SYS_WRITE_CHAR: u64 = 1;
const SYS_WRITE_BYTES: u64 = 22;
const SYS_YIELD: u64 = 16;
const SYS_GETPID: u64 = 17;
const SYS_FS_READ: u64 = 4;

static mut MARKER: [u8; 64] = [0; 64];
static mut IO_BUFFER: [u8; 64] = [0; 64];

fn syscall1(number: u64, arg1: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!("int 0x80", inlateout("rax") number => result, in("rdi") arg1);
    }
    result
}

fn syscall2(number: u64, arg1: u64, arg2: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1,
            in("rsi") arg2
        );
    }
    result
}

fn write_bytes(bytes: &[u8]) {
    let result = syscall2(
        SYS_WRITE_BYTES,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    );
    if result == u64::MAX {
        for byte in bytes {
            syscall1(SYS_WRITE_CHAR, *byte as u64);
        }
    }
}

fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

fn write_worker_status(pid: u64, status: &str) {
    let mut output = [0u8; 64];
    output[..7].copy_from_slice(b"worker ");
    let mut length = 7;
    for index in 0..8 {
        let shift = (7 - index) * 4;
        let value = ((pid >> shift) & 0xf) as u8;
        output[length] = if value < 10 {
            b'0' + value
        } else {
            b'a' + value - 10
        };
        length += 1;
    }
    let status_bytes = status.as_bytes();
    let count = core::cmp::min(status_bytes.len(), output.len() - length);
    output[length..length + count].copy_from_slice(&status_bytes[..count]);
    length += count;
    write_bytes(&output[..length]);
}

fn sys_exit(status: u64) -> ! {
    syscall1(0, status);
    loop {
        core::hint::spin_loop();
    }
}

#[no_mangle]
extern "C" fn worker_main() -> ! {
    let pid = syscall1(SYS_GETPID, 0);
    let marker = unsafe { &mut *core::ptr::addr_of_mut!(MARKER) };
    marker[0] = pid as u8;
    marker[1] = 0x5a;

    let path = b"/hello.txt\0";
    let output = syscall2(
        SYS_FS_READ,
        path.as_ptr() as u64,
        core::ptr::addr_of_mut!(IO_BUFFER) as u64,
    );
    let kernel_output = syscall2(SYS_FS_READ, path.as_ptr() as u64, 0x1000);
    let gap_output = syscall2(SYS_FS_READ, path.as_ptr() as u64, 0x600000);
    let status = if pid != 0
        && output != u64::MAX - 2
        && kernel_output == u64::MAX - 1
        && gap_output == u64::MAX - 1
        && marker[0] == pid as u8
        && marker[1] == 0x5a
    {
        " private-io-ok\n"
    } else {
        " io-failed\n"
    };
    write_worker_status(pid, status);

    let mut state = pid ^ 0x9e37_79b9;
    for _ in 0..250_000 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
    }
    unsafe {
        core::ptr::write_volatile(
            (core::ptr::addr_of_mut!(MARKER) as *mut u8).add(2),
            state as u8,
        );
    }

    for _ in 0..1024 {
        syscall1(SYS_YIELD, 0);
    }
    if pid != 0
        && marker[0] == pid as u8
        && marker[1] == 0x5a
        && marker[2] == state as u8
    {
        write_str("preempt-ok\n");
    } else {
        write_str("preempt-failed\n");
    }
    write_str("worker done\n");
    sys_exit(42)
}
