//! Programs on the Pi: their threads and memory for the shared process rules,
//! and the system calls that need a driver of this target.

use core::fmt::Write;
use core::ptr::addr_of_mut;

use mantos_core::files::{FileSystem, RamFileSystem};
use mantos_core::loader::{self, LoadError};
#[cfg(mantos_tab_disk_programs)]
#[allow(unexpected_cfgs)]
use mantos_core::loader::DetailedLoadError;
use mantos_core::memory_files::{PageAllocator, WithMemoryFiles};
use mantos_core::net::stack::Stack;
use mantos_core::program_memory;
use mantos_core::process::{EndReason, Process, ProcessTable, EXIT_FAULT};
use mantos_core::mounted::WithMount;
use mantos_core::runtime::{self, Target};
use mantos_core::sched::EVENT_OTHER;
use mantos_core::switching::Threads;
use mantos_core::syscall::*;
use mantos_core::terminal::Terminals;
use mantos_core::terminal_calls;

use crate::console::Console;
#[cfg(any(feature = "tab", feature = "usb-thread"))]
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::{memory, network, sched, screen};

static mut TABLE: ProcessTable = ProcessTable::new();
static mut TERMINALS: Terminals = Terminals::new();
static mut MESSAGES: mantos_core::messages::Messages = mantos_core::messages::Messages::new();

/// Pages for the files in `/tmp`.
pub struct PiPages;

impl PageAllocator for PiPages {
    fn allocate_page(&mut self) -> Option<*mut u8> {
        memory::allocate_block(0)
    }

    fn free_page(&mut self, page: *mut u8) {
        memory::free_block(page, 0);
    }

    fn total_memory(&self) -> u64 {
        memory::total()
    }
}

pub type PiRoot = WithMount<WithMount<RamFileSystem<'static>>>;
pub type PiFiles = WithMemoryFiles<PiRoot, PiPages>;
/// On the tablet, root-level saves can fall back to memory when the card is
/// read-only; files below `/sd` use the card's filesystem policy.
static mut FILES: PiFiles = WithMemoryFiles::new(
    WithMount::new(WithMount::new(RamFileSystem::new(&[]), "sd"), "usb"),
    PiPages,
)
.keeping_saves(cfg!(feature = "tab"));
/// The Raspberry Pi, as the shared process rules see it.
pub use crate::target::Pi;

pub fn restart() -> ! {
    crate::native_card::request_restart();
    sched::notify(EVENT_OTHER);
    runtime::exit::<Pi>(0)
}

/// Sets the files that programs can read, including the programs themselves.
///
/// # Safety
/// Call once, before the first program starts.
pub unsafe fn mount(files: RamFileSystem<'static>) {
    (*addr_of_mut!(FILES)).inner_mut().inner.inner = files;
}

/// Shows the files of a memory card in `/sd`, where programs can also start.
///
/// # Safety
/// As for [`mount`].
pub unsafe fn mount_card(files: &'static mut dyn FileSystem) {
    (*addr_of_mut!(FILES)).inner_mut().inner.mount(files);
}

/// Removes the `/sd` mount after a raw flash may have changed the card.
///
/// # Safety
/// Interrupts must be disabled and the card lock held, so no filesystem user
/// can be in the middle of an operation.
pub unsafe fn unmount_card() {
    (*addr_of_mut!(FILES)).inner_mut().inner.unmount();
}

/// Shows `/usb` in the list of `/` while there is a stick.
///
/// # Safety
/// Call once, before the first program starts.
#[cfg(feature = "usb-thread")]
pub unsafe fn mount_usb(files: &'static mut dyn FileSystem) {
    (*addr_of_mut!(FILES)).inner_mut().mount(files);
}

pub fn is_usb_path(path: &str) -> bool {
    let path = path.strip_prefix('/').unwrap_or(path);
    let (first, _) = path.split_once('/').unwrap_or((path, ""));
    first.eq_ignore_ascii_case("usb")
}

