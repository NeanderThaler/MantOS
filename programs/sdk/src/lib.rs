#![no_std]

use core::arch::asm;

const SYS_EXIT: u64 = 0;
const SYS_WRITE_CHAR: u64 = 1;
const SYS_GFX_INFO: u64 = 18;
const SYS_GFX_DRAW: u64 = 19;
const SYS_GFX_PRESENT: u64 = 20;
const SYS_GFX_MOUSE: u64 = 21;

mod abi;
pub use abi::*;

#[inline]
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

pub fn graphics_info(info: &mut GraphicsInfo) -> bool {
    syscall1(SYS_GFX_INFO, core::ptr::addr_of_mut!(*info) as u64) == 1
}

pub fn graphics_draw(commands: &[DrawCommand]) -> bool {
    if commands.len() > 256 {
        return false;
    }
    syscall2(
        SYS_GFX_DRAW,
        commands.as_ptr() as u64,
        commands.len() as u64,
    ) == 1
}

pub fn graphics_present() -> bool {
    syscall1(SYS_GFX_PRESENT, 0) == 1
}

pub fn mouse_event(event: &mut MouseEvent) -> bool {
    syscall1(SYS_GFX_MOUSE, core::ptr::addr_of_mut!(*event) as u64) == 1
}
