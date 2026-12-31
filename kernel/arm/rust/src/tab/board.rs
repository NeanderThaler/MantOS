//! What the kernel needs from the drivers, as declared in `platform/tab.rs`.
//! One core runs, and each function states when it is called.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use super::gic::{self, Gic};
use super::mct::{self, Mct, TICK_INTERRUPT};
use super::ram_console::{self, RamConsole};
use super::reload::{self, is_trial, set_trial};
#[cfg(feature = "emmc-default-runtime")]
use super::reload::Source;
use super::screen::{self, Console};
use super::watchdog::{self, Watchdog};
use super::Mmio;
use crate::platform::window_address;

/// The self-test expects at least 12 seconds.
const WATCHDOG_SECONDS: u32 = 20;
/// Output ends here, so that the log never wraps: the entry code recognizes a
/// second start of MantOS by the first line.
const OUTPUT_LIMIT: usize = ram_console::LIMIT - 4096;

static mut CONSOLE: Option<RamConsole> = None;
static mut LOGGED: usize = 0;
/// The kernel's text, left of the program's picture.
static mut SCREEN: Console = Console::EMPTY;
static mut GIC: Option<Gic<Mmio, Mmio>> = None;
static mut WATCHDOG: Option<Watchdog<Mmio, Mmio>> = None;

// SAFETY for every `Mmio::new`: device registers are mapped at their physical
// addresses, with and without memory protection.

fn timer() -> Mct<Mmio> {
    Mct::new(unsafe { Mmio::new(mct::BASE) })
}

fn new_watchdog() -> Watchdog<Mmio, Mmio> {
    unsafe {
        Watchdog::new(
            Mmio::new(watchdog::WATCHDOG_BASE),
            Mmio::new(watchdog::PMU_BASE),
        )
    }
}

fn log_address() -> *mut u8 {
    window_address(ram_console::PHYSICAL_BASE) as *mut u8
}

/// Ends a kernel on trial so that the installed MantOS starts: after a reset by
/// the watchdog the bootloader starts the recovery partition again, while a
/// software reset leads to LineageOS. Call with interrupts disabled.
fn leave_to_watchdog() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// Explicit stop for the default-boot candidate; recovery is selected by keys.
#[cfg(feature = "emmc-default-runtime")]
fn park_internal() -> ! {
    extern "C" {
        fn mantos_emmc_default_park() -> !;
    }
    unsafe { mantos_emmc_default_park() }
}

/// Runs `action` with the log, once it is open.
fn with_log(action: impl FnOnce(&mut RamConsole)) {
    // SAFETY: Callers have interrupts disabled or run before the first interrupt.
    if let Some(console) = unsafe { (*addr_of_mut!(CONSOLE)).as_mut() } {
        // SAFETY: The buffer is mapped at this address now.
        unsafe { console.rebase(log_address()) };
        action(console);
    }
}

/// Shows text on the screen. Before [`attach_screen`] it draws nothing.
fn show(bytes: &[u8]) {
    // SAFETY: Callers have interrupts disabled or run before the first interrupt.
    let console = unsafe { &mut *addr_of_mut!(SCREEN) };
    for chunk in bytes.utf8_chunks() {
        let _ = console.write_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            let _ = console.write_str("?");
        }
    }
}

/// Clears the screen and starts showing text on it.
///
/// # Safety
/// Call once, with memory protection on.
unsafe fn attach_screen() {
    let pixels = window_address(screen::FRAMEBUFFER_PHYSICAL) as *mut u8;
    let console = &mut *addr_of_mut!(SCREEN);
    // Clear all of it once, then keep the text left of the status picture and
    // above the keyboard.
    console.attach_tab(pixels, 2);
    let (width, height) = (crate::screen::LEFT - 40, crate::screen::TOP_HEIGHT);
    console.attach(pixels, width, height, screen::STRIDE, 2);
    screen::keep_refreshing(&mut Mmio::new(screen::TRIGCON));
}

