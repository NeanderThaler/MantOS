use core::sync::atomic::{AtomicBool, Ordering};

use mantos_core::block::BlockDevice;
use mantos_core::fat32::Fat32;
use mantos_core::files::FileSystem;
use mantos_core::kernel_state as state;

use crate::drivers::{serial, tco, timer, vga};
use crate::process::Pc;
use crate::{fs, process};
use mantos_core::runtime;

/// In the boot word: `kernel reload` started this kernel.
pub const RELOADED_BIT: u16 = 0x4000;
/// The bits of the boot word which name the kernel set.
pub const SLOT_BITS: u16 = 0x3fff;

static mut BOOT_STATE: state::State = state::State::stable(0, 0, 1, 3);
/// This kernel is the update that is tried.
static TRIAL: AtomicBool = AtomicBool::new(false);
/// An update failed, and this is the kernel from before.
static RETURNED: AtomicBool = AtomicBool::new(false);
static CONFIRMED: AtomicBool = AtomicBool::new(false);
/// `kernel reload` started this kernel.
static RELOADED: AtomicBool = AtomicBool::new(false);
static mut SELECTED_SLOT: u8 = u8::MAX;

pub(crate) fn bios_slot() -> Option<u8> {
    if TRIAL.load(Ordering::Acquire) || RELOADED.load(Ordering::Acquire) {
        return None;
    }
    let slot = unsafe { SELECTED_SLOT };
    (slot < 7).then_some(slot)
}

pub fn report(text: &str) {
    serial::write_str(text);
    vga::write_str(text);
}

fn read_state() -> Option<state::State> {
    let mut files = fs::file_system()?;
    state::read_state(files.disk()?)
}

fn write_state(value: state::State) -> bool {
    let Some(mut files) = fs::file_system() else { return false };
    let Some(disk) = files.disk() else { return false };
    state::write_state(disk, value).is_ok() && disk.device_mut().flush().is_ok()
}

fn selected_slot(selected_set: u16) -> u8 {
    let slot = selected_set & SLOT_BITS;
    match slot {
        1 => 0,
        2 => 1,
        3..=6 => slot as u8,
        _ => u8::MAX,
    }
}

pub fn initialize_early(selected_set: u16) {
    TRIAL.store(selected_set & 0x8000 != 0, Ordering::Release);
    RELOADED.store(selected_set & RELOADED_BIT != 0, Ordering::Release);
    unsafe { SELECTED_SLOT = selected_slot(selected_set) };
}

/// Arms the watchdog for a trial, once device registers can be mapped. A
/// reloaded kernel finds it armed by the one before.
pub fn watch() {
    let trial = TRIAL.load(Ordering::Acquire);
    if !trial && !RELOADED.load(Ordering::Acquire) {
        if tco::has_reset() {
            report("boot: the watchdog reset the PC\n");
        }
        tco::stop();
    } else if trial && !tco::arm() {
        report("boot: no watchdog; a hanging kernel needs the reset button\n");
    }
}

pub fn initialize(selected_set: u16) {
    let current = read_state().unwrap_or(state::State::stable(0, 0, 1, 3));
    unsafe { BOOT_STATE = current };
    let returned = selected_set & 0x8000 == 0 && current.trial != state::STATE_STABLE && !on_ram_disk();
    RETURNED.store(returned, Ordering::Release);
    if returned {
        report("boot: previous update failed; current kernel started\n");
    }
}

/// Nothing on this disk outlives a restart.
fn on_ram_disk() -> bool {
    fs::file_system()
        .and_then(|mut files| files.disk().map(|disk| matches!(disk.device(), fs::PcDisk::Ram(_))))
        .unwrap_or(false)
}

fn set_path<'a>(output: &'a mut [u8; 40], folder: &str) -> &'a str {
    let prefix = b"/MantOS/kernel/";
    let name = b"/set.yml";
    if prefix.len() + folder.len() + name.len() >= output.len() {
        return "";
    }
    output[..prefix.len()].copy_from_slice(prefix);
    let mut at = prefix.len();
    output[at..at + folder.len()].copy_from_slice(folder.as_bytes());
    at += folder.len();
    output[at..at + name.len()].copy_from_slice(name);
    at += name.len();
    output[at] = 0;
    core::str::from_utf8(&output[..at]).unwrap_or("")
}

