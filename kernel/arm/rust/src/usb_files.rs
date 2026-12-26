//! The writable FAT32 volume of a USB stick at `/usb`.
//!
//! The USB thread moves the data, so a program must sleep while it uses the stick.
//! Its files are therefore not part of the other files, which are used without a
//! switch to another thread: programs reach them only through [`with`].

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use mantos_core::block::{validate_sectors, BlockDevice, BlockError, Sector};
use mantos_core::fat32::Fat32;
use mantos_core::files::{FileError, FileSystem};
use mantos_core::runtime;
use mantos_core::sched::EVENT_OTHER;
use mantos_core::usb_volume::UsbVolume;

use crate::console::Console;
use crate::interrupts::{interrupt_restore, interrupt_save};
use crate::process::Pi;
use crate::sched;
use crate::usb::Error;
use crate::usb_thread::{self, STORAGE_STATE as STATE};

struct UsbDevice {
    last_lba: u64,
    failed: bool,
}

impl UsbDevice {
    const fn new() -> Self {
        Self { last_lba: 0, failed: false }
    }

    fn check(&mut self, result: Result<(), Error>, error: BlockError) -> Result<(), BlockError> {
        self.failed |= matches!(result, Err(Error::Disconnected | Error::Timeout));
        result.map_err(|_| error)
    }
}

impl BlockDevice for UsbDevice {
    fn sector_count(&self) -> u64 {
        usb_thread::sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_sectors(lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        self.check(usb_thread::read_sectors(lba, buffer), BlockError::ReadFailed)
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        self.last_lba = lba;
        self.check(usb_thread::write_sectors(lba, buffer), BlockError::WriteFailed)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        self.check(usb_thread::synchronize(self.last_lba), BlockError::WriteFailed)
    }
}

type Mounted = Fat32<UsbVolume<'static, UsbDevice>>;

struct UsbFiles {
    mounted: Option<Mounted>,
    /// The stick that is mounted or was refused; see [`STATE`].
    generation: Option<u32>,
}

/// Only for the thread that has set [`IN_USE`].
static mut FILES: UsbFiles = UsbFiles { mounted: None, generation: None };
static IN_USE: AtomicBool = AtomicBool::new(false);
static REFUSED: AtomicBool = AtomicBool::new(false);

impl UsbFiles {
    /// The files of the present stick. The first use mounts it.
    fn current(&mut self) -> Option<&mut Mounted> {
        let present = STATE.generation();
        if self.generation != present {
            self.mounted = None;
            self.generation = present;
            REFUSED.store(false, Ordering::Release);
            if present.is_some() {
                match UsbVolume::mount(UsbDevice::new(), &STATE) {
                    Ok(files) => self.mounted = Some(files),
                    Err(error) => {
                        REFUSED.store(true, Ordering::Release);
                        let _ = writeln!(Console, "USB: /usb refused: {error:?}");
                    }
                }
            }
        }
        self.mounted.as_mut()
    }

    /// Forgets a stick that failed, with everything that was read from it.
    fn check(&mut self) {
        if self.mounted.as_ref().is_some_and(|files| files.device().device().failed) {
            self.mounted = None;
            self.generation = None;
        }
    }
}

/// Paths below `/usb` as the volume knows them.
struct Below<'a>(&'a mut Mounted);

impl Below<'_> {
    fn path<'p>(&self, path: &'p str) -> &'p str {
        let path = path.strip_prefix('/').unwrap_or(path);
        path.split_once('/').map_or("", |(_, rest)| rest)
    }
}

impl FileSystem for Below<'_> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        self.0.list(self.path(path), entry)
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        FileSystem::list_metadata_result(self.0, self.path(path), entry)
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), mantos_core::files::FileError> {
        FileSystem::folder_read(self.0, self.path(path), cursor, entry)
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.0.read(self.path(path), output)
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
        FileSystem::read_range_result(self.0, self.path(path), offset, output)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        FileSystem::file_size_result(self.0, self.path(path))
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        FileSystem::file_time(self.0, self.path(path))
    }

    fn set_time(&mut self, time: u64) {
        FileSystem::set_time(self.0, time);
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.write(self.path(path), input)
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.append(self.path(path), input)
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        self.0.write_at(self.path(path), offset, input).is_ok()
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        self.0.identity(self.path(path))
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.0.is_file(self.path(path))
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        FileSystem::is_directory_result(self.0, self.path(path))
    }

    fn delete(&mut self, path: &str) -> bool {
        self.0.delete(self.path(path))
    }

    fn create_directory(&mut self, path: &str) -> bool {
        FileSystem::create_directory(self.0, self.path(path))
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        // Only within the stick.
        crate::process::is_usb_path(to) && self.0.rename(self.path(from), self.path(to)).is_ok()
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        self.0.set_length(self.path(path), length).is_ok()
    }
}

/// Runs one operation on the files below `/usb`. The caller sleeps until the stick is
/// free and while the USB thread works for it. Returns `None` without a usable stick,
/// and where no other thread may run, as while a program starts.
///
/// A program that is killed meanwhile ends after the operation, so that the volume and
/// its lock are never left halfway. Every request to the stick has a time limit.
pub fn with<R>(operation: impl FnOnce(&mut dyn FileSystem) -> R) -> Option<R> {
    if sched::is_held() || !STATE.is_present() {
        return None;
    }
    loop {
        let status = interrupt_save();
        let free = !IN_USE.swap(true, Ordering::AcqRel);
        if free {
            runtime::set_busy::<Pi>();
        }
        interrupt_restore(status);
        if free {
            break;
        }
        sched::wait_event_kind(10, EVENT_OTHER);
    }
    // SAFETY: Only the thread that has set `IN_USE` comes here.
    let files = unsafe { &mut *addr_of_mut!(FILES) };
    let result = files.current().map(|files| operation(&mut Below(files)));
    files.check();
    IN_USE.store(false, Ordering::Release);
    sched::notify(EVENT_OTHER);
    // The program may wait for such events itself.
    sched::return_event(EVENT_OTHER);
    runtime::finish_busy::<Pi>();
    result
}

/// Shows `usb` in the list of `/` while there is a stick that can be used. Its files
/// cannot be reached this way.
struct Name;

impl FileSystem for Name {
    fn is_mounted(&self) -> bool {
        STATE.is_present() && !REFUSED.load(Ordering::Acquire)
    }

    fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool {
        false
    }

    fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> {
        None
    }

    fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> {
        None
    }

    fn write(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }

    fn is_file(&mut self, _: &str) -> bool {
        false
    }

    fn is_directory(&mut self, _: &str) -> bool {
        false
    }
}

pub fn name() -> &'static mut dyn FileSystem {
    static mut NAME: Name = Name;
    unsafe { &mut *addr_of_mut!(NAME) }
}