impl Target for Pi {
    type Files = PiFiles;
    type Console = Console;
    fn log(text: &str) {
        let _ = core::fmt::Write::write_str(&mut Console, text);
    }

    fn table() -> *mut ProcessTable {
        addr_of_mut!(TABLE)
    }

    fn load(path: &str) -> Result<(Process, u64), i32> {
        // The programs of the image are in memory already.
        let program = Self::files(|files| files.inner().inner.inner.open(path).ok()).flatten();
        match program {
            Some(program) => loader::load_bytes::<Self>(program).map_err(LoadError::code),
            None => loader::load_path::<Self>(path),
        }
    }

    #[cfg(mantos_tab_disk_programs)]
    #[allow(unexpected_cfgs)]
    fn load_detailed(path: &str) -> Result<(Process, u64), DetailedLoadError> {
        let program = Self::files(|files| files.inner().inner.inner.open(path).ok()).flatten();
        match program {
            Some(program) => loader::load_bytes::<Self>(program).map_err(Into::into),
            None => loader::load_path_detailed::<Self>(path),
        }
    }

    fn load_memory(_path: &str, first: u64, length: usize) -> Result<(Process, u64), i32> {
        loader::load_chain::<Self>(first, length)
    }

    fn release_resources(id: u32) {
        screen::release(id);
        network::with_stack(|stack| stack.release_process(id));
        terminal_calls::release_process::<Self>(id);
    }

    fn total_memory() -> u64 {
        memory::total()
    }

    fn used_memory() -> u64 {
        memory::used_pages() * memory::PAGE as u64
    }

    fn clock_us() -> u64 {
        crate::clock::now_us()
    }

    fn network<R>(operation: impl FnOnce(&mut Stack) -> R) -> R {
        network::with_stack(operation)
    }

    fn terminals() -> *mut Terminals {
        addr_of_mut!(TERMINALS)
    }

    fn messages() -> *mut mantos_core::messages::Messages {
        addr_of_mut!(MESSAGES)
    }

    fn allocate_page() -> Option<u64> {
        memory::allocate_block(0).map(|page| page as u64)
    }

    fn page_pointer(page: u64) -> Option<*mut u8> {
        (page != 0).then_some(page as *mut u8)
    }
    fn free_page(page: u64) {
        memory::free_block(page as *mut u8, 0);
    }

    fn zero_page(page: u64) -> bool {
        memory::zero_page(page)
    }

    fn pause() {
        crate::interrupts::handle_pending();
    }

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        sched::hold();
        let result = operation(unsafe { &mut *addr_of_mut!(FILES) });
        sched::release();
        Some(result)
    }

    fn files_at<R>(path: &str, operation: impl FnOnce(&mut dyn FileSystem) -> R) -> Option<R> {
        #[cfg(not(feature = "usb-thread"))]
        let _ = path;
        #[cfg(feature = "usb-thread")]
        if is_usb_path(path) {
            let saved = interrupt_save();
            crate::interrupts::enable_interrupts();
            let result = crate::usb_files::with(operation);
            let _ = interrupt_save();
            interrupt_restore(saved);
            return result;
        }
        Self::files_with_interrupts(|files| operation(files))
    }

}

pub fn current_process() -> Option<usize> {
    <Pi as Threads>::current_process()
}

/// Whether a process was loaded from the named program. The process table owns
/// the name, so display routing does not need a second process registry.
pub fn is_named(id: u32, name: &[u8]) -> bool {
    let table = unsafe { &*core::ptr::addr_of!(TABLE) };
    table.find(id).is_some_and(|index| table.get(index).name() == name)
}

pub fn current_id() -> u32 {
    <Pi as Threads>::current_id()
}

/// Gives the running program one more page of stack, if the address is there.
pub(crate) fn grow_stack(address: u32) -> bool {
    memory::grow_stack(address)
}

pub fn account_tick(process: usize) {
    runtime::locked::<Pi, _>(|table| table.account_tick(process));
}

