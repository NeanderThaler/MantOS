//! MantOS on the Galaxy Tab S: the desktop, operated by touch and an on-screen
//! keyboard. The log view has the kernel's messages on the left and the `status`
//! program's picture on the right, while other programs come and go. With the
//! Wi-Fi firmware, in the image or on the card, and a network in the build, also
//! a web server and a telnet shell. The micro-USB port is a serial port with the
//! log and a shell for the PC. A microSD card appears in `/sd` ([`storage`]).
//!
//! It restarts into LineageOS when Home is pressed, after a long time without
//! input and at the latest after the run time. The watchdog does the same if the
//! kernel stops or `status` stops drawing.
#![no_std]
#![no_main]

use core::fmt::Write;

use mantos_core::files::{RamEntry, RamFileSystem};
use mantos_core::runtime;

use mantos_arm_smoke::{
    console::{self, Console},
    interrupts::{self, interrupt_save, TICKS_PER_SECOND},
    memory, native_card, network, platform,
    process::{self, Pi},
    sched, screen,
    tab::{
        battery_guard::{self, Action, Guard},
        storage, ui, usb_power, Mmio,
    },
};

const SECOND: u64 = TICKS_PER_SECOND as u64;
/// Set with `tablet_build.py --system --seconds`; 0 means no limit.
const RUN_TICKS: u64 = match option_env!("MANTOS_TAB_SECONDS") {
    None => 600 * SECOND,
    Some(text) => match u64::from_str_radix(text, 10) {
        Ok(0) => u64::MAX,
        Ok(seconds) => seconds * SECOND,
        Err(_) => panic!("MANTOS_TAB_SECONDS is not a number"),
    },
};
/// `status` must draw a new picture at least this often.
const ANSWER_TICKS: u64 = 5 * SECOND;

/// The step that failed, as the log and the screen report it.
#[derive(Clone, Copy)]
enum Stage {
    Memory = 1,
    Screen = 2,
    Status = 3,
    /// A kernel on trial got no network address.
    #[cfg_attr(not(wifi_firmware), allow(dead_code))]
    Unreachable = 4,
    EmmcRead = 5,
}

macro_rules! program {
    ($name:literal) => {
        RamEntry::file(
            $name,
            include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/", $name)),
        )
    };
}

macro_rules! setting {
    ($name:literal) => {
        program!($name)
    };
}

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

