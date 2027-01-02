//! The microSD card: its files in `/sd`, where programs can also start, and a
//! copy of the kernel log in `mantos/log.txt` on it.
//!
//! FAT32 files can be read and written normally. Raw sector writes remain
//! restricted to the prepared log and kernel files; the internal eMMC is not
//! touched. A card which is missing, unreadable or removed leaves MantOS
//! running without `/sd`.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering::SeqCst};

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::files::{FileError, FileSystem};
#[cfg(mantos_tab_disk_programs)]
use mantos_core::read_only::ReadOnly;
use mantos_core::log_file::{self, LogError, LogFile, LogOnly, Runs};
use mantos_core::runtime::{self, Target};
use mantos_core::sd_flash::{self, Authorization, CardIdentity, FlashError, ImageSource};
use mantos_core::sd_flash_abi::{SdFlashConfirmation, SdFlashReport};
use mantos_core::volume::{self, Volume, VolumeInfo};

use super::card_files::{self, CardFiles};
#[cfg(mantos_tab_disk_programs)]
use super::disk_programs::{self, ProgramError};
use super::i2c::{self, BitBang};
use super::kernel_store;
use super::sdmmc::{self, SdCard};
use super::wifi_files;
#[cfg(not(mantos_tab_disk_programs))]
use super::sdmmc::WritableSdCard;
use super::{mct, Mmio};
#[cfg(not(mantos_tab_disk_programs))]
use super::ram_console;
#[cfg(not(mantos_tab_disk_programs))]
use super::reload;
use crate::console::Console;
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::platform;
#[cfg(not(mantos_tab_disk_programs))]
use crate::platform::window_address;
use crate::process::Pi;
#[cfg(not(mantos_tab_disk_programs))]
use crate::process;

const LOG_PATH: &str = "mantos/log.txt";
const PROGRAM: &str = "/sd/mantos/bin/hello";
#[cfg(mantos_tab_disk_programs)]
const FALLBACK_PROGRAM: &str = "/sd/mantos/fallback/hello";
/// Sectors of the log written in one call of [`flush_log`] at most.
#[cfg(not(mantos_tab_disk_programs))]
const FLUSH_SECTORS: u32 = 64;
/// Failed transfers which are reported.
const REPORTS: u32 = 10;
/// Fixed streaming buffer; the complete image never needs to be in RAM.
const FLASH_BUFFER_SECTORS: usize = 64;
static mut FLASH_BUFFER: [u8; FLASH_BUFFER_SECTORS * SECTOR_SIZE] =
    [0; FLASH_BUFFER_SECTORS * SECTOR_SIZE];

macro_rules! say {
    ($($text:tt)*) => {
        let _ = writeln!(Console, $($text)*);
    };
}

/// Microseconds of the system timer.
fn micros() -> u32 {
    // SAFETY: The timer's registers are mapped at their physical address.
    mct::Mct::new(unsafe { Mmio::new(mct::BASE) }).micros() as u32
}

fn delay(duration: u32) {
    let start = micros();
    while micros().wrapping_sub(start) < duration {}
}

fn feed_watchdog() {
    // SAFETY: Nothing else uses the watchdog meanwhile.
    unsafe { platform::feed_watchdog() };
}

type Slot = SdCard<Mmio, fn() -> u32>;

/// The card, which reports the transfers that fail and tries each read twice.
#[cfg(not(mantos_tab_disk_programs))]
struct Reported {
    card: WritableSdCard<Mmio, fn() -> u32>,
    reports: u32,
}

/// The disposable disk-program fixture never gives up the card's read-only
/// guarantee.
#[cfg(mantos_tab_disk_programs)]
struct Reported {
    card: SdCard<Mmio, fn() -> u32>,
    reports: u32,
}

impl Reported {
    fn card_identity(&self) -> CardIdentity {
        let cid = self.card.card().identity().cid;
        CardIdentity {
            serial: cid[1].wrapping_shl(8) | (cid[0] >> 24),
            sectors: self.card.sector_count(),
        }
    }