#[cfg(feature = "tab")]
fn battery() -> u64 {
    use crate::tab::i2c::{BitBang, PINS_BASE};
    use crate::tab::{usb_power, Mmio};

    const CACHE_MICROS: u32 = 3_000_000;
    static mut LAST: Option<(u32, u64, Option<u8>)> = None;

    let status = interrupt_save();
    let now = crate::platform::now();
    let cached = unsafe { *addr_of_mut!(LAST) };
    let result = match cached {
        Some((read, value, _)) if now.wrapping_sub(read) < CACHE_MICROS => value,
        _ => {
            // SAFETY: The pin controller's registers are mapped at their address.
            let pins = || unsafe { Mmio::new(PINS_BASE) };
            let mut gauge = BitBang::fuel_gauge(pins(), usb_power::delay);
            let mut power = BitBang::max77803(pins(), usb_power::delay);
            let battery = crate::tab::battery::read(&mut gauge, &mut power).ok();
            let value = battery.map_or(u64::MAX, |battery| {
                u64::from(battery.percent) | u64::from(battery.plugged) << 8
            });
            let charger = battery.and_then(|battery| battery.charger);
            if cached.map(|(_, value, charger)| (value, charger)) != Some((value, charger)) {
                let _ = match battery {
                    None => writeln!(Console, "Battery: no answer"),
                    Some(battery) => writeln!(
                        Console,
                        "Battery: {}%, {}, charger state {:?}",
                        battery.percent,
                        if battery.plugged { "cable" } else { "no cable" },
                        battery.charger
                    ),
                };
            }
            unsafe { *addr_of_mut!(LAST) = Some((now, value, charger)) };
            value
        }
    };
    interrupt_restore(status);
    result
}

/// The voltage in mV in bits 16 and up, below it the current into the battery
/// in mA as 16 bits with a sign, or -1. Fits into a 32-bit register.
#[cfg(feature = "tab")]
fn battery_flow() -> u64 {
    use crate::tab::i2c::{BitBang, PINS_BASE};
    use crate::tab::{usb_power, Mmio};

    // SAFETY: The pin controller's registers are mapped at their address.
    let pins = unsafe { Mmio::new(PINS_BASE) };
    let mut gauge = BitBang::fuel_gauge(pins, usb_power::delay);
    let status = interrupt_save();
    let flow = crate::tab::battery::flow(&mut gauge);
    interrupt_restore(status);
    flow.map_or(u64::MAX, |(current, voltage)| {
        u64::from(current as u16) | u64::from(voltage) << 16
    })
}

/// Writes the tablet kernel at `path` to the card. Returns 0 when written, -1 if
/// it is no tablet kernel, -3 if the card failed, -5 while the running card
/// kernel is still on trial, and -7 without prepared files.
#[cfg(feature = "tab")]
fn install_kernel(path: u64) -> u64 {
    use crate::tab::{reload, storage};

    // Confirmation must not promote a different image staged during this trial.
    if reload::is_trial() && reload::source() == reload::Source::CardTrial {
        return -5i64 as u64;
    }
    let mut name = [0; 512];
    let Some(name) = copy_path::<Pi>(path, &mut name) else {
        return u64::MAX;
    };
    // SAFETY: Interrupts are disabled on the one core, so nobody else is here.
    let stage = unsafe { reload::stage() };
    let Some(Some(length)) = Pi::files(|files| files.read(name, stage)) else {
        return u64::MAX;
    };
    if reload::check(&stage[..length], None).is_err() {
        return u64::MAX;
    }
    match storage::install_kernel(stage, length) {
        Ok(()) => 0,
        Err(storage::NotInstalled::NoFiles) => -7i64 as u64,
        Err(_) => -3i64 as u64,
    }
}