static FILES: [RamEntry; 5] = [
    RamEntry::directory(
        "bin",
        &[
            RamEntry::file(
                "calc",
                include_bytes!(concat!(env!("MANTOS_PROGRAMS"), "/calculator")),
            ),
            program!("console"),
            program!("demo"),
            program!("desktop"),
            program!("fileserver"),
            #[cfg(not(mantos_tab_disk_programs))]
            program!("hello"),
            program!("load"),
            program!("messages"),
            program!("msh"),
            program!("notepad"),
            program!("explorer"),
            program!("taskmanager"),
            program!("control-panel"),
            program!("nslookup"),
            program!("parent"),
            program!("passwd"),
            program!("ping"),
            program!("status"),
            program!("telnetd"),
            program!("top"),
            program!("webserver"),
            program!("worker"),
            program!("wifi"),
        ],
    ),
    RamEntry::directory(
        "wallpapers",
        &[wallpaper!("2560x1600")],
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

/// Programs that come and go: the second at which they start, and how.
#[cfg(not(mantos_tab_disk_programs))]
const SCHEDULE: [(u64, &str, &[&str]); 4] = [
    (3, "/bin/hello", &[]),
    (8, "/bin/load", &["35", "20"]),
    (15, "/bin/parent", &[]),
    (30, "/bin/hello", &[]),
];

/// The disk-program fixture is started by `storage::start_program`; do not
/// schedule the embedded recovery path in this variant.
#[cfg(mantos_tab_disk_programs)]
const SCHEDULE: [(u64, &str, &[&str]); 2] = [
    (8, "/bin/load", &["35", "20"]),
    (15, "/bin/parent", &[]),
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

/// Wi-Fi with the chip's firmware, which is not part of the repository. The
/// network's name and the key of its password are set with `tablet_build.py --env`;
/// without them the chip only lists the networks around.
#[cfg(wifi_firmware)]
mod wireless {
    use core::fmt::Write;
    use core::ptr::addr_of_mut;

    use mantos_arm_smoke::{
        console::Console,
        network, platform, sched,
        tab::{
            wifi,
            wifi_control::{self, Command},
            wifi_link::Link,
        },
    };
    use mantos_core::net::wpa::derive_pmk_with_tick;
    use mantos_core::wifi::WifiCredentials;

    /// The firmware and NVRAM of the image.
    #[cfg(not(wifi_firmware_card))]
    fn files() -> (&'static [u8], &'static [u8]) {
        (
            include_bytes!(concat!(env!("MANTOS_WIFI_FIRMWARE"), "/bcmdhd_sta.bin")),
            include_bytes!(concat!(env!("MANTOS_WIFI_FIRMWARE"), "/nvram_net.txt_4354_a1")),
        )
    }

    #[cfg(not(wifi_firmware_card))]
    pub fn load() -> bool {
        true
    }

    #[cfg(wifi_firmware_card)]
    static mut FILES: (&[u8], &[u8]) = (&[], &[]);

    /// The firmware and NVRAM which [`load`] read.
    #[cfg(wifi_firmware_card)]
    fn files() -> (&'static [u8], &'static [u8]) {
        // SAFETY: Only written before the first thread.
        unsafe { *addr_of_mut!(FILES) }
    }

    /// Reads both files from the card. Without them Wi-Fi stays off.
    ///
    /// # Safety
    /// Call once, after the card was mounted and before the first thread.
    #[cfg(wifi_firmware_card)]
    pub unsafe fn load() -> bool {
        use mantos_arm_smoke::{
            memory,
            tab::{storage, wifi_files},
        };

        // The kernel's own four MiB have no room for the files: a block of the
        // memory for programs, which is kept if they are in it.
        const LENGTH: usize = wifi_files::FIRMWARE_ROOM + wifi_files::NVRAM_ROOM;
        const ORDER: usize = (LENGTH.next_power_of_two() / 4096).trailing_zeros() as usize;
        let off = || {
            let _ = writeln!(Console, "Wi-Fi: off, without its firmware");
            wifi_control::disable();
            false
        };
        let Some(block) = memory::allocate_block(ORDER) else {
            let _ = writeln!(Console, "Wi-Fi: no memory for the firmware");
            return off();
        };
        // SAFETY: The block is at least this long and nothing else uses it.
        let buffer = unsafe {
            core::ptr::write_bytes(block, 0, LENGTH);
            core::slice::from_raw_parts_mut(block, LENGTH)
        };
        let (firmware, nvram) = buffer.split_at_mut(wifi_files::FIRMWARE_ROOM);
        let Some((firmware_length, nvram_length)) = storage::load_wifi_firmware(firmware, nvram)
        else {
            memory::free_block(block, ORDER);
            return off();
        };
        // SAFETY: Nothing else runs yet.
        unsafe { *addr_of_mut!(FILES) = (&firmware[..firmware_length], &nvram[..nvram_length]) };
        true
    }
    pub const NETWORK: &str = include_str!(concat!(env!("MANTOS_PROGRAMS"), "/network.yml"));
    const SSID: Option<&str> = option_env!("MANTOS_WIFI_SSID");
    const KEY: Option<&str> = option_env!("MANTOS_WIFI_PMK");

    fn hex<const N: usize>(text: &str) -> Option<[u8; N]> {
        let mut digits = text.chars().filter(|&c| c != ':').map(|c| c.to_digit(16));
        let mut bytes = [0; N];
        for byte in &mut bytes {
            *byte = (digits.next()?? << 4 | digits.next()??) as u8;
        }
        Some(bytes)
    }

    /// The address of the build settings, else the placeholder of the NVRAM.
    pub fn mac() -> [u8; 6] {
        option_env!("MANTOS_WIFI_MAC")
            .and_then(hex)
            .unwrap_or([0x00, 0x90, 0x4c, 0x16, 0x70, 0x01])
    }

    fn link_down() {
        network::with_stack(|stack| {
            stack.set_link(mantos_core::net::stack::Link::Down);
            while stack.frame_to_send().is_some() {
                stack.frame_sent();
            }
        });
    }

    fn start() -> Result<wifi::Device<'static>, wifi::Error> {
        link_down();
        static mut BUFFERS: wifi::Buffers = wifi::Buffers::new();
        // SAFETY: Only the Wi-Fi thread starts the chip, and it drops the device
        // before it starts it again.
        let buffers = unsafe { &mut *addr_of_mut!(BUFFERS) };
        let settings = wifi::Settings {
            country: Some(*b"DE"),
            mac: Some(mac()),
            tick: || unsafe { platform::feed_watchdog() },
        };
        let (firmware, nvram) = files();
        wifi::start(&mut Console, firmware, nvram, &settings, buffers)
    }

    fn error_code(error: wifi::Error) -> i32 {
        let _ = writeln!(Console, "Wi-Fi: {error:?}");
        match error {
            wifi::Error::Timeout(_) => -4,
            wifi::Error::Invalid(_) => -1,
            _ => -3,
        }
    }

    fn scan() {
        match start() {
            Ok(mut device) => match device.scan(&mut Console) {
                Ok(found) => wifi_control::scan_finished(found, 0),
                Err(error) => wifi_control::scan_finished(&[], error_code(error)),
            },
            Err(error) => wifi_control::scan_finished(&[], error_code(error)),
        }
    }

    fn serve(link: &mut Link<'static>) {
        let result = network::serve_with(link, wifi_control::command_pending);
        link_down();
        if result.is_err() && !wifi_control::command_pending() {
            wifi_control::link_lost();
        }
    }

    fn connect_build(ssid: &str, pmk: [u8; 32]) {
        wifi_control::connect_started();
        let active = wifi_control::find_network(ssid.as_bytes());
        let joined = start().and_then(|device| {
            Link::join(&mut Console, device, ssid.as_bytes(), pmk, || unsafe {
                platform::feed_watchdog()
            })
        });
        let mut link = match joined {
            Ok(link) => link,
            Err(error) => {
                wifi_control::connect_finished(Err(error_code(error)), None);
                return;
            }
        };
        wifi_control::connect_finished(Ok(()), active);
        serve(&mut link);
    }

    fn connect_runtime(mut credentials: WifiCredentials) {
        let active = wifi_control::find_network(credentials.ssid());
        let Some(mut pmk) = derive_pmk_with_tick(credentials.password(), credentials.ssid(), || {
            unsafe { platform::feed_watchdog() }
        }) else {
            wifi_control::connect_finished(Err(-1), None);
            return;
        };
        credentials.password.fill(0);
        let joined = start().and_then(|device| {
            Link::join(&mut Console, device, credentials.ssid(), pmk, || unsafe {
                platform::feed_watchdog()
            })
        });
        pmk.fill(0);
        let mut link = match joined {
            Ok(link) => link,
            Err(error) => {
                wifi_control::connect_finished(Err(error_code(error)), None);
                return;
            }
        };
        wifi_control::connect_finished(Ok(()), active);
        serve(&mut link);
    }

    pub extern "C" fn thread() {
        // Lists the networks once, also without build settings.
        if wifi_control::scan() == 0 {
            let _ = wifi_control::take_command();
            scan();
        }
        // The network of the build settings, until the desktop connects to
        // another one.
        let mut automatic = match (SSID, KEY.and_then(hex)) {
            (Some(ssid), Some(pmk)) => Some((ssid, pmk)),
            _ => None,
        };
        loop {
            match wifi_control::take_command() {
                Command::Scan => scan(),
                Command::Connect(credentials) => {
                    automatic = None;
                    connect_runtime(credentials);
                }
                Command::None => {
                    if let Some((ssid, pmk)) = automatic {
                        connect_build(ssid, pmk);
                    }
                    if !wifi_control::command_pending() {
                        sched::wait_event(200);
                    }
                }
            }
        }
    }
}

/// Without the firmware only finds the chip.
#[cfg(not(wifi_firmware))]
fn probe_wifi() {
    if let Err(error) = mantos_arm_smoke::tab::wifi::probe(&mut Console) {
        let _ = writeln!(Console, "Wi-Fi: {error:?}");
    }
}

/// Puts the log of the run before, if the entry code kept one, where a shell
/// reads it.
fn keep_previous_log() {
    use mantos_arm_smoke::tab::ram_console::{saved, SAVED_LOG};
    use mantos_core::files::FileSystem;
    use mantos_core::runtime::Target;

    // SAFETY: The memory is reserved, mapped at its address and only written
    // before the kernel started.
    let Some(text) = (unsafe { saved(SAVED_LOG as *const u8) }) else {
        return;
    };
    let written = <Pi as Target>::files(|files| files.write("/tmp/previous.log", text));
    if written != Some(true) {
        let _ = writeln!(Console, "The log of the run before was not kept");
    }
}

/// How long a reloaded kernel may take to get a network address.
#[cfg(wifi_firmware)]
const NETWORK_TICKS: u64 = 180 * SECOND;

/// Starts the kernel on the card, if this is the installed one and there is one.
/// A reloaded kernel does not look, nor does the installed one which took over
/// from a failed kernel: it would start that one again and again.
///
/// # Safety
/// Call once, after the card was mounted and before the first thread and USB.
#[cfg(not(mantos_tab_disk_programs))]
unsafe fn start_from_card() {
    use mantos_arm_smoke::tab::reload::{self, Source};

    if reload::is_trial() || reload::is_fallback() {
        return;
    }
    // SAFETY: Nothing else runs yet.
    let stage = unsafe { reload::stage() };
    let Some(chosen) = storage::load_kernel(stage) else {
        return;
    };
    let kernel = match reload::check(&stage[..chosen.length], None) {
        Ok(kernel) => kernel,
        Err(rejected) => {
            let _ = writeln!(Console, "Kernel: the one on the card cannot start: {rejected:?}");
            return;
        }
    };
    let _ = writeln!(Console, "Kernel: starting the one on the card");
    reload::arm(kernel);
    reload::set_trial(true);
    reload::set_source(if chosen.trial {
        Source::CardTrial
    } else {
        Source::Card
    });
    // SAFETY: Interrupts are off before the first thread, and no device writes
    // to memory by itself yet.
    unsafe { reload::run_if_waiting() };
}

/// Keeps a new kernel from the card, which has shown that it works.
#[cfg(not(mantos_tab_disk_programs))]
fn confirm_card_kernel() {
    use mantos_arm_smoke::tab::reload::{self, Source};

    if reload::is_trial() && reload::source() == Source::CardTrial && storage::confirm_kernel() {
        reload::set_source(Source::Card);
    }
}

/// Disk-program builds never confirm a trial kernel from the read-only fixture.
#[cfg(mantos_tab_disk_programs)]
fn confirm_card_kernel() {}

/// Warns of a low battery, and switches off before it is empty.
fn guard_battery(guard: &mut Guard, ui: &mut ui::Ui, now: u64) {
    let Some((percent, mv, ma)) = usb_power::battery_state() else {
        return;
    };
    match guard.step(percent, mv, ma) {
        Some(Action::Warn) => {
            let _ = writeln!(Console, "Battery: low, {percent} %");
            ui.wake(now);
        }
        Some(Action::SwitchOff) => {
            let _ = writeln!(Console, "Battery: empty ({percent} %, {mv} mV); switching off");
            storage::flush_log(true);
            ui::switch_screen(false);
            // SAFETY: The power management unit is mapped at its address.
            battery_guard::power_off(&mut unsafe { Mmio::new(battery_guard::PMU_BASE) });
        }
        None => {}
    }
}

fn run() -> Result<(), Stage> {
    #[cfg(feature = "emmc-runtime-trial-payload")]
    let _ = writeln!(Console, "INTERNAL RUNTIME TRIAL: before screen init");
    unsafe { screen::initialize() }.map_err(|_| Stage::Screen)?;
    #[cfg(feature = "emmc-runtime-trial-payload")]
    let _ = writeln!(Console, "INTERNAL RUNTIME TRIAL: screen init returned");
    let _ = writeln!(
        Console,
        "Memory for programs: {} MiB. Starting status.",
        memory::total() >> 20
    );
    #[cfg(not(wifi_firmware))]
    probe_wifi();
    unsafe { platform::feed_watchdog() };
    if option_env!("MANTOS_TAB_G2D").is_some() {
        mantos_arm_smoke::tab::g2d_test::run();
    }
    keep_previous_log();
    if mantos_arm_smoke::tab::reload::is_trial() {
        // `tools/trials/tablet/push.py` looks for this line to tell this kernel from the installed one.
        let _ = writeln!(Console, "Kernel: started by reload");
    }
    let status = runtime::start::<Pi>("/bin/status", &[]).map_err(|_| Stage::Status)?;
    #[cfg(feature = "emmc-runtime-trial-payload")]
    let _ = writeln!(Console, "INTERNAL RUNTIME TRIAL: status spawned");
    #[cfg(wifi_firmware)]
    {
        let _ = runtime::start::<Pi>("/bin/webserver", &[]);
        let _ = runtime::start::<Pi>("/bin/telnetd", &[]);
    }
    let mut ui = ui::Ui::new(ticks());
    let mut guard = Guard::new();
    let mut scheduled = SCHEDULE.iter().peekable();
    let mut pictures = screen::pictures();
    #[cfg(feature = "emmc-runtime-trial-payload")]
    let mut drew = false;
    let mut answered = ticks();
    let mut second = 0;
    let mut address = 0;
    #[cfg(wifi_firmware)]
    let mut reached = false;
    loop {
        let now = ticks();
        if screen::pictures() != pictures {
            pictures = screen::pictures();
            answered = now;
            #[cfg(feature = "emmc-runtime-trial-payload")]
            if !drew {
                drew = true;
                let _ = writeln!(Console, "INTERNAL RUNTIME TRIAL: first UI frame");
            }
        }
        if !runtime::is_running::<Pi>(status) || now - answered > ANSWER_TICKS {
            return Err(Stage::Status);
        }
        #[cfg(feature = "emmc-runtime-trial-payload")]
        let expired = mantos_arm_smoke::tab::emmc::bootstrap::runtime_trial_expired(now, SECOND);
        #[cfg(not(feature = "emmc-runtime-trial-payload"))]
        let expired = now >= RUN_TICKS;
        if expired {
            #[cfg(feature = "emmc-runtime-trial-payload")]
            let _ = writeln!(Console, "INTERNAL RUNTIME TRIAL: software deadline reached; first_frame={drew}");
            return Ok(());
        }
        if native_card::restart_requested() || ui.poll(now) {
            return Ok(());
        }
        let ip = network::with_stack(|stack| stack.config().ip);
        if ip != address {
            address = ip;
            let [a, b, c, d] = ip.to_be_bytes();
            let _ = writeln!(Console, "Network: address {a}.{b}.{c}.{d}");
            if ip != 0 {
                #[cfg(wifi_firmware)]
                {
                    reached = true;
                }
                confirm_card_kernel();
            }
        }
        // A new kernel without network could not be replaced from the PC. One
        // which has had an address works, even if the Wi-Fi drops later, and a
        // confirmed one from the card may run where there is no network.
        #[cfg(wifi_firmware)]
        if !cfg!(feature = "emmc-default-runtime")
            && !reached
            && now >= NETWORK_TICKS
            && mantos_arm_smoke::tab::reload::is_trial()
            && mantos_arm_smoke::tab::reload::source() != mantos_arm_smoke::tab::reload::Source::Card
        {
            return Err(Stage::Unreachable);
        }
        if now >= (second + 1) * SECOND {
            second += 1;
            unsafe { platform::feed_watchdog() };
            if RUN_TICKS != u64::MAX {
                if second % 5 == 0 {
                    let _ = writeln!(Console, "Running for {second} s of {} s", RUN_TICKS / SECOND);
                }
            } else if second % 300 == 0 {
                // Rarely, so that a long run does not soon fill the log.
                let _ = writeln!(Console, "Running for {second} s");
            }
            if second == 5 {
                crash_if_asked();
            }
            // The internal default runtime starts nothing from the card.
            if second == 6 && !cfg!(feature = "emmc-default-runtime") {
                storage::start_program();
            }
            // Without Wi-Fi, running for a minute has to do.
            #[cfg(not(wifi_firmware))]
            if second == 60 {
                confirm_card_kernel();
            }
            storage::flush_log(false);
            if second % 10 == 0 {
                guard_battery(&mut guard, &mut ui, now);
            }
        }
        if let Some(&(_, path, arguments)) = scheduled.next_if(|&&(start, ..)| now >= start * SECOND)
        {
            if runtime::start::<Pi>(path, arguments).is_err() {
                let _ = writeln!(Console, "{path} did not start");
            }
        }
        sched::wait_event(ui::POLL_TICKS);
    }
}

fn finish(result: Result<(), Stage>) -> ! {
    let _ = interrupt_save();
    unsafe { platform::report_finish(result.err().map_or(0, |stage| stage as u32)) }
}

#[cfg(feature = "emmc-exit-diagnostic")]
fn diagnostic_exit() -> ! {
    unsafe extern "C" {
        fn mantos_emmc_diagnostic_exit() -> !;
    }
    // Runs before the MMU and services, with the entry watchdog still armed.
    #[cfg(feature = "emmc-default-loader")]
    park_default();
    #[cfg(not(feature = "emmc-default-loader"))]
    unsafe { mantos_emmc_diagnostic_exit() }
}

#[cfg(any(feature = "emmc-default-runtime", feature = "emmc-default-loader"))]
fn park_default() -> ! {
    unsafe extern "C" { fn mantos_emmc_default_park() -> !; }
    unsafe { mantos_emmc_default_park() }
}

extern "C" fn first() {
    finish(run())
}

#[no_mangle]
pub extern "C" fn mantos_arm_entry(atags: usize) -> ! {
    unsafe {
        platform::report_start();
        console::initialize();
        #[cfg(feature = "emmc-bootstrap-loader")]
        {
            use mantos_arm_smoke::tab::{emmc::bootstrap, reload::{self, Source}};
            // The default assembly stamps TRIAL before touching the host,
            // after filtering all stale/reloaded entries itself.
            let trial = reload::is_trial() && !cfg!(any(feature = "emmc-default-loader", feature = "emmc-runtime-trial-loader"));
            let fallback = reload::is_fallback();
            if trial || fallback {
                let _ = writeln!(Console, "EMMC INTERNAL SKIP: not a fresh entry");
                diagnostic_exit();
            }
            let _ = writeln!(Console, "EMMC INTERNAL READ-ONLY begin");
            let stage = reload::stage();
            match bootstrap::tablet::load(include_bytes!(env!("MANTOS_TAB_BOOTSTRAP_PLAN")), stage) {
                Ok(selected) => {
                    if let Some(kernel) = bootstrap::handoff(trial, fallback, &selected) {
                        let _ = writeln!(Console, "EMMC INTERNAL HANDOFF slot={} generation={} bytes={}",
                            if selected.slot == 0 { 'A' } else { 'B' }, selected.generation, selected.image_length);
                        reload::arm(kernel);
                        reload::set_trial(true);
                        reload::set_source(Source::InternalBootstrap);
                        platform::feed_watchdog();
                        reload::run_if_waiting();
                        let _ = writeln!(Console, "EMMC INTERNAL ERROR: copier returned");
                    } else {
                        let _ = writeln!(Console, "EMMC INTERNAL REFUSED: handoff bounds");
                    }
                }
                Err(error) => { let _ = writeln!(Console, "EMMC INTERNAL REFUSED: {error:?}"); }
            }
            diagnostic_exit();
        }
        #[cfg(feature = "emmc-bootstrap-payload")]
        {
            use mantos_arm_smoke::tab::{ram_console, reload::{self, Source}};
            if reload::is_trial() && reload::source() == Source::InternalBootstrap {
                if let Some(text) = ram_console::saved(ram_console::SAVED_LOG as *const u8)
                    .and_then(|text| core::str::from_utf8(text).ok())
                {
                    for line in text.lines().filter(|line| line.starts_with("EMMC INTERNAL HANDOFF ")) {
                        let _ = writeln!(Console, "{line}");
                    }
                }
                let _ = writeln!(Console, "EMMC INTERNAL PAYLOAD ENTERED (read-only)");
            } else {
                let _ = writeln!(Console, "EMMC INTERNAL PAYLOAD REFUSED: no internal handoff");
            }
            diagnostic_exit();
        }
        #[cfg(not(feature = "emmc-exit-diagnostic"))]
        {
        #[cfg(any(feature = "emmc-default-runtime", feature = "emmc-runtime-trial-payload"))]
        {
            use mantos_arm_smoke::tab::reload;
            #[cfg(feature = "emmc-default-runtime")]
            let internal = reload::source().permits_internal_runtime();
            #[cfg(feature = "emmc-runtime-trial-payload")]
            let internal = reload::source() == reload::Source::InternalBootstrap;
            if !reload::is_trial() || !internal {
                let _ = writeln!(Console, "EMMC INTERNAL RUNTIME REFUSED: no internal handoff");
                #[cfg(feature = "emmc-default-runtime")]
                park_default();
                #[cfg(feature = "emmc-runtime-trial-payload")]
                finish(Err(Stage::Memory));
            }
            let _ = writeln!(Console, "EMMC INTERNAL RUNTIME ENTERED");
            #[cfg(feature = "emmc-runtime-trial-payload")]
            {
                use mantos_arm_smoke::tab::ram_console;
                if let Some(text) = ram_console::saved(ram_console::SAVED_LOG as *const u8)
                    .and_then(|text| core::str::from_utf8(text).ok())
                {
                    for line in text.lines().filter(|line| line.starts_with("EMMC INTERNAL ")
                        || line.contains("INTERNAL RUNTIME TRIAL: before MMC takeover")) {
                        let _ = writeln!(Console, "{line}");
                    }
                }
                let _ = writeln!(Console, "INTERNAL RUNTIME TRIAL: before memory init");
            }
        }
        process::mount(RamFileSystem::new(&FILES));
        if !memory::initialize(atags) {
            finish(Err(Stage::Memory));
        }
        #[cfg(wifi_firmware)]
        network::configure(wireless::NETWORK, Some(wireless::mac()));
        interrupts::initialize();
        // Before any thread, which may use the power chip as well.
        // The internal default runtime only mounts the card; the temporary
        // runtime trial leaves it alone.
        if !cfg!(feature = "emmc-runtime-trial-payload") {
            storage::start(!cfg!(feature = "emmc-default-runtime"));
        }
        #[cfg(not(mantos_tab_disk_programs))]
        if !cfg!(any(feature = "emmc-default-runtime", feature = "emmc-runtime-trial-payload")) {
            start_from_card();
        }
        ui::power_on();
        // A thread that does not start would only be missed much later.
        let spawn = |thread: extern "C" fn()| {
            assert!(sched::spawn(thread) != sched::SPAWN_ERROR, "no kernel thread");
        };
        spawn(first);
        spawn(mantos_arm_smoke::tab::usb_serial::thread);
        #[cfg(wifi_firmware)]
        if wireless::load() {
            spawn(wireless::thread);
        }
        sched::start()
        }
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = interrupt_save();
    platform::panic(info)
}
