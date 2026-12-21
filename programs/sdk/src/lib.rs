#![no_std]

use core::arch::asm;

const SYS_EXIT: u64 = 0;
const SYS_WRITE_CHAR: u64 = 1;
const SYS_WRITE_BYTES: u64 = 22;
const SYS_PS: u64 = 23;
const SYS_KILL: u64 = 24;
const SYS_GFX_INFO: u64 = 18;
const SYS_GFX_DRAW: u64 = 19;
const SYS_GFX_PRESENT: u64 = 20;
const SYS_GFX_MOUSE: u64 = 21;
const SYS_GFX_CURSOR: u64 = 42;
const SYS_FS_LIST: u64 = 3;
const SYS_FS_READ: u64 = 4;
const SYS_FS_IS_DIR: u64 = 5;
const SYS_FS_EXISTS: u64 = 12;
const SYS_FS_WRITE: u64 = 13;
const SYS_NET_SOCKET: u64 = 25;
const SYS_NET_BIND: u64 = 26;
const SYS_NET_LISTEN: u64 = 27;
const SYS_NET_ACCEPT: u64 = 28;
const SYS_NET_RECV: u64 = 29;
const SYS_NET_SEND: u64 = 30;
const SYS_NET_CLOSE: u64 = 31;
const SYS_UDP_SOCKET: u64 = 43;
const SYS_UDP_BIND: u64 = 44;
const SYS_UDP_CONNECT: u64 = 45;
const SYS_UDP_SEND: u64 = 46;
const SYS_UDP_RECV: u64 = 47;
const SYS_UDP_CLOSE: u64 = 48;
const SYS_MEMORY_MAP: u64 = 49;
const SYS_MEMORY_UNMAP: u64 = 50;
const SYS_RUN_WITH_ARGS: u64 = 32;
const SYS_ARGUMENT_COUNT: u64 = 33;
const SYS_ARGUMENT: u64 = 34;
const SYS_TERMINAL_CREATE: u64 = 35;
const SYS_TERMINAL_BIND: u64 = 36;
const SYS_TERMINAL_SEND: u64 = 37;
const SYS_TERMINAL_READ: u64 = 38;
const SYS_TERMINAL_WRITE: u64 = 39;
const SYS_TERMINAL_RECV: u64 = 40;
const SYS_TERMINAL_CLOSE: u64 = 41;
const PATH_CAPACITY: usize = 512;
const MAX_PROCESS_ARGS: usize = 4;
const FILE_READ_CAPACITY: usize = 65536;
const LIST_DIRECTORY_CAPACITY: usize = 4096;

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
fn syscall3(number: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1,
            in("rsi") arg2,
            in("rdx") arg3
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
    let result = syscall2(
        SYS_WRITE_BYTES,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    );
    if result == u64::MAX {
        for byte in bytes {
            write_char(*byte);
        }
    }
}

pub fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

pub fn read_char() -> u8 {
    syscall1(2, 0) as u8
}

pub fn translate(scancode: u8, shift: bool) -> Option<char> {
    let result = syscall2(6, scancode as u64, u64::from(shift));
    if result == 0 || result > 0x10ffff {
        None
    } else {
        core::char::from_u32(result as u32)
    }
}

pub fn processes(snapshot: &mut ProcessSnapshot) -> bool {
    syscall2(
        SYS_PS,
        core::ptr::addr_of_mut!(*snapshot) as u64,
        core::mem::size_of::<ProcessSnapshot>() as u64,
    ) == 1
}

pub fn kill(pid: u32) -> i64 {
    syscall1(SYS_KILL, pid as u64) as i64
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

pub fn run_with_args(path: &str, args: &[&str]) -> i64 {
    if args.len() > MAX_PROCESS_ARGS {
        return -1;
    }
    let mut path_storage = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut path_storage) {
        return -1;
    }
    let mut argument_buffers = [[0u8; PATH_CAPACITY]; MAX_PROCESS_ARGS];
    let mut pointers = [0u64; MAX_PROCESS_ARGS];
    for (index, argument) in args.iter().enumerate() {
        if !path_buffer(argument, &mut argument_buffers[index]) {
            return -1;
        }
        pointers[index] = argument_buffers[index].as_ptr() as u64;
    }
    syscall3(
        SYS_RUN_WITH_ARGS,
        path_storage.as_ptr() as u64,
        pointers.as_ptr() as u64,
        args.len() as u64,
    ) as i64
}

pub fn argument_count() -> i64 {
    syscall1(SYS_ARGUMENT_COUNT, 0) as i64
}

pub fn argument(index: usize, output: &mut [u8]) -> Option<usize> {
    if index >= MAX_PROCESS_ARGS || output.len() > PATH_CAPACITY {
        return None;
    }
    let result = syscall3(
        SYS_ARGUMENT,
        index as u64,
        output.as_mut_ptr() as u64,
        output.len() as u64,
    ) as i64;
    if result < 0 || result as usize >= output.len() {
        None
    } else {
        Some(result as usize)
    }
}

pub fn terminal_create() -> i64 {
    syscall1(SYS_TERMINAL_CREATE, 0) as i64
}

pub fn terminal_bind(id: u64) -> i64 {
    syscall1(SYS_TERMINAL_BIND, id) as i64
}

pub fn terminal_send(id: u64, scancode: u8) -> i64 {
    syscall2(SYS_TERMINAL_SEND, id, u64::from(scancode)) as i64
}

