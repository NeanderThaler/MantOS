#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;
#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

extern crate alloc;
use alloc::{format, string::String};
use mantos_sdk as sdk;
use sdk::http::Error;

const LIMIT: usize = 16 * 1024 * 1024;

fn argument(index: usize, buffer: &mut [u8]) -> Option<&str> {
    let length = sdk::argument(index, buffer)?;
    core::str::from_utf8(&buffer[..length]).ok()
}

fn print_bytes(bytes: &[u8]) {
    let text: String = String::from_utf8_lossy(bytes)
        .chars()
        .map(|character| {
            let shown = matches!(character, '\n' | '\t') || !character.is_control();
            if shown && character != '\u{fffd}' {
                character
            } else {
                '?'
            }
        })
        .collect();
    sdk::write_str(&text);
}

fn print_status(response: &sdk::http::Response) {
    sdk::write_str(&format!("fetch: {} {}\n", response.status, response.reason));
}

fn print_progress(received: usize, expected: Option<u64>) {
    let text = match expected {
        Some(length) => {
            let percent = if length == 0 {
                100
            } else {
                received as u64 * 100 / length
            };
            format!("\rfetch: {} bytes ({}%)", received, percent)
        }
        None => format!("\rfetch: {} bytes", received),
    };
    sdk::write_str(&text);
}

fn print_summary(received: usize, started: u64) {
    let elapsed = sdk::ticks().wrapping_sub(started);
    let rate = if elapsed == 0 {
        0
    } else {
        received as u64 * 100 / elapsed / 1024
    };
    let text = format!(
        "\rfetch: {} bytes in {}.{:02} seconds, {} KB/s\n",
        received,
        elapsed / 100,
        elapsed % 100,
        rate,
    );
    sdk::write_str(&text);
}

fn fail(error: Error) -> u64 {
    if let Some(address) = error.address {
        sdk::write_str(&format!("fetch: https is not supported: {address}\n"));
    } else {
        sdk::write_str(&format!("fetch: {}\n", error.message));
    }
    1
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let count = sdk::argument_count();
    if count != 1 && count != 2 {
        sdk::write_str("usage: fetch URL [FILE]\n");
        return 1;
    }
    let mut url_buffer = [0u8; 512];
    let Some(url) = argument(0, &mut url_buffer) else {
        sdk::write_str("fetch: invalid URL\n");
        return 1;
    };
    let mut file_buffer = [0u8; 512];
    let file = if count == 2 {
        let Some(file) = argument(1, &mut file_buffer) else {
            sdk::write_str("fetch: invalid file name\n");
            return 1;
        };
        file
    } else {
        ""
    };
    let to_file = count == 2;
    let started = sdk::ticks();
    let mut last_progress = started;
    let result = sdk::http::get(url, LIMIT, |received, expected| {
        let now = sdk::ticks();
        if to_file && now - last_progress >= 100 {
            last_progress = now;
            print_progress(received, expected);
        }
    });
    let (response, body) = match result {
        Ok(result) => result,
        Err(error) => return fail(error),
    };
    if response.status != 200 {
        if !to_file {
            print_bytes(&body);
        }
        print_status(&response);
        return 1;
    }
    if !to_file {
        print_bytes(&body);
    } else {
        if !sdk::write_file(file, &body) {
            sdk::write_str("fetch: could not write file\n");
            return 1;
        }
        print_summary(body.len(), started);
    }
    0
}