    fn report(&mut self) {
        #[cfg(not(mantos_tab_disk_programs))]
        let failure = self.card.card().failure();
        #[cfg(mantos_tab_disk_programs)]
        let failure = self.card.failure();
        if let Some(failure) = failure {
            if self.reports < REPORTS {
                self.reports += 1;
                let [rintsts, status, tcbcnt, tbbcnt] = failure.state;
                say!(
                    "Card: CMD{} of sector {} failed ({}): {:?}, RINTSTS={rintsts:#x} \
                     STATUS={status:#x} TCBCNT={tcbcnt} TBBCNT={tbbcnt}",
                    failure.command,
                    failure.lba,
                    failure.count,
                    failure.error
                );
            }
        }
    }
}

struct FileSource<'a> {
    path: &'a str,
    length: u64,
    on_target_card: bool,
}

impl ImageSource for FileSource<'_> {
    fn len(&self) -> u64 {
        self.length
    }

    fn read(&mut self, offset: u64, output: &mut [u8]) -> Result<usize, FlashError> {
        if self.on_target_card {
            return Err(FlashError::SourceOverlap);
        }
        let read = Pi::files(|files| files.read_range_result(self.path, offset, output))
            .and_then(|result| result.ok())
            .ok_or(FlashError::SourceRead)?;
        if read > output.len() {
            return Err(FlashError::SourceRead);
        }
        Ok(read)
    }
}

fn sd_relative(path: &str) -> Option<&str> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let (first, rest) = path.split_once('/').unwrap_or((path, ""));
    first.eq_ignore_ascii_case("sd").then_some(rest)
}

fn show_report(report: &SdFlashReport) {
    let _ = write!(Console, "SD flash: {} bytes, SHA-256 ", report.length);
    for &byte in &report.digest {
        let _ = write!(Console, "{byte:02x}");
    }
    let _ = writeln!(Console);
}

impl BlockDevice for Reported {
    fn sector_count(&self) -> u64 {
        self.card.sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        let mut result = self.card.read_sector(lba, buffer);
        if result.is_err() {
            self.report();
            result = self.card.read_sector(lba, buffer);
        }
        result
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        let mut result = self.card.read_sectors(lba, buffer);
        if result.is_err() {
            self.report();
            result = self.card.read_sectors(lba, buffer);
        }
        result
    }

    #[cfg(not(mantos_tab_disk_programs))]
    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        let result = self.card.write_sector(lba, buffer);
        if result.is_err() {
            self.report();
        }
        result
    }

    #[cfg(mantos_tab_disk_programs)]
    fn write_sector_data(&mut self, _: u64, _: &Sector) -> Result<(), BlockError> {
        Err(BlockError::WriteUnsupported)
    }
}

struct Storage {
    volume: Volume<LogOnly<Reported>>,
    log: Option<LogFile>,
    /// The sectors of the kernel files, if all of them were prepared.
    kernel: Option<[Runs; 5]>,
}

impl Storage {
    /// Filesystem updates can move file data and change the FAT. Refresh the
    /// prepared log and kernel mappings before any later raw write uses them.
    fn refresh_special_files(&mut self) {
        if self.log.is_none() && self.kernel.is_none() {
            return;
        }
        self.volume.device_mut().reset_writes();
        self.log = open_log(&mut self.volume);
        // SAFETY: The caller holds the card lock and no other thread can access
        // the static kernel-file table.
        self.kernel = unsafe { open_kernel_files(&mut self.volume) };
    }
}

static mut STORAGE: Option<Storage> = None;
/// Set while the card is in use, so that a crash inside does not use it again.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Runs `operation` on the mounted card, with interrupts disabled.
fn with<R>(operation: impl FnOnce(&mut Storage) -> R) -> Option<R> {
    let status = interrupt_save();
    let mut result = None;
    if !BUSY.swap(true, SeqCst) {
        // SAFETY: Interrupts are disabled and `BUSY` keeps a second use out.
        result = unsafe { (*addr_of_mut!(STORAGE)).as_mut() }.map(operation);
        BUSY.store(false, SeqCst);
    }
    interrupt_restore(status);
    result
}

