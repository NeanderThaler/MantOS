//! Programs on the Pi: their threads and memory for the shared process rules,
//! and the system calls that need a driver of this target.

use core::fmt::Write;
use core::ptr::addr_of_mut;
#[cfg(not(feature = "tab"))]
use core::sync::atomic::{AtomicBool, Ordering};

use mantos_core::files::{FileSystem, RamFileSystem};
use mantos_core::graphics;
use mantos_core::memory_files::{PageAllocator, WithMemoryFiles};
use mantos_core::net::stack::Stack;
use mantos_core::process::{EndReason, Process, ProcessTable, EXIT_FAULT};
use mantos_core::extra_memory::NOT_USER;
use mantos_core::mounted::WithMount;
use mantos_core::runtime::{self, Target, ERROR_INVALID, ERROR_NOT_FOUND, ERROR_NO_MEMORY};
use mantos_core::sched::{State, EVENT_OTHER};
use mantos_core::syscall::*;
use mantos_core::terminal::Terminals;
use mantos_core::terminal_calls;

use crate::console::Console;
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::{memory, network, sched, screen};

static mut TABLE: ProcessTable = ProcessTable::new();
#[cfg(not(feature = "tab"))]
static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);
#[cfg(not(feature = "tab"))]
static RELOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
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
/// The tablet has no disk to write to, so saved files stay in memory.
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

#[cfg(not(feature = "tab"))]
pub fn reload_requested() -> bool {
    RELOAD_REQUESTED.load(Ordering::Acquire)
}

#[cfg(feature = "tab")]
pub fn reload_requested() -> bool {
    false
}

