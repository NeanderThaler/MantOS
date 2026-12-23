#![no_std]
#![cfg_attr(not(test), no_main)]

use mantos_sdk as sdk;

const CAPACITY: usize = 129;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("passwd panic\n");
    sdk::exit(1)
}

fn read(password: &mut [u8]) -> Option<usize> {
    let mut length = 0;
    let mut too_long = false;
    let mut shift = false;
    loop {
        let scancode = sdk::read_char();
        if scancode == 0 {
            sdk::wait_event(u32::MAX);
            continue;
        }
        match scancode {
            0x2a | 0x36 => shift = true,
            0xaa | 0xb6 => shift = false,
            0x0e => if length > 0 { length -= 1; },
            0x1c => {
                sdk::write_str("\n");
                if !too_long && (8..CAPACITY).contains(&length) {
                    return Some(length);
                }
                sdk::write_str("Password must contain 8 to 128 bytes\n");
                length = 0;
                too_long = false;
            }
            _ => if let Some(character) = sdk::translate(scancode, shift) {
                let mut encoded = [0u8; 4];
                let bytes = character.encode_utf8(&mut encoded).as_bytes();
                if length + bytes.len() < CAPACITY {
                    password[length..length + bytes.len()].copy_from_slice(bytes);
                    length += bytes.len();
                } else {
                    too_long = true;
                }
            },
        }
    }
}

fn ask(prompt: &str, password: &mut [u8]) -> usize {
    sdk::write_str(prompt);
    let length = read(password).unwrap();
    for byte in &mut password[length..] { *byte = 0; }
    length
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut current = [0u8; CAPACITY];
    let mut new = [0u8; CAPACITY];
    let mut confirmation = [0u8; CAPACITY];
    let exists = sdk::file_exists(sdk::password::PATH);
    if exists && sdk::password::load().is_none() {
        sdk::write_str("passwd: password.yml is invalid; delete it first\n");
        return 1;
    }
    if exists {
        let length = ask("Current password: ", &mut current);
        if !sdk::password::check(&current[..length]) {
            sdk::write_str("passwd: current password is wrong\n");
            return 1;
        }
    }
    let length = ask("New password: ", &mut new);
    let confirmed = ask("New password again: ", &mut confirmation);
    if length != confirmed || !sdk::password::equal(&new[..length], &confirmation[..confirmed]) {
        sdk::write_str("passwd: passwords do not match\n");
        return 1;
    }
    if !sdk::password::store(&new[..length]) {
        sdk::write_str(if cfg!(target_arch = "arm") {
            "passwd: could not write password.yml; files outside /tmp are read-only on the Pi\n"
        } else {
            "passwd: could not write password.yml; check folders, disk space, and entropy\n"
        });
        return 1;
    }
    sdk::write_str("passwd: password stored\n");
    0
}