/// Holds the card against normal users, but lets the flash engine run with
/// interrupts enabled. Only the short lock transitions disable them. A possible
/// write drops the old volume and unmounts `/sd`; pre-write rejections restore it.
fn with_flash<R>(
    operation: impl FnOnce(&mut Storage, &mut bool) -> Result<R, FlashError>,
) -> Result<R, FlashError> {
    let status = interrupt_save();
    let acquired = !BUSY.swap(true, SeqCst);
    let mut result = None;
    if acquired {
        // SAFETY: Interrupts are disabled and `BUSY` keeps a second use out.
        // Taking the storage also makes later `/sd` operations fail during flash.
        if let Some(mut storage) = unsafe { (*addr_of_mut!(STORAGE)).take() } {
            let mut write_attempted = false;
            crate::interrupts::enable_interrupts();
            let answer = operation(&mut storage, &mut write_attempted);
            let _ = interrupt_save();
            if write_attempted {
                // SAFETY: Interrupts are disabled and the card lock is held.
                // The old volume is dropped instead of being restored.
                unsafe { process::unmount_card() };
            } else {
                // SAFETY: No write was attempted, so the old mount is still valid.
                unsafe { *addr_of_mut!(STORAGE) = Some(storage) };
            }
            result = Some(answer);
        }
        BUSY.store(false, SeqCst);
    }
    interrupt_restore(status);
    match result {
        Some(result) => result,
        None if acquired => Err(FlashError::CardUnavailable),
        None => Err(FlashError::Busy),
    }
}

/// The card's files, as programs see them in `/sd`.
struct Files;

impl Files {
    fn change(&mut self, operation: impl FnOnce(&mut Storage) -> bool) -> bool {
        with(|storage| {
            let changed = operation(storage);
            storage.refresh_special_files();
            changed
        })
        .unwrap_or(false)
    }
}

impl FileSystem for Files {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        with(|storage| storage.volume.list(path, entry)).unwrap_or(false)
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        with(|storage| storage.volume.list_metadata_result(path, entry))
            .unwrap_or(Err(FileError::Io))
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        with(|storage| storage.volume.folder_read(path, cursor, entry))
            .unwrap_or(Err(FileError::Io))
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        with(|storage| storage.volume.read(path, output))?
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.read_range_result(path, offset, output).ok()
    }

    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        with(|storage| storage.volume.read_range_result(path, offset, output))
            .unwrap_or(Err(FileError::Io))
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        with(|storage| storage.volume.file_size_result(path)).unwrap_or(Err(FileError::Io))
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        with(|storage| storage.volume.file_time(path))?
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.change(|storage| storage.volume.write(path, input))
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        self.change(|storage| storage.volume.append(path, input))
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        self.change(|storage| storage.volume.write_at(path, offset, input))
    }

    fn set_time(&mut self, time: u64) {
        // Only the time for later writes: nothing on the card changes, so the log
        // and kernel files stay where they are. A write to any mount calls this.
        let _ = with(|storage| storage.volume.set_time(time));
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        with(|storage| storage.volume.identity(path))?
    }

    fn delete(&mut self, path: &str) -> bool {
        self.change(|storage| storage.volume.delete(path))
    }

    fn create_directory(&mut self, path: &str) -> bool {
        self.change(|storage| storage.volume.create_directory(path))
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        self.change(|storage| storage.volume.rename(from, to))
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        self.change(|storage| storage.volume.set_length(path, length))
    }

    #[cfg(not(mantos_tab_disk_programs))]
    fn is_file(&mut self, path: &str) -> bool {
        with(|storage| storage.volume.is_file(path)).unwrap_or(false)
    }

    #[cfg(mantos_tab_disk_programs)]
    fn is_file(&mut self, path: &str) -> bool {
        matches!(self.file_size_result(path), Ok(Some(_)))
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        with(|storage| storage.volume.is_directory_result(path)).unwrap_or(Err(FileError::Io))
    }
}