pub fn terminal_read(id: u64, output: &mut [u8]) -> i64 {
    syscall3(
        SYS_TERMINAL_READ,
        id,
        output.as_mut_ptr() as u64,
        output.len() as u64,
    ) as i64
}

pub fn terminal_write(id: u64, bytes: &[u8]) -> i64 {
    syscall3(
        SYS_TERMINAL_WRITE,
        id,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    ) as i64
}

pub fn terminal_recv(id: u64, output: &mut [u8]) -> i64 {
    syscall3(
        SYS_TERMINAL_RECV,
        id,
        output.as_mut_ptr() as u64,
        output.len() as u64,
    ) as i64
}

pub fn terminal_close(id: u64) -> i64 {
    syscall1(SYS_TERMINAL_CLOSE, id) as i64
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

pub fn memory_map(length: usize) -> i64 {
    syscall1(SYS_MEMORY_MAP, length as u64) as i64
}

pub fn memory_unmap(address: usize, length: usize) -> i64 {
    syscall2(SYS_MEMORY_UNMAP, address as u64, length as u64) as i64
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

pub fn graphics_cursor(x: i32, y: i32, color: u32) -> bool {
    syscall3(SYS_GFX_CURSOR, x as u64, y as u64, color as u64) == 1
}

pub fn mouse_event(event: &mut MouseEvent) -> bool {
    syscall1(SYS_GFX_MOUSE, core::ptr::addr_of_mut!(*event) as u64) == 1
}

fn path_buffer(path: &str, output: &mut [u8; PATH_CAPACITY]) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() >= output.len() {
        return false;
    }
    output[..bytes.len()].copy_from_slice(bytes);
    output[bytes.len()] = 0;
    true
}

pub fn file_exists(path: &str) -> bool {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    syscall1(SYS_FS_EXISTS, buffer.as_ptr() as u64) == 1
}

pub fn list_directory(path: &str, output: &mut [u8]) -> Option<usize> {
    if output.len() < LIST_DIRECTORY_CAPACITY {
        return None;
    }
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return None;
    }
    let result = syscall2(
        SYS_FS_LIST,
        buffer.as_ptr() as u64,
        output.as_mut_ptr() as u64,
    );
    if (result as i64) < 0 || result as usize > output.len() {
        None
    } else {
        Some(result as usize)
    }
}

pub fn path_is_directory(path: &str) -> bool {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    syscall1(SYS_FS_IS_DIR, buffer.as_ptr() as u64) == 1
}

pub fn read_file(path: &str, output: &mut [u8]) -> Option<usize> {
    if output.len() < FILE_READ_CAPACITY {
        return None;
    }
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return None;
    }
    let result = syscall2(
        SYS_FS_READ,
        buffer.as_ptr() as u64,
        output.as_mut_ptr() as u64,
    );
    if (result as i64) < 0 || result as usize > output.len() {
        None
    } else {
        Some(result as usize)
    }
}

pub fn write_file(path: &str, data: &[u8]) -> bool {
    let mut buffer = [0u8; PATH_CAPACITY];
    if !path_buffer(path, &mut buffer) {
        return false;
    }
    syscall3(
        SYS_FS_WRITE,
        buffer.as_ptr() as u64,
        data.as_ptr() as u64,
        data.len() as u64,
    ) == 0
}

pub fn socket() -> i64 {
    syscall1(SYS_NET_SOCKET, 0) as i64
}

pub fn bind(fd: u64, port: u16) -> i64 {
    syscall2(SYS_NET_BIND, fd, u64::from(port)) as i64
}

pub fn listen(fd: u64) -> i64 {
    syscall1(SYS_NET_LISTEN, fd) as i64
}

pub fn accept(fd: u64) -> i64 {
    syscall1(SYS_NET_ACCEPT, fd) as i64
}

pub fn send(fd: u64, bytes: &[u8]) -> i64 {
    syscall3(SYS_NET_SEND, fd, bytes.as_ptr() as u64, bytes.len() as u64) as i64
}

pub fn recv(fd: u64, output: &mut [u8]) -> i64 {
    syscall3(
        SYS_NET_RECV,
        fd,
        output.as_mut_ptr() as u64,
        output.len() as u64,
    ) as i64
}

pub fn close(fd: u64) -> i64 {
    syscall1(SYS_NET_CLOSE, fd) as i64
}

pub fn udp_socket() -> i64 {
    syscall1(SYS_UDP_SOCKET, 0) as i64
}

pub fn udp_bind(fd: u64, port: u16) -> i64 {
    syscall2(SYS_UDP_BIND, fd, u64::from(port)) as i64
}

pub fn udp_connect(fd: u64, destination_ip: u32, destination_port: u16) -> i64 {
    syscall3(
        SYS_UDP_CONNECT,
        fd,
        u64::from(destination_ip),
        u64::from(destination_port),
    ) as i64
}

pub fn udp_send(fd: u64, bytes: &[u8]) -> i64 {
    syscall3(SYS_UDP_SEND, fd, bytes.as_ptr() as u64, bytes.len() as u64) as i64
}

pub fn udp_recv(fd: u64, output: &mut [u8]) -> i64 {
    syscall3(
        SYS_UDP_RECV,
        fd,
        output.as_mut_ptr() as u64,
        output.len() as u64,
    ) as i64
}

pub fn udp_close(fd: u64) -> i64 {
    syscall1(SYS_UDP_CLOSE, fd) as i64
}