fn filesystem_usable(current: state::State) -> bool {
    let selected = unsafe { SELECTED_SLOT };
    let slot = if selected == current.candidate { current.candidate } else { current.active };
    let folder = state::FOLDERS[slot as usize];
    let mut path = [0u8; 40];
    let path = set_path(&mut path, folder);
    let mut bytes = [0u8; 512];
    fs::file_system().and_then(|mut files| files.read(path, &mut bytes)).is_some()
}

fn any_program_running() -> bool {
    let mut last = 0;
    while let Some((id, process_state)) = process::next_after(last) {
        last = id;
        if process_state != process::ProcessState::Exited {
            return true;
        }
    }
    false
}

/// Starts a quiet program for a second. That needs the disk, memory, the scheduler,
/// system calls and the clock.
fn programs_work() -> bool {
    let Ok(id) = runtime::start::<Pc>("/bin/load", &["1", "1"]) else {
        // A disk may lack this program.
        return any_program_running();
    };
    for _ in 0..100 {
        if !runtime::is_running::<Pc>(id) {
            return runtime::wait::<Pc>(id) == Ok(0);
        }
        crate::sched::wait_event_kind(10, 0);
    }
    let _ = runtime::kill::<Pc>(id);
    false
}

extern "C" fn confirm_thread() {
    crate::sched::wait_event_kind(500, 0);
    if RELOADED.load(Ordering::Acquire) {
        CONFIRMED.store(true, Ordering::Release);
        tco::stop();
        report("boot: reloaded kernel confirmed\n");
        return;
    }
    let current = unsafe { BOOT_STATE };
    if !TRIAL.load(Ordering::Acquire) {
        if state::rollback(current).is_some_and(write_state) {
            report("boot: previous kernel confirmed after update failure\n");
        }
        return;
    }
    if !filesystem_usable(current) || !programs_work() {
        // The record still says that the trial runs, so the next start uses the old kernel.
        report("boot: update did not confirm; restarting previous kernel\n");
        process::restart();
    }
    CONFIRMED.store(true, Ordering::Release);
    tco::stop();
    report(if state::commit(current).is_some_and(write_state) {
        "boot: update confirmed; current and fallback rotated\n"
    } else {
        "boot: update works but cannot be recorded; the next start uses the previous kernel\n"
    });
}

pub fn spawn_confirmation() {
    if TRIAL.load(Ordering::Acquire)
        || RETURNED.load(Ordering::Acquire)
        || RELOADED.load(Ordering::Acquire)
    {
        crate::sched::spawn(confirm_thread);
    }
}

static mut INSTALL_BUFFER: [u8; 65536] = [0; 65536];

fn append_bytes(output: &mut [u8], at: &mut usize, bytes: &[u8]) -> bool {
    if *at + bytes.len() > output.len() {
        return false;
    }
    output[*at..*at + bytes.len()].copy_from_slice(bytes);
    *at += bytes.len();
    true
}

fn append_decimal(output: &mut [u8], at: &mut usize, mut value: u32) -> bool {
    let mut digits = [0u8; 10];
    let mut count = 0;
    loop {
        digits[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while count != 0 {
        count -= 1;
        if !append_bytes(output, at, &digits[count..count + 1]) {
            return false;
        }
    }
    true
}

pub(crate) fn make_manifest<'a>(output: &'a mut [u8], size: u32, digest: &[u8; 32]) -> Option<&'a str> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut at = 0;
    if !append_bytes(output, &mut at, b"version: installed\nkernel: kernel.sys\nsize: ") ||
        !append_decimal(output, &mut at, size) ||
        !append_bytes(output, &mut at, b"\nsha256: ") {
        return None;
    }
    for byte in digest {
        if !append_bytes(output, &mut at, &[HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]) {
            return None;
        }
    }
    if !append_bytes(output, &mut at, b"\n") {
        return None;
    }
    core::str::from_utf8(&output[..at]).ok()
}

fn slot_directory(folder: u8) -> Option<&'static str> {
    state::FOLDERS.get(folder as usize).copied()
}

pub(crate) fn full_slot_path<'a>(folder: u8, name: &str, output: &'a mut [u8; 40]) -> Option<&'a str> {
    let folder = slot_directory(folder)?;
    let prefix = b"/MantOS/kernel/";
    if prefix.len() + folder.len() + name.len() + 1 >= output.len() {
        return None;
    }
    output[..prefix.len()].copy_from_slice(prefix);
    let mut at = prefix.len();
    output[at..at + folder.len()].copy_from_slice(folder.as_bytes());
    at += folder.len();
    output[at] = b'/';
    at += 1;
    output[at..at + name.len()].copy_from_slice(name.as_bytes());
    at += name.len();
    output[at] = 0;
    core::str::from_utf8(&output[..at]).ok()
}