/// Reads the Wi-Fi chip's files from the card, see [`wifi_files`].
pub fn load_wifi_firmware(firmware: &mut [u8], nvram: &mut [u8]) -> Option<(usize, usize)> {
    if with(|_| ()).is_none() {
        say!("Wi-Fi: no card to read the firmware from");
        return None;
    }
    wifi_files::load(&mut Console, &mut Files, firmware, nvram, &mut feed_watchdog)
}

/// Switches the card's supply off and on again. Reports what the regulators were.
fn power_cycle(card: &mut Slot) {
    card.power_off();
    // SAFETY: The PMIC's pins are mapped, and no other thread runs yet.
    let mut pmic = BitBang::pmic(unsafe { Mmio::new(i2c::PINS_BASE) }, delay);
    let before = sdmmc::card_rails(&mut pmic);
    let off = sdmmc::disable_card_supply(&mut pmic);
    delay(100_000);
    let on = sdmmc::enable_card_rails(&mut pmic);
    delay(10_000);
    let after = sdmmc::card_rails(&mut pmic);
    say!("Card: regulators LDO13, LDO19 were {before:02x?}, now {after:02x?}");
    if let Err(error) = off.and(on) {
        say!("Card: the power chip did not answer: {error:?}");
    }
}

/// Powers the card up and identifies it.
fn identify() -> Option<Slot> {
    // SAFETY: The registers are mapped, and only this module uses the slot.
    let mut card = unsafe { SdCard::new(micros as fn() -> u32) };
    if !card.card_present() {
        say!("Card: none in the slot");
        return None;
    }
    for attempt in 1..=2 {
        power_cycle(&mut card);
        feed_watchdog();
        match card.init() {
            Ok(()) => return Some(card),
            Err(error) => {
                let [rintsts, status, ..] = card.controller_state();
                say!(
                    "Card: start {attempt} failed: {error:?}, RINTSTS={rintsts:#x} \
                     STATUS={status:#x}"
                );
            }
        }
    }
    None
}

fn describe(card: &Slot) {
    let identity = card.identity();
    let [w0, w1, w2, w3] = identity.cid;
    let text = |byte: u32| match byte as u8 {
        byte @ b' '..=b'~' => byte as char,
        _ => '?',
    };
    let date = w0 >> 8 & 0xfff;
    say!(
        "Card: maker {:#04x} {}{} \"{}{}{}{}{}\" rev {}.{} serial {:#010x} made {}/{}",
        w3 >> 24,
        text(w3 >> 16),
        text(w3 >> 8),
        text(w3),
        text(w2 >> 24),
        text(w2 >> 16),
        text(w2 >> 8),
        text(w2),
        w1 >> 28,
        w1 >> 24 & 0xf,
        w1 << 8 | w0 >> 24,
        date & 0xf,
        2000 + (date >> 4)
    );
    let sectors = card.sector_count();
    say!(
        "Card: {sectors} sectors ({} MiB), {}, OCR {:#010x}, {} kHz, 4 data lines",
        sectors >> 11,
        if identity.ocr & 1 << 30 != 0 {
            "SDHC/SDXC"
        } else {
            "SDSC"
        },
        identity.ocr,
        identity.clock_hz / 1000
    );
}

/// Prints the volumes and returns the first that MantOS can read.
fn find_volume(card: &mut Reported) -> Option<VolumeInfo> {
    let mut chosen = None;
    let scanned = volume::scan(card, &mut |info| {
        say!(
            "Card: partition table {:?}, volume {}: sector {}, {} sectors, type {:#04x}: {}",
            info.table,
            info.number,
            info.start,
            info.sectors,
            info.type_code,
            info.kind
        );
        if chosen.is_none() && info.kind.is_supported() {
            chosen = Some(*info);
        }
    });
    if let Err(error) = scanned {
        say!("Card: the partition table cannot be read: {error:?}");
        return None;
    }
    if chosen.is_none() {
        say!("Card: nothing that MantOS can read; nothing is written");
    }
    chosen
}

