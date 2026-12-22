#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

use mantos_sdk as sdk;

const MAX_BODY: usize = 16 * 1024 * 1024;
const PROGRESS_TICKS: u64 = 100;

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("fetch panic\n");
    sdk::exit(1);
}

struct Mapping {
    base: usize,
    length: usize,
    used: usize,
}

impl Mapping {
    fn new() -> Option<Self> {
        let base = sdk::memory_map(4096);
        (base > 0).then_some(Self {
            base: base as usize,
            length: 4096,
            used: 0,
        })
    }

    fn grow(&mut self, needed: usize) -> bool {
        if needed > MAX_BODY {
            return false;
        }
        let mut length = self.length;
        while length < needed {
            length = (length * 2).min(MAX_BODY);
        }
        if length == self.length {
            return true;
        }
        let base = sdk::memory_map(length);
        if base <= 0 {
            return false;
        }
        let new_base = base as usize;
        unsafe {
            let new_data = core::slice::from_raw_parts_mut(new_base as *mut u8, length);
            new_data[..self.used].copy_from_slice(self.bytes());
        }
        let _ = sdk::memory_unmap(self.base, self.length);
        self.base = new_base;
        self.length = length;
        true
    }

    fn append(&mut self, bytes: &[u8]) -> bool {
        let Some(end) = self.used.checked_add(bytes.len()) else {
            return false;
        };
        if end > MAX_BODY || !self.grow(end) {
            return false;
        }
        unsafe {
            let data = core::slice::from_raw_parts_mut(self.base as *mut u8, self.length);
            data[self.used..end].copy_from_slice(bytes);
        }
        self.used = end;
        true
    }

    fn bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.used) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sdk::memory_unmap(self.base, self.length);
    }
}

fn argument(index: usize, buffer: &mut [u8]) -> Option<&str> {
    let length = sdk::argument(index, buffer)?;
    core::str::from_utf8(&buffer[..length]).ok()
}

fn print_number(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    sdk::write_bytes(&digits[at..]);
}

struct Text {
    pending: [u8; 4],
    len: usize,
    need: usize,
}

impl Text {
    fn new() -> Self {
        Self {
            pending: [0; 4],
            len: 0,
            need: 0,
        }
    }

    fn character(&mut self) {
        if self.len == 0 {
            return;
        }
        let bytes = self.pending;
        let len = self.len;
        self.len = 0;
        self.need = 0;
        let safe = core::str::from_utf8(&bytes[..len])
            .ok()
            .is_some_and(|text| {
                text.chars().next().is_some_and(|character| {
                    let value = character as u32;
                    value == b'\n' as u32
                        || value == b'\t' as u32
                        || value >= 0x20 && value != 0x7f && !(0x80..=0x9f).contains(&value)
                })
            });
        if safe {
            sdk::write_bytes(&bytes[..len]);
        } else {
            sdk::write_char(b'?');
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.need != 0 {
                if byte & 0xc0 == 0x80 {
                    self.pending[self.len] = byte;
                    self.len += 1;
                    self.need -= 1;
                    if self.need == 0 {
                        self.character();
                    }
                    continue;
                }
                self.character();
            }
            let need = match byte {
                0xc2..=0xdf => 1,
                0xe0..=0xef => 2,
                0xf0..=0xf4 => 3,
                0x20..=0x7e | b'\n' | b'\t' => {
                    sdk::write_char(byte);
                    continue;
                }
                _ => {
                    sdk::write_char(b'?');
                    continue;
                }
            };
            self.pending[0] = byte;
            self.len = 1;
            self.need = need;
        }
    }

    fn finish(&mut self) {
        self.character();
    }
}

fn print_safe(bytes: &[u8]) {
    let mut text = Text::new();
    text.push(bytes);
    text.finish();
}

fn print_status(response: sdk::http::Response) {
    sdk::write_str("fetch: ");
    print_number(u64::from(response.status()));
    if !response.reason().is_empty() {
        sdk::write_char(b' ');
        print_safe(response.reason());
    }
    sdk::write_char(b'\n');
}

