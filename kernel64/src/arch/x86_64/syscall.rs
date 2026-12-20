use crate::drivers::{keyboard, serial, vga};

use super::{fs_syscall, user};

pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE_CHAR: u64 = 1;
pub const SYS_READ_CHAR: u64 = 2;
pub const SYS_FS_LIST: u64 = 3;
pub const SYS_FS_READ: u64 = 4;
pub const SYS_FS_IS_DIR: u64 = 5;

#[no_mangle]
pub extern "C" fn syscall_handler(number: u64, arg1: u64, arg2: u64) -> u64 {
    match number {
        SYS_EXIT => user::exit_user_mode(),
        SYS_WRITE_CHAR => {
            let byte = arg1 as u8;
            vga::write_char(byte);
            serial::write(byte);
            byte as u64
        }
        SYS_READ_CHAR => keyboard::read().map(|value| value as u64).unwrap_or(0),
        SYS_FS_LIST => fs_syscall::list(arg1, arg2),
        SYS_FS_READ => fs_syscall::read(arg1, arg2),
        SYS_FS_IS_DIR => fs_syscall::is_directory(arg1),
        _ => u64::MAX,
    }
}
