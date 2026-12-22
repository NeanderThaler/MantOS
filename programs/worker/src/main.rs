#![no_std]
#![no_main]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(not(feature = "alloc"))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

#[cfg(feature = "alloc")]
mod heap;

const FILE_CAPACITY: usize = 65536;
// Supervisor-only memory and the unmapped gap between the image and the stack.
const KERNEL_ADDRESS: usize = 0x1000;
const GAP_ADDRESS: usize = 0x600000;

#[cfg(not(feature = "alloc"))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("worker panic\n");
    sdk::exit(1)
}

static mut MARKER: [u8; 64] = [0; 64];
static mut IO_BUFFER: [u8; FILE_CAPACITY] = [0; FILE_CAPACITY];

fn rejects_output(address: usize) -> bool {
    let path = b"/hello.txt\0";
    unsafe { sdk::raw::read_file(path.as_ptr(), address as *mut u8) == -2 }
}

fn write_worker_status(pid: u32, status: &str) {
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
    sdk::write_bytes(&output[..length]);
}

#[inline(never)]
fn check_stack_depth(depth: usize) -> bool {
    if depth == 0 {
        return true;
    }
    let mut bytes = [0u8; 8192];
    for (index, byte) in bytes.iter_mut().enumerate().step_by(256) {
        unsafe {
            core::ptr::write_volatile(byte, (depth as u8).wrapping_add(index as u8));
        }
    }
    if !check_stack_depth(depth - 1) {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate().step_by(256) {
        if unsafe { core::ptr::read_volatile(byte) } != (depth as u8).wrapping_add(index as u8) {
            return false;
        }
    }
    true
}

#[inline(never)]
fn overflow_stack() -> bool {
    let mut byte = 0u8;
    unsafe { core::ptr::write_volatile(&mut byte, 1) };
    let result = overflow_stack();
    unsafe { core::ptr::read_volatile(&byte) };
    result
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    #[cfg(feature = "alloc")]
    {
        let mut command = [0u8; 16];
        if let Some(length) = sdk::argument(0, &mut command) {
            if &command[..length] == b"heap" {
                return heap::run();
            }
            if &command[..length] == b"heapbench" {
                return heap::benchmark();
            }
        }
    }
    let mut argument = [0u8; 16];
    if let Some(length) = sdk::argument(0, &mut argument) {
        if &argument[..length] == b"fault" {
            unsafe { core::ptr::read_volatile(KERNEL_ADDRESS as *const u8) };
            sdk::write_str("worker fault was ignored\n");
            return 1;
        }
        if &argument[..length] == b"overflow" {
            let _ = overflow_stack();
            return 1;
        }
    }
    if !check_stack_depth(75) {
        sdk::write_str("stack-failed\n");
        return 1;
    }
    sdk::write_str("stack-ok\n");

    let pid = sdk::getpid();
    let marker = unsafe { &mut *core::ptr::addr_of_mut!(MARKER) };
    marker[0] = pid as u8;
    marker[1] = 0x5a;

    let output = unsafe { &mut *core::ptr::addr_of_mut!(IO_BUFFER) };
    let status = if pid != 0
        && sdk::read_file("/hello.txt", output).is_some()
        && rejects_output(KERNEL_ADDRESS)
        && rejects_output(GAP_ADDRESS)
        && marker[0] == pid as u8
        && marker[1] == 0x5a
    {
        " private-io-ok\n"
    } else {
        " io-failed\n"
    };
    write_worker_status(pid, status);

    let mut state = u64::from(pid) ^ 0x9e37_79b9;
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
        sdk::yield_now();
    }
    if pid != 0
        && marker[0] == pid as u8
        && marker[1] == 0x5a
        && marker[2] == state as u8
    {
        sdk::write_str("preempt-ok\n");
    } else {
        sdk::write_str("preempt-failed\n");
    }
    sdk::write_str("worker done\n");
    42
}