#[cfg(not(feature = "tab"))]
fn request_reload() {
    // The other system threads use this flag to stop feeding the watchdog too.
    // Keep the existing deadline rather than extending it during the handoff.
    RELOAD_REQUESTED.store(true, Ordering::Release);
    sched::notify(EVENT_OTHER);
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
    const STACK_SIZE: usize = sched::STACK_SIZE;

    fn interrupt_save() -> usize {
        interrupt_save() as usize
    }

    fn interrupt_restore(saved: usize) {
        interrupt_restore(saved as u32);
    }

    fn log(text: &str) {
        let _ = core::fmt::Write::write_str(&mut Console, text);
    }

    fn enable_interrupts() {
        crate::interrupts::enable_interrupts();
    }

    fn current_thread() -> usize {
        sched::current_slot()
    }

    fn current_process() -> Option<usize> {
        sched::current_program()
    }

    fn current_thread_process() -> usize {
        sched::current_process().unwrap_or(0)
    }

    fn current_thread_number() -> u32 {
        sched::current_id()
    }

    fn current_id() -> u32 {
        sched::current_program_id().unwrap_or_else(sched::current_id)
    }

    fn process_state(process: usize) -> State {
        sched::process_state(process)
    }

    fn yield_now() {
        sched::yield_now();
    }

    fn hold() {
        sched::hold();
    }

    fn release() {
        sched::release();
    }

    fn clear_hold() {
        sched::clear_hold();
    }

    fn block_current() {
        sched::block_current();
    }

    fn wake(thread: usize) {
        sched::wake(thread);
    }

    fn wait_event(ticks: u32) -> bool {
        sched::wait_event(ticks)
    }

    fn wait_event_kind(ticks: u32, mask: u32) -> bool {
        sched::wait_event_kind(ticks, mask)
    }

    fn notify(kind: u32) {
        sched::notify(kind);
    }

    fn return_event(mask: u32) {
        sched::return_event(mask);
    }

    fn start_thread(process: usize, id: u32, memory: &Process, entry: u64) -> bool {
        sched::spawn_user(
            process,
            id,
            entry as usize,
            if memory.stack_top == 0 { memory::STACK_END as usize } else { memory.stack_top as usize },
            memory.page_directory as usize,
            0,
            0,
        )
    }

    fn start_additional_thread(
        thread: usize,
        id: u32,
        memory: &Process,
        start: runtime::ThreadStart,
    ) -> bool {
        let (program, program_id) = runtime::locked::<Self, _>(|table| {
            let program = table.program_index(thread);
            (program, table.get(program).id)
        });
        sched::spawn_user_at(
            thread,
            program,
            program_id,
            id,
            start.entry,
            start.stack_top,
            memory.page_directory as usize,
            start.argument,
            start.thread_pointer,
        )
    }

    fn stop_thread(process: usize) {
        sched::kill_user(process);
    }

    fn release_thread(process: usize) -> usize {
        sched::reap_user(process)
    }

    fn exit_thread() -> ! {
        sched::exit_current()
    }

    fn table() -> *mut ProcessTable {
        addr_of_mut!(TABLE)
    }

    fn load(path: &str) -> Result<(Process, u64), i32> {
        // The programs of the image are in memory already.
        let program = Self::files(|files| files.inner().inner.inner.open(path).ok()).flatten();
        let loaded = match program {
            Some(program) => memory::load(program),
            None => Self::files_with_interrupts(|files| memory::program_length(files, path))
                .unwrap_or(Err(memory::LoadError::NotFound))
                .and_then(|length| {
                    memory::load_reader(
                        |offset, output| {
                            let read = |files: &mut PiFiles| files.read_range(path, offset, output);
                            Self::files_with_interrupts(read).flatten()
                        },
                        length,
                    )
                }),
        };
        loaded.map_err(|error| match error {
            memory::LoadError::Invalid => ERROR_INVALID,
            memory::LoadError::NotFound => ERROR_NOT_FOUND,
            memory::LoadError::NoMemory => ERROR_NO_MEMORY,
        })
    }

    fn load_memory(path: &str, first: u64, length: usize) -> Result<(Process, u64), i32> {
        let _ = path;
        if length == 0 || length as u64 > memory::IMAGE_LIMIT { return Err(ERROR_INVALID); }
        memory::load_reader(|offset, output| {
            let mut page = first;
            for _ in 0..offset / 4080 {
                if page == 0 { return None; }
                page = unsafe { *(page as *const u64) };
            }
            let mut within = (offset % 4080) as usize;
            let count = output.len().min(length.saturating_sub(offset as usize));
            let mut copied = 0;
            while copied < count {
                if within == 4080 {
                    if page == 0 { return None; }
                    page = unsafe { *(page as *const u64) };
                    within = 0;
                }
                if page == 0 { return None; }
                let amount = (count - copied).min(4080 - within);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (page as *const u8).add(16 + within),
                        output.as_mut_ptr().add(copied),
                        amount,
                    );
                }
                copied += amount;
                within += amount;
            }
            Some(copied)
        }, length as u64)
        .map_err(|error| match error {
            memory::LoadError::Invalid => ERROR_INVALID,
            memory::LoadError::NotFound => ERROR_NOT_FOUND,
            memory::LoadError::NoMemory => ERROR_NO_MEMORY,
        })
    }

    fn map_context(process: &mut Process, pages: u32) -> bool {
        memory::map_context(process, pages)
    }

    fn context_pointer(process: &Process, address: u64) -> Option<*mut u8> {
        memory::context_pointer(process as *const Process as *mut Process, address)
    }

    fn free_memory(process: &Process) {
        memory::release(process);
    }

    fn release_resources(id: u32) {
        screen::release(id);
        network::with_stack(|stack| stack.release_process(id));
        terminal_calls::release_process::<Self>(id);
    }

    fn allocate_block(order: usize) -> Option<*mut u8> {
        memory::allocate_block(order)
    }

    fn free_block(block: *mut u8, order: usize) {
        memory::free_block(block, order);
    }

    fn total_memory() -> u64 {
        memory::total()
    }

    fn used_memory() -> u64 {
        memory::used_pages() * memory::PAGE as u64
    }

    fn cpu_stats() -> (u64, u64) {
        sched::cpu_stats()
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

    fn shared_range(id: u32, pages: usize) -> Option<u64> {
        record(id).and_then(|process| memory::shared_range(process, pages))
    }

    fn map_shared_page(id: u32, address: u64, page: *mut u8, writable: bool) -> bool {
        record(id).is_some_and(|process| memory::map_shared(process, address, page, writable))
    }

    fn unmap_shared_page(id: u32, address: u64) -> bool {
        record(id).is_some_and(|process| memory::unmap_shared(process, id, address))
    }

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        sched::hold();
        let result = operation(unsafe { &mut *addr_of_mut!(FILES) });
        sched::release();
        Some(result)
    }

    fn files_at<R>(path: &str, operation: impl FnOnce(&mut dyn FileSystem) -> R) -> Option<R> {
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

    fn user_memory(address: u64, length: usize, write: bool) -> Option<*mut [u8]> {
        if length == 0 {
            return Some(&mut []);
        }
        memory::allows(current_record()?, address, length, write)
            .then(|| core::ptr::slice_from_raw_parts_mut(address as *mut u8, length))
    }
}

