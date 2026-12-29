//! A USB stick at `/usb` on the xHCI controller. It is only read, unless the settings
//! allow writing.
//!
//! The protocol and the volume are shared with the Pi. A transfer is polled to its end
//! while the other programs wait.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mantos_core::block::{validate_sectors, BlockDevice, BlockError, Sector};
use mantos_core::fat32::Fat32;
use mantos_core::read_only::ReadOnly;
use mantos_core::switching::Hardware;
use mantos_core::usb_storage::{Progress, Request, Storage, Transport, MAX_TRANSFER};
use mantos_core::usb_volume::{Generation, UsbVolume};

use crate::drivers::{timer, xhci};
use crate::fault::Console;

/// The transfers of the controller know their endpoint by its direction.
#[derive(Clone, Copy)]
pub struct Pipe;

pub struct Transfer {
    pub input: bool,
    pub queued: bool,
    pub moved: usize,
}

impl Transport for Pipe {
    type Transfer = Transfer;

    fn transfer(&self, input: bool) -> Result<Transfer, mantos_core::usb::Error> {
        Ok(Transfer { input, queued: false, moved: 0 })
    }

    fn offset(transfer: &Transfer) -> usize {
        transfer.moved
    }
}

static SECTORS: AtomicU64 = AtomicU64::new(0);
static WRITABLE: AtomicBool = AtomicBool::new(false);
const TRANSFER_BYTES: usize = MAX_TRANSFER * 512;
/// What is being written; the protocol wants to own its data.
static mut BOUNCE: [u8; TRANSFER_BYTES] = [0; TRANSFER_BYTES];
static STATE: Generation = Generation::new();
/// Used by one thread at a time: the holder of the file system.
static mut STORAGE: Option<Storage<Pipe>> = None;

fn now_ms() -> u64 {
    timer::ticks().wrapping_mul(10)
}

/// Lets the interrupts run, whose ticks the time limits count.
fn with_interrupts<R>(operation: impl FnOnce() -> R) -> R {
    let saved = crate::process::Pc::interrupt_save();
    crate::process::Pc::enable_interrupts();
    let result = operation();
    let _ = crate::process::Pc::interrupt_save();
    crate::process::Pc::interrupt_restore(saved);
    result
}

/// Carries the storage on until `done` accepts its progress.
fn run(
    storage: &mut Storage<Pipe>,
    buffer: &mut [u8],
    done: impl Fn(Progress) -> Option<bool>,
) -> bool {
    with_interrupts(|| loop {
        let step = xhci::with_disk(|host| storage.step(host, buffer, now_ms()));
        match step {
            Some(Ok(progress)) => {
                if let Some(success) = done(progress) {
                    break success;
                }
            }
            _ => break false,
        }
    })
}

/// One command for at most [`TRANSFER_BYTES`], or to empty the cache of the device.
/// `refused_is_fine` accepts a device that answers that it cannot do it.
fn command(
    request: Request,
    lba: u64,
    data: &mut [u8],
    refused_is_fine: bool,
) -> Result<(), BlockError> {
    let error = match request {
        Request::Read => BlockError::ReadFailed,
        _ => BlockError::WriteFailed,
    };
    let storage = unsafe { &mut *addr_of_mut!(STORAGE) };
    let storage = storage.as_mut().ok_or(error)?;
    storage.start(request, lba, data.len()).map_err(|_| error)?;
    let done = run(storage, data, |progress| match progress {
        Progress::CommandDone => Some(true),
        Progress::CommandFailed => Some(refused_is_fine),
        _ => None,
    });
    done.then_some(()).ok_or(error)
}

struct UsbDisk {
    /// Where the last write went, which the flush refers to.
    written: u64,
}

impl BlockDevice for UsbDisk {
    fn sector_count(&self) -> u64 {
        SECTORS.load(Ordering::Relaxed)
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
        self.write_sectors(lba, buffer)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        for (index, part) in buffer.chunks_mut(TRANSFER_BYTES).enumerate() {
            command(Request::Read, lba + (index * MAX_TRANSFER) as u64, part, false)?;
        }
        Ok(())
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if !WRITABLE.load(Ordering::Relaxed) {
            return Err(BlockError::WriteFailed);
        }
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        // SAFETY: Only the holder of the file system comes here.
        let bounce = unsafe { &mut *addr_of_mut!(BOUNCE) };
        for (index, part) in buffer.chunks(TRANSFER_BYTES).enumerate() {
            let at = lba + (index * MAX_TRANSFER) as u64;
            bounce[..part.len()].copy_from_slice(part);
            command(Request::Write, at, &mut bounce[..part.len()], false)?;
            self.written = at;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        if !WRITABLE.load(Ordering::Relaxed) {
            return Ok(());
        }
        // Many cheap devices do not know the command; they write at once.
        command(Request::Sync, self.written, &mut [], true)
    }
}

type Files = Fat32<UsbVolume<'static, UsbDisk>>;
static mut FILES: Option<Files> = None;
static mut PROTECTED: Option<ReadOnly<Files>> = None;

/// Gets the configured storage device ready and shows its files at `/usb`.
pub fn mount(interface: u8, writable: bool) {
    let storage = unsafe { &mut *addr_of_mut!(STORAGE) };
    let storage = storage.insert(Storage::new(Pipe, interface));
    let ready = run(storage, &mut [], |progress| {
        (progress == Progress::Initialized).then_some(true)
    });
    if !ready {
        let _ = writeln!(Console, "usb: the storage device does not get ready");
        return;
    }
    SECTORS.store(storage.sector_count(), Ordering::Relaxed);
    STATE.attach();
    WRITABLE.store(writable, Ordering::Relaxed);
    match UsbVolume::mount(UsbDisk { written: 0 }, &STATE) {
        Ok(files) => {
            let access = if writable {
                crate::fs::mount_usb(unsafe { (*addr_of_mut!(FILES)).insert(files) });
                "read and write"
            } else {
                let files = unsafe { (*addr_of_mut!(PROTECTED)).insert(ReadOnly(files)) };
                crate::fs::mount_usb(files);
                "read only"
            };
            let _ = writeln!(Console, "usb: the stick is at /usb, {access}");
        }
        Err(error) => {
            let _ = writeln!(Console, "usb: /usb refused: {error:?}");
        }
    }
}
