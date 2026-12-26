//! A USB stick at `/usb`, read only, on the xHCI controller.
//!
//! The protocol and the volume are shared with the Pi. A read is polled to its end
//! while the other programs wait.

use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU64, Ordering};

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

struct UsbDisk;

impl BlockDevice for UsbDisk {
    fn sector_count(&self) -> u64 {
        SECTORS.load(Ordering::Relaxed)
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        self.read_sectors(lba, buffer)
    }

    fn write_sector_data(&mut self, _: u64, _: &Sector) -> Result<(), BlockError> {
        Err(BlockError::WriteFailed)
    }

    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        let storage = unsafe { &mut *addr_of_mut!(STORAGE) };
        let storage = storage.as_mut().ok_or(BlockError::ReadFailed)?;
        for (index, part) in buffer.chunks_mut(MAX_TRANSFER * 512).enumerate() {
            let at = lba + (index * MAX_TRANSFER) as u64;
            storage
                .start(Request::Read, at, part.len())
                .map_err(|_| BlockError::ReadFailed)?;
            let read = run(storage, part, |progress| match progress {
                Progress::CommandDone => Some(true),
                Progress::CommandFailed => Some(false),
                _ => None,
            });
            if !read {
                return Err(BlockError::ReadFailed);
            }
        }
        Ok(())
    }

    fn write_sectors(&mut self, _: u64, _: &[u8]) -> Result<(), BlockError> {
        Err(BlockError::WriteFailed)
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        Ok(())
    }
}

type Files = ReadOnly<Fat32<UsbVolume<'static, UsbDisk>>>;
static mut FILES: Option<Files> = None;

/// Gets the configured storage device ready and shows its files at `/usb`.
pub fn mount(interface: u8) {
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
    match UsbVolume::mount(UsbDisk, &STATE) {
        Ok(files) => {
            let files = unsafe { (*addr_of_mut!(FILES)).insert(ReadOnly(files)) };
            crate::fs::mount_usb(files);
            let _ = writeln!(Console, "usb: the stick is at /usb, read only");
        }
        Err(error) => {
            let _ = writeln!(Console, "usb: /usb refused: {error:?}");
        }
    }
}
