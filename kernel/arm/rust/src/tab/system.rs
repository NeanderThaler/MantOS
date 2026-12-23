//! MantOS on the Galaxy Tab S: kernel messages on the left of the screen and the
//! `status` program's picture on the right, while other programs come and go.
//! Uses no storage.
//!
//! There is no input yet, so after a while it restarts into LineageOS. The
//! watchdog does the same if the kernel stops or `status` stops drawing.
#![no_std]
#![no_main]

use core::fmt::Write;

use mantos_core::files::{RamEntry, RamFileSystem};
use mantos_core::runtime;

use mantos_arm_smoke::{
    console::{self, Console},
    interrupts::{self, interrupt_save, TICKS_PER_SECOND},
    memory, platform,
    process::{self, Pi},
    sched, screen,
};

const SECOND: u64 = TICKS_PER_SECOND as u64;
const RUN_TICKS: u64 = 40 * SECOND;
/// `status` must draw a new picture at least this often.
const ANSWER_TICKS: u64 = 5 * SECOND;

/// The step that failed, as the log and the screen report it.
#[derive(Clone, Copy)]
enum Stage {
    Memory = 1,
    Screen = 2,
    Status = 3,
}

macro_rules! program {
    ($name:literal) => {
        RamEntry::file(
            $name,
            include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/", $name)),
        )
    };
}

static FILES: [RamEntry; 2] = [
    RamEntry::directory(
        "bin",
        &[
            program!("demo"),
            program!("hello"),
            program!("load"),
            program!("parent"),
            program!("status"),
            program!("worker"),
        ],
    ),
    RamEntry::file("hello.txt", b"Hello\n"),
];

/// Programs that come and go: the second at which they start, and how.
const SCHEDULE: [(u64, &str, &[&str]); 4] = [
    (3, "/bin/hello", &[]),
    (8, "/bin/load", &["35", "20"]),
    (15, "/bin/parent", &[]),
    (30, "/bin/hello", &[]),
];

fn ticks() -> u64 {
    sched::cpu_stats().0
}

/// `MANTOS_TAB_CRASH=fault` or `panic` builds an image that fails on purpose, to
/// see that the crash is reported.
fn crash_if_asked() {
    match option_env!("MANTOS_TAB_CRASH") {
        // Nothing is mapped there.
        Some("fault") => unsafe {
            core::ptr::read_volatile(0xf000_0000 as *const u32);
        },
        Some("panic") => panic!("on purpose"),
        _ => {}
    }
}

fn run() -> Result<(), Stage> {
    unsafe { screen::initialize() }.map_err(|_| Stage::Screen)?;
    let _ = writeln!(
        Console,
        "Memory for programs: {} MiB. Starting status.",
        memory::total() >> 20
    );
    let status = runtime::start::<Pi>("/bin/status", &[]).map_err(|_| Stage::Status)?;
    let mut scheduled = SCHEDULE.iter().peekable();
    let mut pictures = screen::pictures();
    let mut answered = ticks();
    let mut second = 0;
    loop {
        let now = ticks();
        if screen::pictures() != pictures {
            pictures = screen::pictures();
            answered = now;
        }
        if !runtime::is_running::<Pi>(status) || now - answered > ANSWER_TICKS {
            return Err(Stage::Status);
        }
        if now >= RUN_TICKS {
            return Ok(());
        }
        if now >= (second + 1) * SECOND {
            second += 1;
            unsafe { platform::feed_watchdog() };
            if second % 5 == 0 {
                let _ = writeln!(Console, "Running for {second} s of {} s", RUN_TICKS / SECOND);
            }
            if second == 5 {
                crash_if_asked();
            }
        }
        if let Some(&(_, path, arguments)) = scheduled.next_if(|&&(start, ..)| now >= start * SECOND)
        {
            if runtime::start::<Pi>(path, arguments).is_err() {
                let _ = writeln!(Console, "{path} did not start");
            }
        }
        sched::wait_event(TICKS_PER_SECOND / 4);
    }
}

fn finish(result: Result<(), Stage>) -> ! {
    let _ = interrupt_save();
    unsafe { platform::report_finish(result.err().map_or(0, |stage| stage as u32)) }
}

extern "C" fn first() {
    finish(run())
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(atags: usize) -> ! {
    unsafe {
        platform::report_start();
        console::initialize();
        process::mount(RamFileSystem::new(&FILES));
        if !memory::initialize(atags) {
            finish(Err(Stage::Memory));
        }
        interrupts::initialize();
        sched::spawn(first);
        sched::start()
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = interrupt_save();
    platform::panic(info)
}