fn show_directory(volume: &mut Volume<LogOnly<Reported>>, path: &str) {
    const SHOWN: u32 = 24;
    let _ = write!(Console, "Card: /sd/{path}:");
    let mut count = 0;
    let found = volume.list(path, &mut |name, is_directory| {
        count += 1;
        if count <= SHOWN {
            let name = core::str::from_utf8(name).unwrap_or("?");
            let _ = write!(Console, " {name}{}", if is_directory { "/" } else { "" });
        }
    });
    match found {
        true if count > SHOWN => {
            say!(" ... ({count} entries)");
        }
        true => {
            say!(" ({count} entries)");
        }
        false => {
            say!(" not there");
        }
    }
    feed_watchdog();
}

fn open_log(volume: &mut Volume<LogOnly<Reported>>) -> Option<LogFile> {
    let result = log_file::find(volume, LOG_PATH).and_then(|runs| {
        let file = LogFile::open(volume.device_mut(), runs)?;
        say!(
            "Card: log /sd/{LOG_PATH}: {} bytes in {} pieces from sector {}",
            runs.sectors() * 512,
            runs.ranges().len(),
            runs.ranges()[0].0
        );
        Ok(file)
    });
    match result {
        Ok(file) => Some(file),
        Err(LogError::Volume(error)) if volume::not_found(&error) => {
            say!("Card: no file /sd/{LOG_PATH}, so no log on the card");
            None
        }
        Err(error) => {
            say!("Card: no log on the card: {error:?}");
            None
        }
    }
}

/// Finds the kernel files and allows writing their sectors.
///
/// # Safety
/// Call once, before the first thread runs.
unsafe fn open_kernel_files(volume: &mut Volume<LogOnly<Reported>>) -> Option<[Runs; 5]> {
    // Keep the table off the boot stack. The returned array is a copy, so a
    // later refresh cannot invalidate a reference held by `Storage`.
    static mut KERNEL_FILES: [Runs; 5] = [Runs::EMPTY; 5];
    // SAFETY: Only this one call uses the table until it returns a copy.
    let files = unsafe { &mut *addr_of_mut!(KERNEL_FILES) };
    for (runs, name) in files.iter_mut().zip(card_files::NAMES) {
        let mut path = [0; 32];
        let folder = b"mantos/kernel/";
        path[..folder.len()].copy_from_slice(folder);
        path[folder.len()..][..name.len()].copy_from_slice(name.as_bytes());
        let path = core::str::from_utf8(&path[..folder.len() + name.len()]).ok()?;
        match log_file::runs_of(volume, path) {
            Ok(found) => *runs = found,
            Err(LogError::Volume(error)) if volume::not_found(&error) => {
                say!("Card: no file /sd/{path}, so no kernel on the card");
                return None;
            }
            Err(error) => {
                say!("Card: /sd/{path} cannot be used: {error:?}");
                return None;
            }
        }
    }
    for runs in files.iter() {
        if !volume.device_mut().allow_also(runs) {
            say!("Card: the kernel files are in too many pieces");
            return None;
        }
    }
    say!("Card: kernel files found in /sd/mantos/kernel");
    Some(*files)
}

/// Why a kernel operation on the card failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotInstalled {
    /// There is no card, or the files were not prepared.
    NoFiles,
    /// Writing or reading back failed.
    Card,
    /// There is no previous kernel to restore.
    NoPrevious,
}

