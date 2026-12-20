#![no_std]
#![cfg_attr(not(test), no_main)]

#[cfg(not(test))]
use core::panic::PanicInfo;

use mantos_sdk as sdk;

mod compiler;

const DEFAULT_SOURCE_PATH: &str = "/compiler/hello.rs";
const DEFAULT_OUTPUT_PATH: &str = "/bin/hello";
const BUFFER_CAPACITY: usize = 65536;
const ARGUMENT_CAPACITY: usize = 512;

static mut SOURCE_BUFFER: [u8; BUFFER_CAPACITY] = [0; BUFFER_CAPACITY];
static mut IMAGE_BUFFER: [u8; BUFFER_CAPACITY] = [0; BUFFER_CAPACITY];

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("mrustc panic\n");
    sdk::exit(1)
}

fn source_buffer() -> &'static mut [u8; BUFFER_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(SOURCE_BUFFER) }
}

fn image_buffer() -> &'static mut [u8; BUFFER_CAPACITY] {
    unsafe { &mut *core::ptr::addr_of_mut!(IMAGE_BUFFER) }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut source_path_buffer = [0u8; ARGUMENT_CAPACITY];
    let mut output_path_buffer = [0u8; ARGUMENT_CAPACITY];
    let (source_path, output_path) = match sdk::argument_count() {
        0 => (DEFAULT_SOURCE_PATH, DEFAULT_OUTPUT_PATH),
        2 => {
            let source_length = match sdk::argument(0, &mut source_path_buffer) {
                Some(length) => length,
                None => {
                    sdk::write_str("mrustc: invalid input argument\n");
                    return 1;
                }
            };
            let output_length = match sdk::argument(1, &mut output_path_buffer) {
                Some(length) => length,
                None => {
                    sdk::write_str("mrustc: invalid output argument\n");
                    return 1;
                }
            };
            let source = match core::str::from_utf8(&source_path_buffer[..source_length]) {
                Ok(path) => path,
                Err(_) => {
                    sdk::write_str("mrustc: input path is not UTF-8\n");
                    return 1;
                }
            };
            let output = match core::str::from_utf8(&output_path_buffer[..output_length]) {
                Ok(path) => path,
                Err(_) => {
                    sdk::write_str("mrustc: output path is not UTF-8\n");
                    return 1;
                }
            };
            (source, output)
        }
        _ => {
            sdk::write_str("usage: mrustc [input output]\n");
            return 1;
        }
    };
    sdk::write_str("mrustc: compiling ");
    sdk::write_str(source_path);
    sdk::write_str("\n");
    let Some(source_length) = sdk::read_file(source_path, source_buffer()) else {
        sdk::write_str("mrustc: could not read source\n");
        return 1;
    };
    let image_length = match compiler::compile(
        &source_buffer()[..source_length],
        image_buffer(),
    ) {
        Ok(length) => length,
        Err(error) => {
            sdk::write_str("mrustc: ");
            sdk::write_str(compiler::error_message(error));
            sdk::write_str("\n");
            return 1;
        }
    };
    if !sdk::write_file(output_path, &image_buffer()[..image_length]) {
        sdk::write_str("mrustc: could not write output\n");
        return 1;
    }
    sdk::write_str("mrustc: wrote ");
    sdk::write_str(output_path);
    sdk::write_str("\n");
    0
}