#[cfg(feature = "tab")]
fn rollback_kernel() -> u64 {
    use crate::tab::{reload, storage};

    // SAFETY: Interrupts are disabled on the one core, so nobody else is here.
    match storage::rollback_kernel(unsafe { reload::stage() }) {
        Ok(()) => 0,
        Err(storage::NotInstalled::NoPrevious) => -2i64 as u64,
        Err(storage::NotInstalled::Card) => -3i64 as u64,
        Err(storage::NotInstalled::NoFiles) => -7i64 as u64,
    }
}

#[cfg(feature = "tab")]
fn kernel_version(address: u64) -> u64 {
    extern "C" {
        fn mantos_tab_run_id() -> u32;
    }
    // SAFETY: This function in the linked entry object returns only its build ID.
    let run_id = unsafe { mantos_tab_run_id() };
    if Pi::copy_to_user(address, &run_id.to_le_bytes()) {
        0
    } else {
        u64::MAX
    }
}

/// Takes the image at `path` into the stage and ends MantOS, after which it
/// starts. Returns -1 if the file cannot be read, -2 if it has not the SHA-256
/// at `digest`, and -3 if it is no tablet kernel.
#[cfg(feature = "tab")]
fn reload_kernel(path: u64, digest: u64) -> u64 {
    use crate::tab::reload::{self, Rejected};

    let mut name = [0; 512];
    let Some(name) = copy_path::<Pi>(path, &mut name) else {
        return u64::MAX;
    };
    let mut expected = [0; 32];
    if digest != 0 && !Pi::copy_from_user(digest, &mut expected) {
        return u64::MAX;
    }
    // SAFETY: Interrupts are disabled on the one core, so nobody else is here.
    let stage = unsafe { reload::stage() };
    let Some(Some(length)) = Pi::files(|files| files.read(name, stage)) else {
        return u64::MAX;
    };
    match reload::check(&stage[..length], (digest != 0).then_some(&expected)) {
        Ok(kernel) => {
            reload::arm(kernel);
            restart()
        }
        Err(Rejected::Digest) => -2i64 as u64,
        Err(Rejected::Image(_)) => -3i64 as u64,
    }
}

/// Selects the display owned by the calling program. The ST7789 remains the
/// default, including for `status`, while `/bin/desktop` uses HDMI when enabled.
fn dispatch_screen(number: u64, first: u64, second: u64, third: u64) -> u64 {
    #[cfg(all(target_arch = "arm", feature = "hdmi"))]
    if crate::hdmi::graphics_ready() && is_named(current_id(), b"desktop") {
        if matches!(number, SYS_GFX_DRAW | SYS_GFX_IMAGE) {
            crate::hdmi::before_draw(current_id());
        }
        return mantos_core::screen::dispatch::<Pi, crate::hdmi::Display>(
            number, first, second, third,
        );
    }
    #[cfg(all(target_arch = "arm", feature = "hdmi"))]
    if number == SYS_GFX_MOUSE && !crate::hdmi::input_allowed(current_id()) {
        return 0;
    }
    mantos_core::screen::dispatch::<Pi, screen::Display>(number, first, second, third)
}

/// Streams one raw image. Interrupts run during file I/O, hashing, writing,
/// flushing and readback; only short card-lock transitions disable them.
#[cfg(feature = "tab")]
fn flash_sd(path: u64, confirmation: u64, output: u64) -> u64 {
    use crate::tab::storage;
    use mantos_core::sd_flash::FlashError;
    use mantos_core::sd_flash_abi::{SdFlashConfirmation, SdFlashReport};

    let mut name = [0; 512];
    let Some(name) = copy_path::<Pi>(path, &mut name) else {
        return FlashError::InvalidArgument.code() as u64;
    };
    let mut token = [0; 16];
    if confirmation == 0 || !Pi::copy_from_user(confirmation, &mut token) {
        return FlashError::InvalidArgument.code() as u64;
    }
    let Some(confirmation) = SdFlashConfirmation::from_bytes(&token) else {
        return FlashError::InvalidArgument.code() as u64;
    };
    if confirmation.reserved != 0 {
        return FlashError::InvalidArgument.code() as u64;
    }
    let mut report = SdFlashReport::empty();
    if output == 0 || !Pi::copy_to_user(output, report.as_bytes()) {
        return FlashError::InvalidArgument.code() as u64;
    }

    let saved = crate::interrupts::interrupt_save();
    // Keep the source stable while streaming; timer interrupts still run.
    crate::sched::hold();
    crate::interrupts::enable_interrupts();
    let result = storage::flash_image(name, confirmation, &mut report);
    let code = match result {
        Ok(()) => 0,
        Err(error) => error.code(),
    };
    let copied = Pi::copy_to_user(output, report.as_bytes());
    crate::sched::release();
    let _ = crate::interrupts::interrupt_save();
    crate::interrupts::interrupt_restore(saved);
    if !copied {
        return FlashError::InvalidArgument.code() as u64;
    }
    code as u64
}

