//! MantOS on the Raspberry Pi. The default image runs `status` on the ST7789
//! display, a web server and a shell on the network, while other programs come
//! and go. The `hdmi-desktop` feature builds a separate image which starts the
//! desktop on HDMI and keeps the ST7789 for other programs. Uses no storage,
//! except that the feature `sd-modules` reads modules from the SD card.
//!
//! It runs for a limited time, because there is no keyboard to end it. Then the
//! watchdog resets the board and Linux starts. The same happens within 12 seconds
//! if the kernel stops or the program no longer updates the display.
#![no_std]
#![no_main]

use core::ptr::{addr_of_mut, write_volatile};

use mantos_core::files::{RamEntry, RamFileSystem};
use mantos_core::{runtime, settings};

#[cfg(feature = "hdmi")]
use mantos_arm_smoke::hdmi;
#[cfg(all(feature = "sd-modules", not(feature = "sd-speed")))]
use mantos_arm_smoke::card_modules;
#[cfg(feature = "sd-speed")]
use mantos_arm_smoke::sd_speed;
#[cfg(feature = "usb-thread")]
use mantos_arm_smoke::usb_files;
use mantos_arm_smoke::{
    board, console,
    interrupts::{self, interrupt_save, TICKS_PER_SECOND},
    memory, network,
    native_card::{self, native_log_feed_watchdog, native_log_reset_watchdog, Report},
    process::{self, Pi},
    random,
    sched, usb_thread,
};
use mantos_arm_smoke::screen;

const RESULT_PASSED: u32 = 0x600d_0000;
const SECOND: u64 = TICKS_PER_SECOND as u64;
/// Set with `arm_build.py --system --seconds`.
const RUN_TICKS: u64 = match u64::from_str_radix(env!("MANTOS_RUN_SECONDS"), 10) {
    Ok(seconds) => seconds * SECOND,
    Err(_) => panic!("MANTOS_RUN_SECONDS is not a number"),
};
/// The display must get a new picture at least this often.
const ANSWER_TICKS: u64 = 5 * SECOND;
/// An ended program stays in the list for a moment.
const ENDED_TICKS: u64 = 2 * SECOND;

#[cfg(feature = "hdmi-desktop")]
const WATCHED_PROGRAM: &str = "/bin/desktop";
#[cfg(not(feature = "hdmi-desktop"))]
const WATCHED_PROGRAM: &str = "/bin/status";

#[cfg(feature = "hdmi-desktop")]
fn picture_count() -> u32 {
    hdmi::pictures()
}

#[cfg(not(feature = "hdmi-desktop"))]
fn picture_count() -> u32 {
    screen::pictures()
}

/// The step that failed, also the number of LED flashes that reports it.
#[derive(Clone, Copy)]
enum Stage {
    Board = 1,
    Screen = 2,
    Program = 3,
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

#[cfg(feature = "hdmi-desktop")]
macro_rules! wallpaper {
    ($size:literal) => {
        RamEntry::file(
            concat!($size, ".bmp"),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../programs/desktop/wallpapers/",
                $size,
                ".bmp"
            )),
        )
    };
}

macro_rules! setting {
    ($name:literal) => {
        RamEntry::file(
            $name,
            include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/", $name)),
        )
    };
}