/// Writes the kernel image in the first `length` bytes of `stage` to the card as
/// the one to try, and reads it back into `stage`. Takes seconds, with
/// interrupts off.
#[cfg(not(mantos_tab_disk_programs))]
pub fn install_kernel(stage: &mut [u8], length: usize) -> Result<(), NotInstalled> {
    let began = micros();
    let result = with(|storage| {
        let files = storage.kernel.as_ref().ok_or(NotInstalled::NoFiles)?;
        let mut store = CardFiles::new(storage.volume.device_mut(), files, feed_watchdog);
        kernel_store::install(&mut store, stage, length)
            .then_some(())
            .ok_or(NotInstalled::Card)
    })
    .unwrap_or(Err(NotInstalled::NoFiles));
    say!(
        "Card: kernel of {length} bytes: {result:?} after {} ms",
        micros().wrapping_sub(began) / 1000
    );
    result
}

/// Streams one image only after the caller confirmed this card's serial and
/// capacity. Normal card users are excluded for the whole operation.
pub fn flash_image(
    path: &str,
    confirmation: SdFlashConfirmation,
    report: &mut SdFlashReport,
) -> Result<(), FlashError> {
    if confirmation.reserved != 0 {
        return Err(FlashError::InvalidArgument);
    }
    let began = micros();
    let result = with_flash(|storage, write_attempted| {
        let (length, relative) = if let Some(relative) = sd_relative(path) {
            if relative.is_empty() {
                return Err(FlashError::InvalidArgument);
            }
            let length = storage
                .volume
                .file_size_result(relative)
                .map_err(|_| FlashError::SourceRead)?
                .ok_or(FlashError::SourceRead)?;
            (length, Some(relative))
        } else {
            let length = Pi::files(|files| files.file_size_result(path))
                .and_then(|result| result.ok())
                .flatten()
                .ok_or(FlashError::SourceRead)?;
            (length, None)
        };
        if length == 0 || length % SECTOR_SIZE as u64 != 0 {
            return Err(FlashError::InvalidLength);
        }
        let (source_runs, on_target_card) = if let Some(relative) = relative {
            let runs = log_file::runs_of(&mut storage.volume, relative)
                .map_err(|_| FlashError::SourceOverlap)?;
            (Some(runs), true)
        } else {
            (None, false)
        };
        let device = storage.volume.device_mut();
        let actual = device.device().card_identity();
        let supplied = CardIdentity {
            serial: confirmation.serial,
            sectors: confirmation.sectors,
        };
        let authorization = Authorization::new(actual, supplied, source_runs.as_ref());
        let mut source = FileSource {
            path,
            length,
            on_target_card,
        };
        // SAFETY: `BUSY` excludes other flash users and nobody else uses this buffer.
        let buffer = unsafe { &mut *addr_of_mut!(FLASH_BUFFER) };
        let mut guard = device.flash_guard();
        sd_flash::flash(
            &mut guard,
            &mut source,
            &authorization,
            buffer,
            report,
            &mut show_report,
            &mut |_| feed_watchdog(),
            write_attempted,
        )
    });
    say!(
        "SD flash: {result:?} after {} ms",
        micros().wrapping_sub(began) / 1000
    );
    result
}

#[cfg(not(mantos_tab_disk_programs))]
/// Restores the previous kernel after validating its digest and tablet
/// container. The state is changed only after both checks succeed.
pub fn rollback_kernel(stage: &mut [u8]) -> Result<(), NotInstalled> {
    let began = micros();
    let result = with(|storage| {
        let files = storage.kernel.as_ref().ok_or(NotInstalled::NoFiles)?;
        let mut store = CardFiles::new(storage.volume.device_mut(), files, feed_watchdog);
        kernel_store::rollback(&mut store, stage, |image| reload::check(image, None).is_ok())
        .map_err(|error| match error {
            kernel_store::RollbackError::NoPrevious => NotInstalled::NoPrevious,
            kernel_store::RollbackError::Card => NotInstalled::Card,
        })
    })
    .unwrap_or(Err(NotInstalled::NoFiles));
    say!(
        "Card: kernel rollback: {result:?} after {} ms",
        micros().wrapping_sub(began) / 1000
    );
    result
}

#[cfg(mantos_tab_disk_programs)]
pub fn install_kernel(_: &mut [u8], _: usize) -> Result<(), NotInstalled> {
    Err(NotInstalled::NoFiles)
}
#[cfg(mantos_tab_disk_programs)]
pub fn rollback_kernel(_: &mut [u8]) -> Result<(), NotInstalled> {
    Err(NotInstalled::NoFiles)
}