/// Keeps the kernel's text off the screen while the shell is there.
///
/// Call with interrupts disabled.
pub(crate) fn set_log_hidden(hidden: bool) {
    // SAFETY: Callers have interrupts disabled.
    unsafe { (*addr_of_mut!(SCREEN)).set_hidden(hidden) };
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_now() -> u32 {
    let mut timer = timer();
    let _ = timer.start_counter();
    timer.micros() as u32
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_console_initialize() {
    // SAFETY: Only this module uses the buffer, and it is mapped.
    unsafe { *addr_of_mut!(CONSOLE) = Some(RamConsole::resume(log_address())) };
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_console_write(bytes: &[u8]) {
    // SAFETY: Interrupts are disabled.
    let logged = unsafe { &mut *addr_of_mut!(LOGGED) };
    let bytes = &bytes[..bytes.len().min(OUTPUT_LIMIT - *logged)];
    *logged += bytes.len();
    with_log(|console| console.append(bytes));
    show(bytes);
}

/// The first call with memory protection on, so the screen starts here as well.
#[no_mangle]
pub extern "Rust" fn mantos_tab_interrupts_initialize() {
    // SAFETY: Called once, with memory protection on.
    unsafe { attach_screen() };
    show(b"MantOS on the Galaxy Tab S\n");
    let mut controller = unsafe {
        Gic::new(
            Mmio::new(gic::DISTRIBUTOR_BASE),
            Mmio::new(gic::CPU_INTERFACE_BASE),
        )
    };
    controller.init();
    // SAFETY: Called once, with interrupts disabled.
    unsafe { *addr_of_mut!(GIC) = Some(controller) };
    with_log(|log| {
        let _ = log.write_str("\nMANTOS interrupt controller ready\n");
    });
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_tick_start(period_micros: u32) {
    debug_assert_eq!(period_micros, 1_000_000 / mct::TICK_HZ);
    let mut timer = timer();
    // SAFETY: No interrupt arrives before the first thread runs.
    let controller = unsafe { (*addr_of_mut!(GIC)).as_mut() };
    let (started, enabled) = match mct::start_and_enable(&mut timer, controller) {
        Ok(enabled) => (true, enabled),
        Err(_) => (false, false),
    };
    with_log(|log| {
        let _ = writeln!(log, "MANTOS tick started={started} enabled={enabled}");
    });
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_tick_acknowledge() -> bool {
    // SAFETY: Called only from the interrupt handler.
    let Some(controller) = (unsafe { (*addr_of_mut!(GIC)).as_mut() }) else {
        return false;
    };
    let Some(interrupt) = controller.acknowledge() else {
        return false;
    };
    let tick = interrupt.id() == TICK_INTERRUPT;
    if tick {
        timer().acknowledge();
    } else {
        // Nothing handles it, so it must not come again.
        controller.disable(interrupt.id());
    }
    controller.end(interrupt);
    tick
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_watchdog_feed() {
    // RECOVERY acceptance has an absolute hardware deadline even if the UI
    // keeps drawing or software time stops advancing. Entry arms it once.
    #[cfg(not(feature = "emmc-runtime-trial-payload"))]
    // SAFETY: Nothing else uses the watchdog meanwhile.
    if let Some(watchdog) = unsafe { (*addr_of_mut!(WATCHDOG)).as_mut() } {
        watchdog.feed();
    }
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_report_start() {
    let mut watchdog = new_watchdog();
    let _ = watchdog.arm(WATCHDOG_SECONDS);
    // SAFETY: Called once at entry.
    unsafe { *addr_of_mut!(WATCHDOG) = Some(watchdog) };
}

/// A crash message stays readable on the screen this long.
const CRASH_SECONDS: u32 = 10;

#[no_mangle]
pub extern "Rust" fn mantos_tab_crash_reset() -> ! {
    #[cfg(feature = "emmc-runtime-trial-payload")]
    return_runtime_trial();
    #[cfg(not(feature = "emmc-runtime-trial-payload"))]
    {
        // The crash message also goes to the PC.
        super::usb_serial::flush();
        mantos_tab_watchdog_feed();
        super::ui::switch_screen(true);
        crate::screen::show_log();
        let start = mantos_tab_now();
        while mantos_tab_now().wrapping_sub(start) < CRASH_SECONDS * 1_000_000 {}
        #[cfg(feature = "emmc-default-runtime")]
        park_internal();
        #[cfg(not(feature = "emmc-default-runtime"))]
        if is_trial() {
            leave_to_watchdog();
        }
        #[cfg(not(feature = "emmc-default-runtime"))]
        new_watchdog().reset()
    }
}

#[cfg(feature = "emmc-runtime-trial-payload")]
fn return_runtime_trial() -> ! {
    unsafe extern "C" {
        fn mantos_emmc_diagnostic_exit() -> !;
    }
    unsafe { mantos_emmc_diagnostic_exit() }
}

#[no_mangle]
pub extern "Rust" fn mantos_tab_report_finish(stage: u32) -> ! {
    with_log(|log| {
        let _ = match stage {
            0 => log.write_str("\nMANTOS finished\n"),
            _ => writeln!(log, "\nMANTOS failed at stage {stage}"),
        };
    });
    #[cfg(feature = "emmc-runtime-trial-payload")]
    return_runtime_trial();
    #[cfg(not(feature = "emmc-runtime-trial-payload"))]
    {
        // LineageOS expects a panel which shows its picture.
        super::ui::switch_screen(true);
        super::storage::flush_log(true);
        super::usb_serial::flush();
        #[cfg(feature = "emmc-default-runtime")]
        {
            if stage == 0 && reload::is_waiting() {
                mantos_tab_watchdog_feed();
                if super::usb_dwc3::stop() {
                    set_trial(true);
                    reload::set_source(Source::InternalReload);
                    // SAFETY: Interrupts are off and USB DMA has stopped.
                    unsafe { reload::run_if_waiting() };
                } else {
                    let _ = writeln!(crate::console::Console, "Kernel reload refused: USB DMA did not stop");
                }
            }
            park_internal();
        }
        #[cfg(not(feature = "emmc-default-runtime"))]
        {
            if stage != 0 && is_trial() {
                mantos_tab_watchdog_feed();
                leave_to_watchdog();
            }
            #[cfg(all(target_arch = "arm", feature = "tab"))]
            if stage == 0 {
                // A kernel which waits starts instead of a reset. USB writes to memory by
                // itself, so it stops first; the watchdog goes on.
                mantos_tab_watchdog_feed();
                if super::usb_dwc3::stop() {
                    set_trial(reload::is_waiting());
                    // SAFETY: Interrupts are off and MantOS has ended with USB stopped.
                    unsafe { reload::run_if_waiting() };
                }
            }
            set_trial(false);
            new_watchdog().reset()
        }
    }
}