fn remove_if_present(disk: &mut Fat32<fs::PcDisk>, path: &str) -> bool {
    !disk.file_exists(path) || disk.delete_file(path).is_ok()
}

/// Copies a kernel into a free slot, to be tried at the next start. Returns 0, -1 for a
/// file that is no kernel, -3 for a write error, -4 for a read error, -5 while an
/// update waits or is tried, and -6 if the disk is only in memory.
pub fn install(source: &str) -> i64 {
    if source.is_empty() || source.eq_ignore_ascii_case("/MantOS/kernel/next/kernel.sys") ||
        source.eq_ignore_ascii_case("/MantOS/kernel/next/set.yml") {
        return -1;
    }
    if on_ram_disk() {
        return -6;
    }
    let Some(mut files) = fs::file_system() else { return -4 };
    let Some(disk) = files.disk() else { return -4 };
    let size = disk.file_size(source).ok().and_then(|size| u32::try_from(size).ok());
    let Some(size) = size else { return -4 };
    if size < 8 || size > 40 * 1024 * 1024 {
        return -1;
    }
    let mut end = [0u8; 8];
    if disk.read_file_range(source, u64::from(size - 8), &mut end) != Ok(8) ||
        &end != b"MNTOSEND" {
        return -1;
    }
    let current = match state::read_state(disk) {
        Some(current) => current,
        None if !disk.file_exists(state::PATH) => {
            let initial = state::State::stable(0, 0, 1, 3);
            if disk.write_file(state::PATH, &initial.encode()).is_err() || disk.device_mut().flush().is_err() {
                return -3;
            }
            initial
        }
        None => return -3,
    };
    if current.trial != state::STATE_STABLE {
        return -5;
    }
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(INSTALL_BUFFER) };
    let mut hash = mantos_core::sha256::Sha256::new();
    let mut offset = 0u64;
    while offset < u64::from(size) {
        let count = match disk.read_file_range(source, offset, buffer) {
            Ok(count) if count != 0 => count,
            _ => return -4,
        };
        hash.update(&buffer[..count]);
        offset += count as u64;
    }
    let digest = hash.finish();
    if !remove_if_present(disk, "/MantOS/kernel/next/kernel.sys") ||
        !remove_if_present(disk, "/MantOS/kernel/next/set.yml") {
        return -3;
    }
    if !disk.directory_exists("/MantOS/kernel/next") && disk.create_directory("/MantOS/kernel/next").is_err() {
        return -3;
    }
    if disk.copy_file(source, "/MantOS/kernel/next/kernel.sys").is_err() {
        return -3;
    }
    let mut manifest = [0u8; 256];
    let Some(manifest) = make_manifest(&mut manifest, size, &digest) else { return -1 };
    if disk.write_file("/MantOS/kernel/next/set.yml", manifest.as_bytes()).is_err() {
        return -3;
    }
    let mut candidate = None;
    for slot in 3..=6 {
        if slot == current.active || slot == current.fallback {
            continue;
        }
        if slot_directory(slot).is_some() {
            candidate = Some(slot);
            break;
        }
    }
    let Some(candidate) = candidate else { return -3 };
    for name in ["kernel.sys", "set.yml"] {
        let mut path = [0u8; 40];
        let Some(path) = full_slot_path(candidate, name, &mut path) else { return -3 };
        if !remove_if_present(disk, path) {
            return -3;
        }
    }
    if state::copy_slot(disk, 2, candidate).is_err() {
        return -3;
    }
    let Some(staged) = state::stage(current, candidate) else { return -3 };
    if state::write_state(disk, staged).is_err() || disk.device_mut().flush().is_err() {
        return -3;
    }
    0
}

pub fn fault_reset() {
    let trial = TRIAL.load(Ordering::Acquire);
    if CONFIRMED.load(Ordering::Acquire) || !(trial || RELOADED.load(Ordering::Acquire)) {
        return;
    }
    report(if trial {
        "boot: kernel fault before update confirmation; next boot rolls back\n"
    } else {
        "boot: fault in the reloaded kernel; the installed one starts next\n"
    });
    report("boot: resetting PC\n");
    timer::delay_milliseconds(2000);
    process::restart_without_flush();
}