/// Reads the kernel on the card which shall start into `stage`, or `None` if
/// there is none that reads back as it was written.
pub fn load_kernel(stage: &mut [u8]) -> Option<kernel_store::Chosen> {
    let began = micros();
    let chosen = with(|storage| {
        let files = storage.kernel.as_ref()?;
        let mut store = CardFiles::new(storage.volume.device_mut(), files, feed_watchdog);
        kernel_store::choose(&mut store, stage)
    })??;
    say!(
        "Card: kernel of {} bytes read in {} ms{}",
        chosen.length,
        micros().wrapping_sub(began) / 1000,
        if chosen.trial { ", on trial" } else { "" }
    );
    Some(chosen)
}

/// Keeps the kernel on the card which is on trial.
#[cfg(not(mantos_tab_disk_programs))]
pub fn confirm_kernel() -> bool {
    let confirmed = with(|storage| {
        let files = storage.kernel.as_ref()?;
        let mut store = CardFiles::new(storage.volume.device_mut(), files, feed_watchdog);
        Some(kernel_store::confirm(&mut store))
    });
    let confirmed = confirmed == Some(Some(true));
    if confirmed {
        say!("Card: the kernel is confirmed");
    } else {
        say!("Card: the kernel could not be confirmed");
    }
    confirmed
}

#[cfg(mantos_tab_disk_programs)]
pub fn confirm_kernel() -> bool {
    false
}

/// Mounts the disposable fixture with writes disabled at both mount and block
/// layers. The public mount traversal is the tablet-side equivalent of
/// `process::mount_card`, without changing the normal Pi mount policy.
#[cfg(mantos_tab_disk_programs)]
fn mount_read_only(files: &'static mut dyn FileSystem) {
    use mantos_core::runtime::Target;

    let mounted = <Pi as Target>::files(|root| {
        root.inner_mut().inner.mount_with_policy(files, 0, false);
    });
    assert!(mounted.is_some());
}

/// Reads the card and mounts it at `/sd`. Says what it found.
/// `use_prepared_files` also opens the card's log and kernel slot files.
///
/// # Safety
/// Call once, before the first thread runs, with memory protection on.
pub unsafe fn start(use_prepared_files: bool) {
    let began = micros();
    let Some(card) = identify() else {
        return;
    };
    describe(&card);
    #[cfg(not(mantos_tab_disk_programs))]
    let mut card = Reported {
        card: card.allow_writes(),
        reports: 0,
    };
    #[cfg(mantos_tab_disk_programs)]
    let mut card = Reported { card, reports: 0 };
    feed_watchdog();
    let Some(info) = find_volume(&mut card) else {
        return;
    };
    let mut volume = match Volume::mount(LogOnly::new(card), info) {
        Ok(volume) => volume,
        Err(error) => {
            say!("Card: mounting failed: {error:?}");
            return;
        }
    };
    let (sectors, clusters) = volume.clusters();
    say!(
        "Card: mounted {} at /sd, {clusters} clusters of {} KiB",
        info.kind,
        sectors / 2
    );
    show_directory(&mut volume, "");
    show_directory(&mut volume, "mantos");
    show_directory(&mut volume, "mantos/bin");
    #[cfg(not(mantos_tab_disk_programs))]
    let log = if use_prepared_files {
        open_log(&mut volume)
    } else {
        None
    };
    #[cfg(not(mantos_tab_disk_programs))]
    let kernel = if use_prepared_files {
        // SAFETY: The caller calls this function once, before the first thread.
        unsafe { open_kernel_files(&mut volume) }
    } else {
        None
    };
    #[cfg(mantos_tab_disk_programs)]
    let _ = use_prepared_files;
    #[cfg(mantos_tab_disk_programs)]
    let log = None;
    #[cfg(mantos_tab_disk_programs)]
    let kernel = None;
    say!(
        "Card: ready after {} ms",
        micros().wrapping_sub(began) / 1000
    );
    #[cfg(not(mantos_tab_disk_programs))]
    static mut FILES: Files = Files;
    #[cfg(mantos_tab_disk_programs)]
    static mut FILES: ReadOnly<Files> = ReadOnly(Files);
    // SAFETY: Called once, before the first thread.
    unsafe {
        *addr_of_mut!(STORAGE) = Some(Storage { volume, log, kernel });
        #[cfg(not(mantos_tab_disk_programs))]
        process::mount_card(&mut *addr_of_mut!(FILES));
        #[cfg(mantos_tab_disk_programs)]
        mount_read_only(&mut *addr_of_mut!(FILES));
    }
}

