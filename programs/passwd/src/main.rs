#![no_std]
#![cfg_attr(not(test), no_main)]

use mantos_sdk as sdk;
use sdk::password::{self, Entry, LoadError};

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("passwd panic\n");
    sdk::exit(1)
}

/// Asks for a password without showing what is typed.
fn ask(prompt: &str) -> Entry {
    sdk::write_str(prompt);
    let mut entry = Entry::new();
    let mut shift = false;
    loop {
        match sdk::read_char() {
            0 => {
                sdk::wait_event(u32::MAX);
            }
            0x2a | 0x36 => shift = true,
            0xaa | 0xb6 => shift = false,
            0x0e => entry.backspace(),
            0x1c => {
                sdk::write_str("\n");
                return entry;
            }
            scancode => {
                if let Some(character) = sdk::translate(scancode, shift) {
                    entry.push(character);
                }
            }
        }
    }
}

fn change() -> Result<(), &'static str> {
    match password::load() {
        Ok(record) => {
            let current = ask("Current password: ");
            if !current.get().is_some_and(|current| record.accepts(current)) {
                return Err("the current password is wrong");
            }
        }
        Err(LoadError::Missing) => {}
        Err(LoadError::Invalid) => return Err("password.yml is damaged; delete it first"),
    }
    let first = ask("New password: ");
    let first = first.get().ok_or("a password needs 8 to 128 characters")?;
    if ask("New password again: ").get() != Some(first) {
        return Err("the two passwords are different");
    }
    if password::store(first) {
        Ok(())
    } else if cfg!(target_arch = "arm") {
        Err("the settings on the Raspberry Pi are part of its image and cannot be changed")
    } else {
        Err("cannot write /MantOS/conf/password.yml")
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    match change() {
        Ok(()) => {
            sdk::write_str("The password is set. telnetd and fileserver start with the next boot, or with spawn.\n");
            0
        }
        Err(message) => {
            sdk::write_str("passwd: ");
            sdk::write_str(message);
            sdk::write_str("\n");
            1
        }
    }
}
