//! MantOS on the Raspberry Pi: the `status` program on the ST7789 display, a web
//! server and a shell on the network, while other programs come and go. Uses no storage.
//!
//! It runs for a limited time, because there is no keyboard to end it. Then the
//! watchdog resets the board and Linux starts. The same happens within 12 seconds
//! if the kernel stops or the program no longer updates the display.
#![no_std]
#![no_main]

use core::fmt::Write;
use core::ptr::{addr_of_mut, write_volatile};

use mantos_core::files::{RamEntry, RamFileSystem};
use mantos_core::runtime;

use mantos_arm_smoke::{
    board, console,
    interrupts::{self, interrupt_save, TICKS_PER_SECOND},
    memory, network,
    native_card::{native_log_feed_watchdog, Report},
    process::{self, Pi},
    sched, screen,
};

const RESULT_PASSED: u32 = 0x600d_0000;
const SECOND: u64 = TICKS_PER_SECOND as u64;
/// Set with `build.py --system --seconds`.
const RUN_TICKS: u64 = match u64::from_str_radix(env!("MANTOS_RUN_SECONDS"), 10) {
    Ok(seconds) => seconds * SECOND,
    Err(_) => panic!("MANTOS_RUN_SECONDS is not a number"),
};
/// The display must get a new picture at least this often.
const ANSWER_TICKS: u64 = 5 * SECOND;
/// An ended program stays in the list for a moment.
const ENDED_TICKS: u64 = 2 * SECOND;

/// The step that failed, also the number of LED flashes that reports it.
#[derive(Clone, Copy)]
enum Stage {
    Board = 1,
    Screen = 2,
    Status = 3,
}

/// Zero while running, `RESULT_PASSED` when the time is over, or the failed
/// [`Stage`].
#[no_mangle]
pub static mut SYSTEM_RESULT: u32 = 0;
static mut REPORT: Option<Report> = None;

macro_rules! program {
    ($name:literal) => {
        RamEntry::file(
            $name,
            include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/", $name)),
        )
    };
}

