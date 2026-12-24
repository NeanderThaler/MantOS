#![allow(dead_code)]

mod path {
    include!("../src/path.rs");
}

fn file_output() -> &'static mut [u8] {
    static mut OUTPUT: [u8; 65536] = [0; 65536];
    unsafe { &mut *(&raw mut OUTPUT) }
}

fn sys_clear_screen() {}
fn sys_file_exists(_: &[u8]) -> Option<bool> {
    None
}
fn sys_path_is_directory(_: &[u8]) -> bool {
    false
}
fn sys_read_char() -> u8 {
    0
}
fn sys_read_file(_: &[u8], _: &mut [u8]) -> Option<usize> {
    None
}
fn sys_set_cursor(_: usize, _: usize) {}
fn sys_translate(_: u8, _: bool) -> Option<char> {
    None
}
fn sys_write_file(_: &[u8], _: &[u8]) -> bool {
    true
}
fn sys_write_str(_: &str) {}
fn sys_write_error_str(_: &str) {}
fn sys_write_vga(_: &[u8]) {}
fn save_output() -> &'static mut [u8] {
    static mut OUTPUT: [u8; 131072] = [0; 131072];
    unsafe { &mut *(&raw mut OUTPUT) }
}

mod editor {
    include!("../src/editor.rs");
}
