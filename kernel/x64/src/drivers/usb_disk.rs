//! FAT32 volumes on PC xHCI mass-storage devices.
//!
//! The protocol and the volume are shared with the Pi. A transfer is polled to its end
//! while the other programs wait.

use core::fmt::Write;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use mantos_core::block::{validate_sectors, BlockDevice, BlockError, Sector};
use mantos_core::fat32::Fat32;
use mantos_core::partition::read_mbr;
use mantos_core::switching::Hardware;
use mantos_core::usb_storage::{Progress, Request, Storage, Transport, MAX_TRANSFER};
use mantos_core::usb_volume::{Generation, UsbVolume};

use crate::drivers::{timer, usb_mounts::Mounts, xhci};
use crate::fault::Console;

/// The controller routes by device slot and transfer direction.
#[derive(Clone, Copy)]
pub struct Pipe {
    pub slot: u32,
}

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

const TRANSFER_BYTES: usize = MAX_TRANSFER * 512;
/// What is being written; the protocol wants to own its data.
static mut BOUNCE: [u8; TRANSFER_BYTES] = [0; TRANSFER_BYTES];
/// Used by one thread at a time: the holder of the file system.
static mut STORAGE: [Option<Storage<Pipe>>; xhci::MAX_SLOTS] = [const { None }; xhci::MAX_SLOTS];
static STATE: [Generation; xhci::MAX_SLOTS] = [const { Generation::new() }; xhci::MAX_SLOTS];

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
fn command(
    disk: usize,
    request: Request,
    lba: u64,
    data: &mut [u8],
) -> Result<(), BlockError> {
    let error = match request {
        Request::Read => BlockError::ReadFailed,
        _ => BlockError::WriteFailed,
    };
    let storage = unsafe { &mut (*addr_of_mut!(STORAGE))[disk] }.as_mut().ok_or(error)?;
    storage.start(request, lba, data.len()).map_err(|_| error)?;
    let done = run(storage, data, |progress| match progress {
        Progress::CommandDone => Some(true),
        Progress::CommandFailed => Some(false),
        _ => None,
    });
    done.then_some(()).ok_or(error)
}

pub struct UsbDisk {
    index: usize,
    sectors: u64,
    writable: bool,
}

impl BlockDevice for UsbDisk {
    fn sector_count(&self) -> u64 {
        self.sectors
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
            command(self.index, Request::Read, lba + (index * MAX_TRANSFER) as u64, part)?;
        }
        Ok(())
    }

    fn write_sectors(&mut self, lba: u64, buffer: &[u8]) -> Result<(), BlockError> {
        if !self.writable {
            return Err(BlockError::WriteFailed);
        }
        validate_sectors(lba, self.sector_count(), buffer.len())?;
        // SAFETY: Only the holder of the file system comes here.
        let bounce = unsafe { &mut *addr_of_mut!(BOUNCE) };
        for (index, part) in buffer.chunks(TRANSFER_BYTES).enumerate() {
            let at = lba + (index * MAX_TRANSFER) as u64;
            bounce[..part.len()].copy_from_slice(part);
            command(self.index, Request::Write, at, &mut bounce[..part.len()])?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BlockError> {
        if !self.writable {
            return Err(BlockError::WriteFailed);
        }
        // SYNCHRONIZE CACHE covers the entire LUN on this xHCI slot. The
        // filesystem guard serializes it with all writes to either partition.
        command(self.index, Request::Sync, 0, &mut [])
    }
}

pub(crate) type Files = Fat32<UsbVolume<'static, UsbDisk>>;
pub(crate) type UsbMounts = Mounts<Files, { xhci::MAX_SLOTS }>;
static mut FILES: MaybeUninit<Mounts<Files, { xhci::MAX_SLOTS }>> = MaybeUninit::uninit();

fn probe(index: usize, port: u32, interface: u8, mounts: &mut Mounts<Files, { xhci::MAX_SLOTS }>) {
    let slot = index as u32 + 1;
    let storage = unsafe { &mut (*addr_of_mut!(STORAGE))[index] };
    let storage = storage.insert(Storage::new(Pipe { slot }, interface).with_sync16_fallback());
    let ready = run(storage, &mut [], |progress| {
        (progress == Progress::Initialized).then_some(true)
    });
    if !ready {
        let _ = writeln!(Console, "usb: port {port}: the storage device does not get ready");
        return;
    }
    let sectors = storage.sector_count();
    let disk = || UsbDisk { index, sectors, writable: false };
    let mbr = match read_mbr(&mut disk()) {
        Ok(mbr) => mbr,
        Err(error) => {
            let _ = writeln!(Console, "usb: port {port}: MBR refused: {error:?}");
            return;
        }
    };
    if mbr.entries().iter().flatten().any(|part| part.partition_type() == 0xee) {
        let _ = writeln!(Console, "usb: port {port}: GPT is not supported");
        return;
    }
    STATE[index].attach();
    let single = mbr.entries().iter().flatten().count() == 1;
    for partition in mbr.entries().iter().flatten().filter(|part| part.is_fat32()) {
        let part_index = partition.index();
        match UsbVolume::mount_partition(disk(), &STATE[index], *partition) {
            Ok(files) => mounts.insert(index, port, part_index, single, files),
            Err(error) => {
                let _ = writeln!(Console, "usb: /usb/port{port}_{} refused: {error:?}", part_index + 1);
            }
        }
    }
}

/// Called once, before the namespace is published. Later accesses go through the filesystem guard.
pub fn mount(disks: [Option<(u32, u8)>; xhci::MAX_SLOTS]) {
    let mounts = Mounts::initialize(unsafe { &mut *addr_of_mut!(FILES) });
    for (index, disk) in disks.into_iter().enumerate() {
        if let Some((port, interface)) = disk {
            probe(index, port, interface, mounts);
        }
    }
    let legacy = mounts.select_legacy();
    let mut cache_sync = [None; xhci::MAX_SLOTS];
    let mut legacy_writable = false;
    mounts.configure_writes(|files| {
        let disk = files.device_mut().device_mut();
        // Check once per device before letting any mount send writes.
        // A rejected flush is not proof that the device has no volatile cache.
        let sync_ok = *cache_sync[disk.index].get_or_insert_with(|| {
            if command(disk.index, Request::Sync, 0, &mut []).is_ok() {
                return true;
            }
            if let Some((port, _)) = disks[disk.index] {
                let _ = writeln!(Console, "usb: port {port}: cache synchronization failed; writes unavailable");
            }
            false
        });
        disk.writable = sync_ok;
        if legacy { legacy_writable = disk.writable; }
        disk.writable
    });
    let access = |writable| if writable { "read and write" } else { "read only" };
    if legacy {
        let _ = writeln!(Console, "usb: the stick is at /usb, {}", access(legacy_writable));
    } else {
        mounts.for_each_name(|name, enabled| {
            let _ = writeln!(Console, "usb: /usb/{name}, {}", access(enabled));
        });
    }
    if mounts.has_files() {
        crate::fs::mount_usb(mounts);
    }
}