pub fn current_process() -> Option<usize> {
    <Pi as Target>::current_process()
}

pub fn current_id() -> u32 {
    <Pi as Target>::current_id()
}

/// The record of the running program, which stays at its place.
fn current_record() -> Option<*mut Process> {
    let index = current_process()?;
    Some(runtime::locked::<Pi, _>(|table| table.record(index)))
}

fn record(id: u32) -> Option<*mut Process> {
    runtime::locked::<Pi, _>(|table| table.find(id).map(|index| table.record(index)))
}

/// Gives the running program one more page of stack, if the address is there.
pub(crate) fn grow_stack(address: u32) -> bool {
    current_record().is_some_and(|process| memory::grow_stack(process, address))
}

pub fn account_tick(process: usize) {
    runtime::locked::<Pi, _>(|table| table.account_tick(process));
}

fn graphics_info(address: u64) -> u64 {
    screen::acquire(current_id()).map_or(0, |canvas| graphics::info::<Pi>(canvas, address))
}

fn graphics_draw(address: u64, count: u64) -> u64 {
    screen::canvas_of(current_id())
        .map_or(0, |canvas| graphics::draw::<Pi>(canvas, address, count))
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

/// Gives the next mouse event to the program that owns the screen.
fn read_mouse(address: u64) -> u64 {
    if screen::canvas_of(current_id()).is_none() {
        return 0;
    }
    let Some(mut output) = Pi::user_buffer(address, 10, true) else {
        return 0;
    };
    let Some(event) = crate::input::read_mouse() else {
        return 0;
    };
    let mut bytes = [0; 10];
    bytes[..2].copy_from_slice(&event.dx.to_le_bytes());
    bytes[2..4].copy_from_slice(&event.dy.to_le_bytes());
    bytes[4..8].copy_from_slice(&[event.left, event.right, event.middle, event.overflow].map(u8::from));
    bytes[8..].copy_from_slice(&event.wheel.to_le_bytes());
    unsafe { (*output).copy_from_slice(&bytes) };
    1
}

/// Writes the tablet kernel at `path` to the card. Returns 1 when written, -1 if
/// it is no tablet kernel, -3 if the card failed, and -7 without prepared files.
#[cfg(feature = "tab")]
fn install_kernel(path: u64) -> u64 {
    use crate::tab::{reload, storage};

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
        Ok(()) => 1,
        Err(storage::NotInstalled::Card) => -3i64 as u64,
        Err(storage::NotInstalled::NoFiles) => -7i64 as u64,
    }
}

/// Takes a raw Pi kernel into the stage and requests a handoff without reset.
#[cfg(not(feature = "tab"))]
fn reload_kernel(path: u64, digest: u64) -> u64 {
    if RELOAD_IN_PROGRESS.swap(true, Ordering::AcqRel) {
        return -3i64 as u64;
    }
    let result = reload_kernel_inner(path, digest);
    RELOAD_IN_PROGRESS.store(false, Ordering::Release);
    result
}