/// Starts `/sd/mantos/bin/hello`, if the card has it.
#[cfg(not(mantos_tab_disk_programs))]
pub fn start_program() {
    if !with(|storage| storage.volume.is_file("mantos/bin/hello")).unwrap_or(false) {
        say!("Card: no program {PROGRAM}");
        return;
    }
    let began = micros();
    match runtime::start::<Pi>(PROGRAM, &[]) {
        Ok(id) => {
            say!(
                "Card: started {PROGRAM} as process {id}, loaded in {} ms",
                micros().wrapping_sub(began) / 1000
            );
        }
        Err(error) => {
            say!("Card: {PROGRAM} did not start: {error}");
        }
    }
}

#[cfg(mantos_tab_disk_programs)]
fn start_disk_program(path: &str) -> Result<u32, ProgramError> {
    runtime::start_detailed::<Pi>(path, &[]).map_err(ProgramError::from_start)
}

/// Starts the current disk image, or its separate fallback after a missing or
/// malformed current image. I/O and allocation failures are reported without
/// hiding the reason by trying another image.
#[cfg(mantos_tab_disk_programs)]
pub fn start_program() {
    let began = micros();
    match disk_programs::start_with_fallback(
        || start_disk_program(PROGRAM),
        || start_disk_program(FALLBACK_PROGRAM),
    ) {
        Ok(started) => {
            let path = if started.fallback_reason.is_some() {
                FALLBACK_PROGRAM
            } else {
                PROGRAM
            };
            if let Some(reason) = started.fallback_reason {
                say!("Card: {PROGRAM} could not be used ({reason:?}); using {FALLBACK_PROGRAM}");
            }
            say!(
                "Card: started {path} as process {}, loaded in {} ms",
                started.id,
                micros().wrapping_sub(began) / 1000
            );
        }
        Err(disk_programs::StartError::Current(error)) => {
            say!("Card: {PROGRAM} did not start: {error:?}; no fallback");
        }
        Err(disk_programs::StartError::Fallback { reason, error }) => {
            say!("Card: {PROGRAM} could not be used ({reason:?})");
            say!("Card: {FALLBACK_PROGRAM} did not start: {error:?}");
        }
    }
}

/// Writes new text of the kernel log into the log file on the card, a limited
/// amount of it unless `all`.
#[cfg(not(mantos_tab_disk_programs))]
pub fn flush_log(all: bool) {
    let limit = if all { u32::MAX } else { FLUSH_SECTORS };
    for _ in 0..limit {
        let more = with(|storage| {
            let Some(log) = storage.log.as_mut() else {
                return false;
            };
            // SAFETY: The log was opened at this address, and `board` ends it
            // before it wraps.
            let text = unsafe {
                ram_console::text(window_address(ram_console::PHYSICAL_BASE) as *const u8)
            };
            log.step(storage.volume.device_mut(), text)
                .unwrap_or_else(|error| {
                    // Never again: the card may be another one now.
                    storage.log = None;
                    say!("Card: writing the log failed, stopped: {error:?}");
                    false
                })
        });
        if more != Some(true) {
            break;
        }
        feed_watchdog();
    }
}

#[cfg(mantos_tab_disk_programs)]
pub fn flush_log(_: bool) {}
