//! The writable FAT32 volume of a USB stick at `/usb`.
//!
//! The USB thread moves the data, so a program must sleep while it uses the stick.
//! Its files are therefore not part of the other files, which are used without a
//! switch to another thread: programs reach them only through [`with`].

use core::fmt::Write;
use core::ptr::addr_of_mut;
#[cfg(feature = "usb-files-test")]
use core::sync::atomic::AtomicU32;
use core::sync::atomic::{AtomicBool, Ordering};

use mantos_core::block::{BlockDevice, BlockError, Sector};
use mantos_core::fat32::Fat32;
use mantos_core::files::FileSystem;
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
        Self {
            last_lba: 0,
            failed: false,
        }
    }

    fn error(error: Error) -> BlockError {
        match error {
            Error::Buffer => BlockError::InvalidBufferLength,
            Error::Disconnected => BlockError::ReadFailed,
            _ => BlockError::ReadFailed,
        }
    }
}

impl BlockDevice for UsbDevice {
    fn sector_count(&self) -> u64 {
        usb_thread::sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.last_lba = lba;
        match usb_thread::read_sectors(lba, buffer) {
            Ok(()) => Ok(()),
            Err(error) => {
                if matches!(error, Error::Disconnected | Error::Timeout) {
                    self.failed = true;
                }
                Err(Self::error(error))
            }
        }
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.last_lba = lba;
        match usb_thread::write_sectors(lba, buffer) {
            Ok(()) => Ok(()),
            Err(error) => {
                if matches!(error, Error::Disconnected | Error::Timeout) {
                    self.failed = true;
                }
                Err(BlockError::WriteFailed)
            }
        }
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        match usb_thread::synchronize(self.last_lba) {
            Ok(()) => Ok(()),
            Err(error) => {
                if matches!(error, Error::Disconnected | Error::Timeout) {
                    self.failed = true;
                }
                Err(BlockError::WriteFailed)
            }
        }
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

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.0.read(self.path(path), output)
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.0.read_range(self.path(path), offset, output)
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.write(self.path(path), input)
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        self.0.append(self.path(path), input)
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.0.is_file(self.path(path))
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.0.is_directory(self.path(path))
    }

    fn delete(&mut self, path: &str) -> bool {
        self.0.delete(self.path(path))
    }

    fn create_directory(&mut self, path: &str) -> bool {
        FileSystem::create_directory(self.0, self.path(path))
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

#[cfg(feature = "usb-files-test")]
#[no_mangle]
pub static USB_FILES_DIAGNOSTIC: AtomicU32 = AtomicU32::new(0);

#[cfg(feature = "usb-files-test")]
pub extern "C" fn files_diagnostic() {
    const DATA: &[u8] = b"MantOS USB FAT32 persistence\n";
    const ROOT: &str = "/usb/persist.txt";
    const FOLDER: &str = "/usb/testdir";
    const NESTED: &str = "/usb/testdir/data.txt";
    const TEMP: &str = "/usb/delete.txt";
    let started = crate::usb_thread::now_ms_for_test();
    loop {
        if STATE.generation().is_none() {
            if crate::usb_thread::now_ms_for_test().saturating_sub(started) >= 15_000 {
                USB_FILES_DIAGNOSTIC.store(2, Ordering::Release);
                return;
            }
            sched::wait_event(10);
            continue;
        }
        let result = with(|files| {
            if !files.is_file(ROOT) && !files.write(ROOT, DATA) {
                return false;
            }
            if !files.is_directory(FOLDER) && !files.create_directory(FOLDER) {
                return false;
            }
            if !files.is_file(NESTED) && !files.write(NESTED, DATA) {
                return false;
            }
            let mut root = [0; 64];
            let mut nested = [0; 64];
            let root_len = files.read(ROOT, &mut root);
            let nested_len = files.read(NESTED, &mut nested);
            if root_len != Some(DATA.len()) || nested_len != Some(DATA.len()) {
                return false;
            }
            if &root[..DATA.len()] != DATA || &nested[..DATA.len()] != DATA {
                return false;
            }
            if !files.write(TEMP, DATA) || !files.delete(TEMP) || files.is_file(TEMP) {
                return false;
            }
            files.list("/usb", &mut |_, _| {})
                && files.list(FOLDER, &mut |_, _| {})
        });
        match result {
            Some(true) => {
                USB_FILES_DIAGNOSTIC.store(1, Ordering::Release);
                let _ = writeln!(Console, "USB files diagnostic: passed");
                return;
            }
            Some(false) => {
                USB_FILES_DIAGNOSTIC.store(3, Ordering::Release);
                let _ = writeln!(Console, "USB files diagnostic: failed");
                return;
            }
            None => {}
        }
        if crate::usb_thread::now_ms_for_test().saturating_sub(started) >= 20_000 {
            USB_FILES_DIAGNOSTIC.store(3, Ordering::Release);
            return;
        }
        sched::wait_event(10);
    }
}