#[cfg(not(feature = "tab"))]
fn reload_kernel_inner(path: u64, digest: u64) -> u64 {
    use crate::reload::{self, Refused};

    let mut name = [0; 512];
    let Some(name) = copy_path::<Pi>(path, &mut name) else {
        return u64::MAX;
    };
    let mut expected = [0; 32];
    if digest != 0 && !Pi::copy_from_user(digest, &mut expected) {
        return u64::MAX;
    }
    // SAFETY: The reserved stage is owned by this request until it is armed.
    let stage = unsafe { reload::stage() };
    let result = Pi::files_at(name, |files| {
        if files
            .file_size(name)
            .is_some_and(|size| size > reload::CAPACITY as u64)
        {
            return Ok(Err(reload::Rejected::Image(Refused::TooLarge)));
        }
        let Some(length) = files.read(name, stage) else {
            return Err(());
        };
        Ok(reload::check(&stage[..length], (digest != 0).then_some(&expected)))
    });
    match result {
        Some(Ok(Ok(kernel))) => {
            reload::arm(kernel);
            request_reload();
            runtime::exit::<Pi>(0)
        }
        Some(Ok(Err(reload::Rejected::Digest))) => -2i64 as u64,
        Some(Ok(Err(reload::Rejected::Image(_)))) => -3i64 as u64,
        _ => u64::MAX,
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

/// Runs with interrupts disabled on the kernel stack of the process.
#[no_mangle]
extern "C" fn kernel_syscall(number: u32, first: u32, second: u32, third: u32) -> u32 {
    let (first, second, third) = (first.into(), second.into(), third.into());
    #[cfg(feature = "tab")]
    let started = crate::platform::now();
    let result = match number.into() {
        SYS_MEMORY_MAP => {
            current_record().map_or(NOT_USER, |process| memory::map(process, first)) as u64
        }
        SYS_MEMORY_UNMAP => current_record()
            .map_or(NOT_USER, |process| memory::unmap(process, first, second)) as u64,
        SYS_GFX_INFO => graphics_info(first),
        SYS_GFX_DRAW => graphics_draw(first, second),
        SYS_GFX_PRESENT => {
            screen::canvas_of(current_id()).map_or(0, |canvas| screen::present(canvas).into())
        }
        SYS_GFX_MOUSE => read_mouse(first),
        SYS_RANDOM => crate::random::call(first, second, third),
        SYS_RESTART => restart(),
        SYS_KERNEL_RELOAD => reload_kernel(first, second),
        #[cfg(feature = "tab")]
        SYS_KERNEL_INSTALL => install_kernel(first),
        #[cfg(feature = "tab")]
        SYS_GFX_IMAGE => screen::canvas_of(current_id())
            .map_or(0, |canvas| graphics::image::<Pi>(canvas, first, second, third)),
        #[cfg(feature = "tab")]
        SYS_GFX_MODE if first == GFX_MODE_SCALE => screen::canvas_of(current_id())
            .map_or(1, |canvas| canvas.scale().into()),
        #[cfg(feature = "tab")]
        SYS_GFX_MODE => screen::set_mode(current_id(), first, second).into(),
        #[cfg(feature = "tab")]
        SYS_GFX_CURSOR => screen::move_cursor(
            current_id(),
            first as i32,
            second as i32,
            third as u32,
        )
        .into(),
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
        number => dispatch::<Pi>(number, first, second, third),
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
    let name = match kind {
        1 => "undefined instruction",
        3 => "forbidden jump",
        4 => "forbidden memory access",
        _ => "CPU exception",
    };
    let _ = writeln!(
        Console,
        "\nProcess {} stopped: {name} at {instruction:#x}, address {:#x}",
        current_id(),
        crate::interrupts::fault_address(),
    );
    sched::clear_hold();
    runtime::exit_with_reason::<Pi>(EXIT_FAULT, EndReason::Fault)
}

#[cfg(test)]
mod tests {
    use super::is_usb_path;

    #[test]
    fn usb_paths_use_the_usb_filesystem() {
        assert!(is_usb_path("/usb/kernel.img"));
        assert!(is_usb_path("USB/kernel.img"));
        assert!(is_usb_path("usb"));
        assert!(!is_usb_path("/tmp/kernel.img"));
        assert!(!is_usb_path("/usbc/kernel.img"));
        assert!(!is_usb_path("/"));
    }
}
