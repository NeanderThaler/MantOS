use crate::drivers::keyboard;

pub const CONFIG_PATH: &str = "/keyboard.conf";
const CONFIG_CAPACITY: usize = 256;

#[inline(never)]
pub fn reload() -> bool {
    let mut data = [0u8; CONFIG_CAPACITY];
    let Some(mut file_system) = crate::fs::file_system() else {
        return false;
    };
    let Some(length) = file_system.read_file(CONFIG_PATH, &mut data) else {
        return false;
    };
    let Ok(config) = core::str::from_utf8(&data[..length]) else {
        return false;
    };
    keyboard::set_layout_from_config(config)
}
