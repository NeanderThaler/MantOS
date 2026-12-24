//! A program of several MiB for the tests. `largetest PATH` starts PATH, which is this
//! program again, with many arguments, an environment and a working directory.

#![no_std]
#![no_main]

use core::hint::black_box;
use core::panic::PanicInfo;

use mantos_sdk as sdk;

static TABLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/table.bin"));
static mut ZEROS: [u8; 2 << 20] = [0; 2 << 20];

const COUNT: usize = 100;
const NAMES: &[&str] = &["alpha", "", "gamma with spaces", "\u{fc}ber"];
const ENVIRONMENT: &[&str] = &["HOME=/", "EMPTY=", "LANGUAGE=de"];
const DIRECTORY: &str = "/tmp";

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    fail("panic")
}

fn fail(text: &str) -> ! {
    sdk::write_str("largetest: wrong ");
    sdk::write_str(text);
    sdk::write_str("\n");
    sdk::exit(1)
}

fn check(ok: bool, text: &str) {
    if !ok {
        fail(text);
    }
}

/// Uses 4 KiB of stack for each level.
#[inline(never)]
fn deep(level: usize) -> usize {
    let page = black_box([level as u8; 4096]);
    let below = if level == 0 { 0 } else { deep(level - 1) };
    below + usize::from(page[level % 4096] == level as u8)
}

fn child() {
    let mut buffer = [0u8; 512];
    let count = sdk::argument_count();
    for index in 0..count.max(0) as usize {
        let length = sdk::argument(index, &mut buffer).unwrap_or(0);
        check(&buffer[..length] == NAMES[index % NAMES.len()].as_bytes(), "argument");
    }
    check(count == COUNT as i64, "number of arguments");
    let count = sdk::environment_count();
    for index in 0..count.max(0) as usize {
        let length = sdk::environment(index, &mut buffer).unwrap_or(0);
        check(
            ENVIRONMENT.get(index).map(|text| text.as_bytes()) == Some(&buffer[..length]),
            "environment",
        );
    }
    check(count == ENVIRONMENT.len() as i64, "size of the environment");
    let length = sdk::current_dir(&mut buffer);
    check(
        length.is_some_and(|length| &buffer[..length] == DIRECTORY.as_bytes()),
        "working directory",
    );
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let sum = TABLE
        .iter()
        .fold(0x811c_9dc5u32, |sum, byte| (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193));
    check(env!("TABLE_SUM").parse() == Ok(sum), "contents");
    // SAFETY: There is only one thread.
    let zeros = unsafe { &mut *core::ptr::addr_of_mut!(ZEROS) };
    check(black_box(&mut *zeros).iter().all(|byte| *byte == 0), "zeros");
    zeros.fill(1);
    check(deep(1000) == 1001, "stack");
    if sdk::argument_count() != 1 {
        child();
        return 0;
    }

    let mut path = [0; 256];
    let length = sdk::argument(0, &mut path).unwrap_or(0);
    let path = core::str::from_utf8(&path[..length]).unwrap_or("");
    check(sdk::set_current_dir(DIRECTORY), "directory");
    let arguments: [&str; COUNT] = core::array::from_fn(|index| NAMES[index % NAMES.len()]);
    let id = sdk::run_context(path, &arguments, ENVIRONMENT);
    check(id > 0, "start");
    check(sdk::wait(id as _) == 0, "child");
    sdk::write_str("largetest ok\n");
    0
}