static FILES: [RamEntry; 4] = [
    RamEntry::directory(
        "bin",
        &[
            program!("console"),
            program!("demo"),
            program!("hello"),
            program!("load"),
            program!("msh"),
            program!("nslookup"),
            program!("parent"),
            program!("ping"),
            program!("status"),
            program!("telnetd"),
            program!("top"),
            program!("webserver"),
            program!("worker"),
        ],
    ),
    RamEntry::directory(
        "www",
        &[RamEntry::file(
            "index.html",
            include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/index.html")),
        )],
    ),
    RamEntry::file("hello.txt", b"Hello\n"),
    RamEntry::directory(
        "MantOS",
        &[RamEntry::directory(
            "conf",
            &[
                RamEntry::file("keyboard.yml", include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/MantOS/conf/keyboard.yml"))),
                RamEntry::file("network.yml", include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/MantOS/conf/network.yml"))),
                RamEntry::file("startup.yml", include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/MantOS/conf/startup.yml"))),
            ],
        )],
    ),
];
const NETWORK: &str = include_str!(concat!(env!("MANTOS_PROGRAMS"), "/MantOS/conf/network.yml"));
const DEFAULT_NETWORK: &str = include_str!(concat!(env!("MANTOS_PROGRAMS"), "/network-default.yml"));
const DEFAULT_STARTUP: &[&str] = &["/bin/status", "/bin/webserver", "/bin/telnetd"];

/// Programs to look at: when they start, in seconds, and how. Then it repeats.
/// They leave places for a shell and what it starts.
const SCHEDULE: [(u64, &str, &[&str]); 5] = [
    (6, "/bin/load", &["35", "20"]),
    (30, "/bin/parent", &[]),
    (36, "/bin/worker", &["fault"]),
    (42, "/bin/load", &["100", "8"]),
    (56, "/bin/hello", &[]),
];
const SCHEDULE_SECONDS: u64 = 60;

/// The programs started from the schedule.
struct Visitors {
    next: usize,
    round: u64,
    running: [Option<Visitor>; 6],
}

#[derive(Clone, Copy)]
struct Visitor {
    id: u32,
    ended: Option<u64>,
}

impl Visitors {
    const fn new() -> Self {
        Self {
            next: 0,
            round: 0,
            running: [None; 6],
        }
    }

    fn step(&mut self, now: u64) {
        for place in &mut self.running {
            let Some(visitor) = place else { continue };
            if runtime::is_running::<Pi>(visitor.id) {
                continue;
            }
            let ended = *visitor.ended.get_or_insert(now);
            if now >= ended + ENDED_TICKS {
                let _ = runtime::wait::<Pi>(visitor.id);
                *place = None;
            }
        }
        let (second, path, arguments) = SCHEDULE[self.next];
        if now < (self.round * SCHEDULE_SECONDS + second) * SECOND {
            return;
        }
        if let Some(place) = self.running.iter_mut().find(|place| place.is_none()) {
            *place = runtime::start::<Pi>(path, arguments)
                .ok()
                .map(|id| Visitor { id, ended: None });
        }
        self.next += 1;
        if self.next == SCHEDULE.len() {
            self.next = 0;
            self.round += 1;
        }
    }
}

fn ticks() -> u64 {
    sched::cpu_stats().0
}

/// Starts `status` and watches it until the time is over.
fn run() -> Result<(), Stage> {
    unsafe { screen::initialize() }.map_err(|_| Stage::Screen)?;
    let mut status = mantos_core::startup::start::<Pi>(DEFAULT_STARTUP, |problem| {
        match problem {
            mantos_core::startup::Problem::Invalid(error) => {
                let line = error.map_or(0, |error| error.line);
                let _ = write!(console::Console, "startup.yml: line {line}; using defaults\n");
            }
            mantos_core::startup::Problem::TooLarge => {
                let _ = write!(console::Console, "startup.yml: too large; using defaults\n");
            }
            mantos_core::startup::Problem::TooMany => {
                let _ = write!(console::Console, "startup.yml: too many programs; using defaults\n");
            }
            mantos_core::startup::Problem::Program(path) => {
                let _ = write!(console::Console, "startup: could not start {path}\n");
            }
        }
    });
    if status.is_none() {
        screen::show_text("MantOS runs\n");
    }
    let mut visitors = Visitors::new();
    let mut pictures = screen::pictures();
    let mut answered = ticks();
    let mut renewed = 0;
    loop {
        let now = ticks();
        if screen::pictures() != pictures {
            pictures = screen::pictures();
            answered = now;
        }
        if screen::failed() {
            return Err(Stage::Status);
        }
        if let Some(id) = status.filter(|id| !runtime::is_running::<Pi>(*id)) {
            if runtime::wait::<Pi>(id) != Ok(0) {
                return Err(Stage::Status);
            }
            status = None;
            screen::show_text("MantOS runs\n");
            answered = now;
        }
        if status.is_some() && now - answered > ANSWER_TICKS {
            return Err(Stage::Status);
        }
        if now >= RUN_TICKS {
            return Ok(());
        }
        if now >= renewed + SECOND {
            renewed = now;
            unsafe { native_log_feed_watchdog() };
        }
        visitors.step(now);
        sched::wait_event(TICKS_PER_SECOND / 4);
    }
}

fn set_result(result: u32) {
    unsafe { write_volatile(addr_of_mut!(SYSTEM_RESULT), result) };
    board::drain();
}

fn fail(stage: Stage) -> ! {
    // Show the failure without depending on what has just failed.
    let _ = interrupt_save();
    set_result(stage as u32);
    unsafe { (*addr_of_mut!(REPORT)).take().unwrap().finish(stage as u32) }
}

extern "C" fn first() {
    match run() {
        // `status` goes on until the watchdog resets the board.
        Ok(()) => set_result(RESULT_PASSED),
        Err(stage) => fail(stage),
    }
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
    unsafe {
        *addr_of_mut!(REPORT) = Some(Report::start());
        // The firmware must leave the memory of the kernel and programs alone.
        if board::check_tree_with_image_end(dtb, memory::MEMORY_START as u64).is_err() {
            fail(Stage::Board);
        }
        console::initialize();
        process::mount(RamFileSystem::new(&FILES));
        // The firmware answers through memory, so ask before the caches are on.
        #[cfg(not(feature = "serial-network"))]
        let mac = board::power_and_mac(|_, _, _| {}).ok();
        #[cfg(feature = "serial-network")]
        let mac = Some([2, 0, 0, 0, 0, 1]);
        network::configure(NETWORK, DEFAULT_NETWORK, mac);
        if !memory::initialize(dtb) {
            fail(Stage::Board);
        }
        interrupts::initialize();
        sched::spawn(first);
        sched::spawn(network::thread);
        sched::start()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    let _ = interrupt_save();
    loop {}
}