#[cfg(not(feature = "hdmi-desktop"))]
static FILES: [RamEntry; 4] = [
    RamEntry::directory(
        "bin",
        &[
            program!("console"),
            program!("demo"),
            #[cfg(rtl8188cus_http)]
            program!("fetch"),
            program!("fileserver"),
            program!("hello"),
            program!("load"),
            program!("messages"),
            program!("msh"),
            program!("nslookup"),
            program!("parent"),
            program!("passwd"),
            program!("ping"),
            program!("status"),
            program!("telnetd"),
            program!("top"),
            #[cfg(not(pi_wifi_trial_image))]
            program!("tunnel"),
            program!("webserver"),
            program!("worker"),
            #[cfg(feature = "test-modules")]
            program!("testmodule"),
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
        &[
            include!(concat!(env!("MANTOS_PROGRAMS"), "/settings.rs")),
            #[cfg(feature = "test-modules")]
            RamEntry::directory("kernel", &[
                RamEntry::directory("current", &[RamEntry::file(
                    "test-module",
                    include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/testmodule-current")),
                )]),
                RamEntry::directory("fallback", &[RamEntry::file(
                    "test-module",
                    include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/testmodule-fallback")),
                )]),
            ]),
        ],
    ),
];

#[cfg(feature = "hdmi-desktop")]
static FILES: [RamEntry; 5] = [
    RamEntry::directory(
        "bin",
        &[
            program!("desktop"),
            RamEntry::file(
                "calc",
                include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/calculator")),
            ),
            program!("explorer"),
            program!("notepad"),
            program!("taskmanager"),
            program!("control-panel"),
            program!("wifi"),
            program!("msh"),
            program!("hello"),
            program!("load"),
            program!("parent"),
            program!("worker"),
        ],
    ),
    RamEntry::directory(
        "wallpapers",
        &[
            wallpaper!("1920x1080"),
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
        &[include!(concat!(env!("MANTOS_PROGRAMS"), "/settings.rs"))],
    ),
];

const NETWORK: &str = include_str!(concat!(env!("MANTOS_PROGRAMS"), "/network.yml"));
const STARTUP: &str = include_str!(concat!(env!("MANTOS_PROGRAMS"), "/startup.yml"));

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

fn run() -> Result<(), Stage> {
    #[cfg(not(feature = "hdmi-desktop"))]
    unsafe { screen::initialize() }.map_err(|_| Stage::Screen)?;
    #[cfg(feature = "hdmi-desktop")]
    let _ = unsafe { screen::initialize() };
    #[cfg(feature = "hdmi-desktop")]
    if !hdmi::graphics_ready() {
        return Err(Stage::Screen);
    }
    mantos_core::modules::initialize::<Pi>();
    let mut watched = None;
    // SAFETY: Only this thread reads settings.
    unsafe {
        settings::start_programs::<Pi>(STARTUP, &mut console::Console, &mut |command, process| {
            if command == WATCHED_PROGRAM {
                watched = Some(process);
            }
        });
    }
    let mut visitors = Visitors::new();
    let mut pictures = picture_count();
    let mut answered = ticks();
    let mut renewed = 0;
    #[cfg(rtl8188cus_http)]
    let mut wifi_fetch = None;
    #[cfg(rtl8188cus_http)]
    let mut wifi_fetch_started = false;
    loop {
        if native_card::restart_requested() {
            return Ok(());
        }
        let now = ticks();
        if picture_count() != pictures {
            pictures = picture_count();
            answered = now;
        }
        if let Some(watched) = watched {
            if !runtime::is_running::<Pi>(watched) || now - answered > ANSWER_TICKS {
                return Err(Stage::Program);
            }
        }
        if RUN_TICKS != 0 && now >= RUN_TICKS {
            return Ok(());
        }
        #[cfg(feature = "usb-thread")]
        let alive = || mantos_arm_smoke::usb_watchdog::has_progressed();
        #[cfg(not(feature = "usb-thread"))]
        let alive = || true;
        if now >= renewed + SECOND && alive() {
            renewed = now;
            unsafe {
                native_log_feed_watchdog();
                write_volatile(addr_of_mut!(native_card::NATIVE_LOG_LAST_FEED), board::now());
            }
        }
        visitors.step(now);
        #[cfg(rtl8188cus_http)]
        if let Some(pid) = wifi_fetch {
            if !runtime::is_running::<Pi>(pid) {
                let result = runtime::wait::<Pi>(pid);
                mantos_arm_smoke::usb_diagnosis::with_log(|log| log.event(
                    mantos_arm_smoke::usb_diagnosis::time_ms(),
                    format_args!("rtl8188cus HTTP fetch result={result:?}"),
                ));
                wifi_fetch = None;
            }
        } else if !wifi_fetch_started && network::wifi_selected() {
            wifi_fetch_started = true;
            let result = runtime::start::<Pi>("/bin/fetch", &[env!("RTL8188CUS_HTTP_URL")]);
            match result {
                Ok(pid) => wifi_fetch = Some(pid),
                Err(error) => mantos_arm_smoke::usb_diagnosis::with_log(|log| log.event(
                    mantos_arm_smoke::usb_diagnosis::time_ms(),
                    format_args!("rtl8188cus HTTP fetch could not start: {error}"),
                )),
            }
        }
        mantos_core::modules::kernel_wait::<Pi>(TICKS_PER_SECOND / 4);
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
    #[cfg(feature = "hdmi")]
    hdmi::flush();
    unsafe { (*addr_of_mut!(REPORT)).take().unwrap().finish(stage as u32) }
}

extern "C" fn first() {
    #[cfg(feature = "usb-storage-write")]
    usb_thread::storage_diagnostic();
    let result = run();
    usb_thread::report_round_times();
    match result {
        // The watched program goes on until the watchdog resets the board.
        Ok(()) => {
            set_result(RESULT_PASSED);
            if native_card::restart_requested() {
                unsafe { native_log_reset_watchdog() };
            }
        }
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
        #[cfg(feature = "usb-thread")]
        process::mount_usb(usb_files::name());
        // The firmware answers through memory, so ask before the caches are on.
        #[cfg(not(feature = "serial-network"))]
        let mac = board::power_and_mac(|_, _, _| {}).ok();
        #[cfg(feature = "serial-network")]
        let mac = Some([2, 0, 0, 0, 0, 1]);
        #[cfg(feature = "hdmi")]
        hdmi::initialize(dtb);
        network::configure(NETWORK, mac);
        // The card driver starts with the caches off, and then needs memory.
        #[cfg(all(feature = "sd-modules", not(feature = "sd-speed")))]
        let card = card_modules::pi::find(dtb);
        #[cfg(feature = "sd-speed")]
        let speed = sd_speed::pi::find(dtb);
        if !memory::initialize(dtb) {
            fail(Stage::Board);
        }
        #[cfg(all(feature = "sd-modules", not(feature = "sd-speed")))]
        card_modules::pi::mount(card, &FILES);
        #[cfg(feature = "sd-speed")]
        sd_speed::pi::run(speed);
        interrupts::initialize();
        random::start();
        sched::spawn(first);
        #[cfg(feature = "hdmi")]
        if hdmi::mapping().is_some() {
            sched::spawn(hdmi::thread);
        }
        sched::spawn(usb_thread::thread);
        sched::start()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    let _ = interrupt_save();
    console::write(b"Kernel panic\n");
    #[cfg(feature = "hdmi")]
    hdmi::flush();
    loop {}
}