fn print_progress(received: usize, expected: Option<u64>) {
    sdk::write_str("\rfetch: ");
    print_number(received as u64);
    sdk::write_str(" bytes");
    if let Some(length) = expected {
        sdk::write_str(" (");
        let percent = if length == 0 {
            100
        } else {
            received as u64 * 100 / length
        };
        print_number(percent);
        sdk::write_str("%)");
    }
}

fn print_summary(received: usize, started: u64) {
    let elapsed = sdk::ticks().wrapping_sub(started);
    let seconds = elapsed / 100;
    let fraction = elapsed % 100;
    sdk::write_str("\rfetch: ");
    print_number(received as u64);
    sdk::write_str(" bytes in ");
    print_number(seconds);
    sdk::write_char(b'.');
    print_number(fraction / 10);
    print_number(fraction % 10);
    sdk::write_str(" seconds, ");
    let rate = if elapsed == 0 {
        0
    } else {
        received as u64 * 100 / elapsed / 1024
    };
    print_number(rate);
    sdk::write_str(" KB/s\n");
}

fn show_https(url: &sdk::http::Url) {
    sdk::write_str("fetch: https is not supported: https://");
    sdk::write_str(url.host());
    if url.port() != 80 {
        sdk::write_char(b':');
        print_number(u64::from(url.port()));
    }
    sdk::write_str(url.path());
    sdk::write_char(b'\n');
}

fn fail(error: sdk::http::Error) -> u64 {
    if let Some(url) = error.url() {
        show_https(url);
    } else {
        sdk::write_str("fetch: ");
        sdk::write_str(error.message());
        sdk::write_char(b'\n');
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
        match argument(1, &mut file_buffer) {
            Some(file) => file,
            None => {
                sdk::write_str("fetch: invalid file name\n");
                return 1;
            }
        }
    } else {
        ""
    };
    let to_file = count == 2;
    let mut mapping = if to_file {
        match Mapping::new() {
            Some(mapping) => Some(mapping),
            None => {
                sdk::write_str("fetch: could not allocate memory\n");
                return 1;
            }
        }
    } else {
        None
    };
    let started = sdk::ticks();
    let mut last_progress = started;
    let expected = core::cell::Cell::new(None);
    let show_body = core::cell::Cell::new(true);
    let callback_error = core::cell::Cell::new(0u8);
    let mut text = Text::new();
    let result = sdk::http::get(
        url,
        |response| {
            if response.status() != 200 {
                expected.set(None);
                show_body.set(!to_file);
                return Ok(());
            }
            let length = response.content_length();
            if to_file && length.is_some_and(|length| length > MAX_BODY as u64) {
                callback_error.set(1);
                return Err(());
            }
            expected.set(length);
            show_body.set(true);
            Ok(())
        },
        |bytes| {
            if !show_body.get() {
                return Ok(());
            }
            if to_file {
                let Some(mapping) = mapping.as_mut() else {
                    return Err(());
                };
                if mapping
                    .used
                    .checked_add(bytes.len())
                    .map_or(true, |end| end > MAX_BODY)
                {
                    callback_error.set(1);
                    return Err(());
                }
                if !mapping.append(bytes) {
                    callback_error.set(2);
                    return Err(());
                }
                let now = sdk::ticks();
                if now.wrapping_sub(last_progress) >= PROGRESS_TICKS {
                    last_progress = now;
                    print_progress(mapping.used, expected.get());
                }
            } else {
                text.push(bytes);
            }
            Ok(())
        },
    );
    text.finish();
    let response = match result {
        Ok(response) => response,
        Err(sdk::http::Error::Body) if callback_error.get() != 0 => {
            sdk::write_str(if callback_error.get() == 1 {
                "fetch: body exceeds 16 MiB\n"
            } else {
                "fetch: could not allocate memory\n"
            });
            return 1;
        }
        Err(error) => return fail(error),
    };
    if response.status() != 200 {
        print_status(response);
        return 1;
    }
    if let Some(mapping) = mapping {
        if !sdk::write_file(file, mapping.bytes()) {
            sdk::write_str("fetch: could not write file\n");
            return 1;
        }
        print_summary(mapping.used, started);
    }
    0
}