/// Runs with interrupts disabled on the kernel stack of the process.
#[no_mangle]
extern "C" fn kernel_syscall(number: u32, first: u32, second: u32, third: u32) -> u32 {
    let (first, second, third) = (first.into(), second.into(), third.into());
    #[cfg(feature = "tab")]
    let started = crate::platform::now();
    let result = match number.into() {
        SYS_MEMORY_MAP => program_memory::map::<Pi>(first) as u64,
        SYS_MEMORY_UNMAP => program_memory::unmap::<Pi>(first, second) as u64,
        SYS_MEMORY_GUARD => program_memory::guard::<Pi>(first) as u64,
        SYS_RANDOM => crate::random::call(first, second, third),
        SYS_RESTART => restart(),
        #[cfg(feature = "tab")]
        SYS_KERNEL_RELOAD => reload_kernel(first, second),
        #[cfg(feature = "tab")]
        SYS_KERNEL_INSTALL => install_kernel(first),
        #[cfg(feature = "tab")]
        SYS_SD_FLASH => flash_sd(first, second, third),
        #[cfg(feature = "tab")]
        SYS_KERNEL_ROLLBACK => rollback_kernel(),
        #[cfg(feature = "tab")]
        SYS_KERNEL_VERSION => kernel_version(first),
        #[cfg(feature = "tab")]
        SYS_WIFI_SCAN => crate::tab::wifi_control::scan(),
        #[cfg(feature = "tab")]
        SYS_WIFI_NETWORKS => crate::tab::wifi_control::networks(first, second),
        #[cfg(feature = "tab")]
        SYS_WIFI_CONNECT => crate::tab::wifi_control::connect(first),
        #[cfg(feature = "tab")]
        SYS_WIFI_STATUS => crate::tab::wifi_control::status(first),
        SYS_BATTERY => {
            #[cfg(feature = "tab")]
            {
                if first == 1 { battery_flow() } else { battery() }
            }
            #[cfg(not(feature = "tab"))]
            {
                u64::MAX
            }
        }
        number => dispatch_screen(number, first, second, third),
    };
    #[cfg(feature = "tab")]
    if matches!(u64::from(number), SYS_GFX_DRAW | SYS_GFX_IMAGE) {
        screen::drawn(current_id(), started);
    }
    result as u32
}

/// Ends the whole program after a forbidden operation in one of its threads.
#[no_mangle]
pub(crate) extern "C" fn process_fault(kind: u32, instruction: u32) -> ! {
    let address = crate::interrupts::fault_address();
    let name = match kind {
        1 => "undefined instruction",
        3 => "forbidden jump",
        4 if program_memory::is_guard::<Pi>(address.into()) => {
            "thread stack overflow"
        }
        4 => "forbidden memory access",
        _ => "CPU exception",
    };
    let _ = writeln!(
        Console,
        "\nProcess {} stopped: {name} at {instruction:#x}, address {:#x}",
        current_id(),
        address,
    );
    sched::clear_hold();
    runtime::exit_with_reason::<Pi>(EXIT_FAULT, EndReason::Fault)
}
