//! Offers a TCP port of this machine on an SSH server, like `ssh -N -R`, so that it can
//! be reached from there when nothing can connect to it directly.
//!
//! The server listens only on its loopback address: who wants to use the port needs a
//! login on the server.
#![no_std]
#![cfg_attr(not(test), no_main)]
#![cfg_attr(test, allow(dead_code, unused_imports))]

#[cfg(test)]
extern crate std;

mod config;
mod session;

use config::{Config, KEY_PATH};
use mantos_sdk as sdk;
use sunset::ed25519_dalek::SigningKey;

const FIRST_RETRY_TICKS: u64 = 500;
const LAST_RETRY_TICKS: u64 = 6_000;
const RANDOM_WAIT_SECONDS: u32 = 30;

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("tunnel panic\n");
    sdk::exit(1)
}

/// Where SSH takes its random numbers from. Without a hardware generator it gets none.
#[cfg(not(test))]
#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    let output = unsafe {
        core::ptr::write_bytes(dest, 0, len);
        core::slice::from_raw_parts_mut(dest, len)
    };
    for part in output.chunks_mut(256) {
        if !sdk::secure_random(part) {
            return Err(getrandom::Error::UNSUPPORTED);
        }
    }
    Ok(())
}

fn report(parts: &[&[u8]]) {
    let mut line: [&[u8]; 6] = [b"tunnel: ", b"", b"", b"", b"", b""];
    line[1..=parts.len()].copy_from_slice(parts);
    sdk::write_line(&line[..=parts.len()]);
}

enum KeyError {
    Missing,
    Invalid,
}

fn load_seed() -> Result<[u8; 32], KeyError> {
    if !sdk::file_exists(KEY_PATH) {
        return Err(KeyError::Missing);
    }
    let mut text = [0; 80];
    let length = sdk::read_file_range(KEY_PATH, 0, &mut text).ok_or(KeyError::Invalid)?;
    config::seed_from_hex(&text[..length]).ok_or(KeyError::Invalid)
}

fn create_seed() -> Result<[u8; 32], &'static str> {
    let mut seed = [0; 32];
    if !sdk::secure_random(&mut seed) {
        return Err("this machine has no hardware random numbers to make a key");
    }
    let _ = sdk::make_directory("/MantOS");
    let _ = sdk::make_directory("/MantOS/conf");
    if !sdk::write_file(KEY_PATH, &config::seed_to_hex(&seed)) {
        return Err("cannot write /MantOS/conf/tunnel.key; on the Raspberry Pi it is part of the image");
    }
    Ok(seed)
}

/// Shows the line for `authorized_keys` on the server, and makes the key first if there
/// is none.
fn show_key() -> Result<(), &'static str> {
    let seed = match load_seed() {
        Ok(seed) => seed,
        Err(KeyError::Missing) => create_seed()?,
        Err(KeyError::Invalid) => return Err("tunnel.key is damaged; delete it first"),
    };
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    sdk::write_line(&[&config::public_line(&public), b" mantos"]);
    Ok(())
}

/// Waits, and returns `false` if the user pressed Ctrl+C.
fn pause(ticks: u64) -> bool {
    let start = sdk::ticks();
    loop {
        if sdk::interrupted() {
            return false;
        }
        let passed = sdk::ticks().wrapping_sub(start);
        if passed >= ticks {
            return true;
        }
        sdk::wait_event((ticks - passed) as u32);
    }
}

fn run() -> Result<(), &'static str> {
    let mut text = [0; 512];
    let length = sdk::read_file_range(config::PATH, 0, &mut text)
        .ok_or("cannot read /MantOS/conf/tunnel.yml")?;
    let text = core::str::from_utf8(&text[..length])
        .ok()
        .filter(|_| length < 512)
        .ok_or("tunnel.yml is too long or not text")?;
    let config = Config::parse(text).map_err(|error| match error {
        config::Error::Line(_) => "tunnel.yml has a wrong line",
        config::Error::Missing => "tunnel.yml needs server, user and host_key",
    })?;
    // The generator of the Raspberry Pi gives nothing for a moment after the start.
    let mut waits = 0;
    while !sdk::secure_random(&mut [0]) {
        if waits == RANDOM_WAIT_SECONDS {
            return Err("this machine has no hardware random numbers, so it cannot use SSH safely");
        }
        if !pause(100) {
            return Ok(());
        }
        waits += 1;
    }
    let seed = load_seed().map_err(|error| match error {
        KeyError::Missing => "there is no key; run: tunnel key",
        KeyError::Invalid => "tunnel.key is damaged; delete it first",
    })?;

    let mut delay = FIRST_RETRY_TICKS;
    loop {
        let outcome = session::run(&config, &seed);
        let Err(failure) = outcome.result else {
            return Ok(());
        };
        report(&[failure.text()]);
        if outcome.forwarded {
            delay = FIRST_RETRY_TICKS;
        }
        if !pause(delay) {
            return Ok(());
        }
        delay = (delay * 2).min(LAST_RETRY_TICKS);
    }
}

fn command() -> Result<(), &'static str> {
    let mut argument = [0; 8];
    match sdk::argument_count() {
        0 => run(),
        1 if sdk::argument(0, &mut argument).is_some_and(|length| &argument[..length] == b"key") => {
            show_key()
        }
        _ => Err("usage: tunnel [key]"),
    }
}

#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    match command() {
        Ok(()) => 0,
        Err(message) => {
            report(&[message.as_bytes()]);
            1
        }
    }
}
