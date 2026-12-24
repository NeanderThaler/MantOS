//! The writable FAT32 volume of a USB stick at `/usb`.

use core::fmt::Write;
use core::ptr::addr_of_mut;
#[cfg(feature = "usb-files-test")]
use core::sync::atomic::{AtomicU32, Ordering};

use mantos_core::block::{BlockDevice, BlockError, Sector};
use mantos_core::fat32::Fat32;
use mantos_core::files::FileSystem;
use mantos_core::usb_volume::{Generation, UsbVolume, VolumeLock};

use crate::console::Console;
use crate::process::{self, PiFiles};
use crate::sched;
use crate::usb::Error;
use crate::usb_thread;

pub use crate::usb_thread::STORAGE_STATE as STATE;
static LOCK: VolumeLock = VolumeLock::new();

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

pub struct UsbFiles {
    mounted: Option<Mounted>,
    generation: u32,
    failed_generation: u32,
}

impl UsbFiles {
    pub const fn new() -> Self {
        Self {
            mounted: None,
            generation: 0,
            failed_generation: 0,
        }
    }

    fn usable(&self) -> bool {
        let current = STATE.generation();
        current.is_some() && current == Some(self.generation) && self.mounted.is_some()
    }

    fn mounted_mut(&mut self) -> Option<&mut Mounted> {
        if !LOCK.is_usb_owned_by(sched::current_owner()) || !self.usable() {
            return None;
        }
        self.mounted.as_mut()
    }

    fn prepare(&mut self) -> bool {
        let Some(generation) = STATE.generation() else {
            self.mounted = None;
            self.generation = 0;
            self.failed_generation = 0;
            return false;
        };
        if self.generation == generation && self.mounted.is_some() {
            return true;
        }
        if self.failed_generation == generation {
            return false;
        }
        self.mounted = None;
        self.generation = generation;
        match UsbVolume::mount(UsbDevice::new(), &STATE) {
            Ok(files) => {
                self.mounted = Some(files);
                true
            }
            Err(error) => {
                self.failed_generation = generation;
                let _ = writeln!(Console, "USB: /usb refused: {error:?}");
                false
            }
        }
    }

    fn finish(&mut self) {
        let failed = self.mounted.as_ref().is_some_and(|files| {
            files.device().device().failed
        });
        if failed || STATE.generation() != Some(self.generation) {
            self.mounted = None;
            self.generation = 0;
            self.failed_generation = 0;
        }
    }

}

fn relative_path(path: &str) -> &str {
    let path = path.strip_prefix('/').unwrap_or(path);
    let (mount, rest) = path.split_once('/').unwrap_or((path, ""));
    if mount.eq_ignore_ascii_case("usb") {
        rest
    } else {
        path
    }
}

impl FileSystem for UsbFiles {
    fn is_mounted(&self) -> bool {
        let current = STATE.generation();
        current.is_some()
            && current == Some(self.generation)
            && self.mounted.is_some()
    }

    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        let path = relative_path(path);
        self.mounted_mut()
            .is_some_and(|files| files.list(path, entry))
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.mounted_mut()?.read(relative_path(path), output)
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.mounted_mut()?
            .read_range(relative_path(path), offset, output)
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        let path = relative_path(path);
        self.mounted_mut()
            .is_some_and(|files| files.write(path, input))
    }

    fn is_file(&mut self, path: &str) -> bool {
        let path = relative_path(path);
        self.mounted_mut()
            .is_some_and(|files| files.is_file(path))
    }

    fn is_directory(&mut self, path: &str) -> bool {
        let path = relative_path(path);
        self.mounted_mut()
            .is_some_and(|files| files.is_directory(path))
    }

    fn delete(&mut self, path: &str) -> bool {
        let path = relative_path(path);
        self.mounted_mut()
            .is_some_and(|files| files.delete(path))
    }

    fn create_directory(&mut self, path: &str) -> bool {
        let path = relative_path(path);
        self.mounted_mut()
            .is_some_and(|files| FileSystem::create_directory(files, path))
    }
}

static mut USB_FILES: UsbFiles = UsbFiles::new();

pub fn files() -> &'static mut UsbFiles {
    unsafe { &mut *addr_of_mut!(USB_FILES) }
}

pub fn state() -> &'static Generation {
    &STATE
}

/// Takes the shared filesystem lock for a short memory-file operation.
pub fn memory_acquire(owner: u32) -> bool {
    LOCK.acquire(owner)
}

pub fn release_lock(owner: u32) {
    LOCK.release(owner);
    sched::notify();
}

pub fn memory_release(owner: u32) {
    release_lock(owner);
}

/// Runs one `/usb` operation without a scheduler hold.
pub fn with<R>(operation: impl FnOnce(&mut dyn FileSystem) -> R) -> Option<R> {
    if sched::is_held() {
        return None;
    }
    let owner = sched::current_owner();
    if usb_thread::is_cancelled(owner) || !LOCK.acquire_usb(owner) {
        return None;
    }
    if usb_thread::is_cancelled(owner) {
        release_lock(owner);
        let _ = crate::interrupts::interrupt_save();
        usb_thread::clear_cancelled(owner);
        process::exit_cancelled();
    }
    if !files().prepare() {
        if usb_thread::is_cancelled(owner) {
            files().mounted = None;
            files().generation = 0;
        }
        release_lock(owner);
        if usb_thread::is_cancelled(owner) {
            let _ = crate::interrupts::interrupt_save();
            usb_thread::clear_cancelled(owner);
            process::exit_cancelled();
        }
        return None;
    }
    let result = operation(files());
    files().finish();
    if usb_thread::is_cancelled(owner) {
        files().mounted = None;
        files().generation = 0;
    }
    release_lock(owner);
    if usb_thread::is_cancelled(owner) {
        let _ = crate::interrupts::interrupt_save();
        usb_thread::clear_cancelled(owner);
        process::exit_cancelled();
    }
    Some(result)
}

/// Marks a killed process without freeing its stack or user buffers.
pub fn cancel(owner: u32) -> bool {
    if !LOCK.is_usb_owned_by(owner) {
        return false;
    }
    usb_thread::mark_cancelled(owner);
    true
}

/// Tries to mount from a kernel thread, never from the USB thread.
pub extern "C" fn mount_thread() {
    loop {
        let owner = sched::current_owner();
        if STATE.is_present() && LOCK.acquire_usb(owner) {
            let files = files();
            if !files.usable() {
                files.prepare();
                files.finish();
            }
            release_lock(owner);
        }
        sched::wait_event(10);
    }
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
