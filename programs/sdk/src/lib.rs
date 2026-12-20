#![no_std]

use core::arch::asm;

const SYS_EXIT: u64 = 0;
const SYS_WRITE_CHAR: u64 = 1;

#[inline]
fn syscall1(number: u64, arg1: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1
        );
    }
    result
}

pub fn write_char(byte: u8) {
    syscall1(SYS_WRITE_CHAR, byte as u64);
}

pub fn write_bytes(bytes: &[u8]) {
    for byte in bytes {
        write_char(*byte);
    }
}

pub fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

pub fn run(path: &str) -> i64 {
    let mut buffer = [0u8; 512];
    let bytes = path.as_bytes();
    if bytes.len() >= buffer.len() {
        return -1;
    }
    buffer[..bytes.len()].copy_from_slice(bytes);
    syscall1(14, buffer.as_ptr() as u64) as i64
}

pub fn wait(pid: u32) -> i64 {
    syscall1(15, pid as u64) as i64
}

pub fn getpid() -> u32 {
    syscall1(17, 0) as u32
}

pub fn yield_now() {
    let _ = syscall1(16, 0);
}

pub fn exit(status: u64) -> ! {
    syscall1(SYS_EXIT, status);
    loop {
        core::hint::spin_loop();
    }
}
