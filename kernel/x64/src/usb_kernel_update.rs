//! Explicit, two-step kernel publication for a numbered BIOS USB volume.

use mantos_core::block::{BlockDevice, Sector};
use mantos_core::fat32::{Fat32, Fat32Error};
use mantos_core::files::FileError;
use mantos_core::kernel_sets::{parse_set_manifest, FileInfo};
use mantos_core::kernel_state::{self as state, State};

use crate::drivers::usb_disk::Files;
use crate::fs::{self, PcDisk};
use crate::handoff::RamHandoff;
use crate::kernel_reload::Check;
use crate::kernel_update::{bios_slot, full_slot_path, make_manifest};

const BACKUP: &str = "/MantOS/kernel/boot.prev";
const DEFAULT: State = State::stable(0, 0, 1, 3);

const UNSUPPORTED: i64 = -1;
const TARGET: i64 = -2;
const IMAGE: i64 = -3;
const RECOVERY: i64 = -4;
const IO: i64 = -5;
const SPACE: i64 = -6;
const PUBLICATION: i64 = -7;
const OCCUPIED: i64 = -8;

struct Boot {
    handoff: RamHandoff,
    vbr: Sector,
    record: Option<Sector>,
    old: State,
    image: FileInfo,
}

// Captured before any shell or program can change the RAM snapshot.
static mut BOOT: Option<Boot> = None;
// Only used while holding the filesystem guard. Keep the transfer off the stack.
static mut BUFFER: [u8; 16 * 1024] = [0; 16 * 1024];

fn sector_file<B: BlockDevice>(fat: &mut Fat32<B>, path: &str) -> Result<Option<Sector>, i64> {
    match fat.file_size(path) {
        Err(Fat32Error::File(FileError::NotFound)) => Ok(None),
        Ok(512) => {
            let mut sector = [0; 512];
            (fat.read_file(path, &mut sector) == Ok(512)).then_some(Some(sector)).ok_or(IO)
        }
        _ => Err(IO),
    }
}

fn manifest<B: BlockDevice>(fat: &mut Fat32<B>, slot: u8) -> Result<FileInfo, i64> {
    let mut path = [0; 40];
    let path = full_slot_path(slot, "set.yml", &mut path).ok_or(RECOVERY)?;
    let mut data = [0; 512];
    let size = fat.file_size(path).map_err(|_| RECOVERY)?;
    if size > data.len() as u64 || fat.read_file(path, &mut data) != Ok(size as usize) {
        return Err(RECOVERY);
    }
    let text = core::str::from_utf8(&data[..size as usize]).map_err(|_| RECOVERY)?;
    // The pre-kernel accepts four nonempty lines, not general YAML.
    if text.lines().count() != 4 || text.bytes().any(|b| !matches!(b, b' '..=b'~' | b'\n')) {
        return Err(RECOVERY);
    }
    for line in text.lines() {
        let (key, value) = line.split_once(": ").ok_or(RECOVERY)?;
        if value.is_empty() || value.trim() != value || value.contains(['#', '\\', '\'', '"'])
            || match key {
                "version" => false,
                "kernel" => value != "kernel.sys",
                "size" => !value.bytes().all(|b| b.is_ascii_digit()),
                "sha256" => !value.bytes().all(|b| b.is_ascii_hexdigit()),
                _ => true,
            }
        {
            return Err(RECOVERY);
        }
    }
    Ok(parse_set_manifest(text).map_err(|_| RECOVERY)?.kernel)
}

pub fn initialize(handoff: Option<RamHandoff>) {
    let identify = || {
        let handoff = handoff?;
        let mut files = fs::file_system()?;
        let disk = files.disk()?;
        let mut vbr = [0; 512];
        disk.device_mut().read_sector(handoff.first_sector, &mut vbr).ok()?;
        // A FAT32 extended BPB with a nonzero volume ID, not just an LBA match.
        if vbr[66] != 0x29 || vbr[67..71] == [0; 4] {
            return None;
        }
        let record = sector_file(disk, state::PATH).ok()?;
        let old = match &record {
            Some(bytes) => State::decode(bytes)?,
            None => DEFAULT,
        };
        if old.trial != state::STATE_STABLE || bios_slot()? != old.active {
            return None;
        }
        let image = manifest(disk, old.active).ok()?;
        Some(Boot { handoff, vbr, record, old, image })
    };
    unsafe { core::ptr::addr_of_mut!(BOOT).write(identify()) };
}

fn matches_boot(volume: &mut Files, boot: &Boot) -> bool {
    let expected = boot.handoff;
    let range = volume.device().partition().range();
    let mut vbr = [0; 512];
    range.start == expected.first_sector && range.end - range.start == expected.partition_sectors
        && volume.device_mut().read_sector(range.start, &mut vbr).is_ok() && vbr == boot.vbr
}

fn visit_image<B: BlockDevice>(
    fat: &mut Fat32<B>, path: &str, info: FileInfo, scratch: &mut [u8],
    mut visit: impl FnMut(&[u8]) -> Result<(), i64>,
) -> Result<(), i64> {
    if !Check::valid_length(info.size as u64) || fat.file_size(path) != Ok(info.size as u64) {
        return Err(IMAGE);
    }
    let mut check = Check::new();
    let mut at = 0;
    while at < info.size as u64 {
        let n = (info.size as u64 - at).min(scratch.len() as u64) as usize;
        let piece = &mut scratch[..n];
        if fat.read_file_range(path, at, piece) != Ok(n) {
            return Err(IO);
        }
        check.update(piece);
        visit(piece)?;
        at += n as u64;
    }
    check.finish_current(&info.sha256).map_err(|_| IMAGE)
}

fn verify_set<B: BlockDevice>(fat: &mut Fat32<B>, slot: u8, info: FileInfo, scratch: &mut [u8]) -> Result<(), i64> {
    let mut path = [0; 40];
    let path = full_slot_path(slot, "kernel.sys", &mut path).ok_or(RECOVERY)?;
    if manifest(fat, slot)? != info {
        return Err(IMAGE);
    }
    visit_image(fat, path, info, scratch, |_| Ok(()))
}

fn check_backup(fat: &mut Files, expected: &Sector, create: bool) -> Result<(), i64> {
    match sector_file(fat, BACKUP).map_err(|_| RECOVERY)? {
        Some(saved) if saved == *expected => Ok(()),
        None if create => {
            fat.write_file(BACKUP, expected).map_err(|_| IO)?;
            fat.flush().map_err(|_| IO)?;
            check_backup(fat, expected, false)
        }
        _ => Err(RECOVERY),
    }
}

fn absent(fat: &mut Files, path: &str) -> Result<bool, i64> {
    match fat.file_size(path) {
        Err(Fat32Error::File(FileError::NotFound)) => Ok(true),
        Ok(_) | Err(Fat32Error::File(FileError::IsDirectory)) => Ok(false),
        _ => Err(IO),
    }
}

fn update(target: &str, source: Option<&str>, info: FileInfo) -> Result<(), i64> {
    let boot = unsafe { (*core::ptr::addr_of!(BOOT)).as_ref() }.ok_or(UNSUPPORTED)?;
    let name = target.strip_prefix("/usb/").ok_or(TARGET)?;
    let mut files = fs::file_system().ok_or(IO)?;
    let (ram, mounts) = files.boot_and_usb().ok_or(TARGET)?;
    if !matches!(ram.device(), PcDisk::Ram(_)) {
        return Err(UNSUPPORTED);
    }
    let mut count = 0;
    mounts.visit_volumes(|fat| count += usize::from(matches_boot(fat, boot)));
    let fat = mounts.installer_volume(name).ok_or(TARGET)?;
    if count != 1 || !matches_boot(fat, boot) || sector_file(fat, state::PATH)? != boot.record {
        return Err(TARGET);
    }

    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(BUFFER) };
    // The recorded previous active set, plus the default path used if the
    // selector cannot be read, must both be valid before touching the volume.
    verify_set(fat, boot.old.active, boot.image, buffer).map_err(|_| RECOVERY)?;
    if boot.old.active != 0 {
        let default = manifest(fat, 0)?;
        verify_set(fat, 0, default, buffer).map_err(|_| RECOVERY)?;
    }
    let saved = boot.record.unwrap_or_else(|| DEFAULT.encode());
    let slot = boot.old.candidate;
    let next = (3..=6).find(|&n| n != slot && n != boot.old.active).ok_or(RECOVERY)?;
    let published = State::stable(boot.old.sequence.checked_add(1).ok_or(RECOVERY)?, slot, boot.old.active, next);
    let mut image_path = [0; 40];
    let image_path = full_slot_path(slot, "kernel.sys", &mut image_path).ok_or(RECOVERY)?;
    let mut list_path = [0; 40];
    let list_path = full_slot_path(slot, "set.yml", &mut list_path).ok_or(RECOVERY)?;

    // Capping allocation at the current BIOS-proven copy range also protects
    // reboot after interrupted staging, including any leaked clusters.
    fat.within_prefix(boot.handoff.copied_sectors, |fat| {
        if let Some(source) = source {
            visit_image(ram, source, info, buffer, |_| Ok(()))?;
            if !absent(fat, image_path)? || !absent(fat, list_path)? {
                return Err(OCCUPIED);
            }
            check_backup(fat, &saved, true)?;
            let directory = image_path.rsplit_once('/').ok_or(IO)?.0;
            if !fat.directory_exists(directory) {
                fat.create_directory(directory).map_err(storage_error)?;
            }
            fat.write_file(image_path, &[]).map_err(storage_error)?;
            visit_image(ram, source, info, buffer, |piece| {
                fat.append_file(image_path, piece).map_err(storage_error)
            })?;
            let mut output = [0; 256];
            let text = make_manifest(&mut output, info.size, &info.sha256).ok_or(IMAGE)?;
            fat.write_file(list_path, text.as_bytes()).map_err(storage_error)?;
            fat.flush().map_err(|_| IO)?;
        }
        check_backup(fat, &saved, false)?;
        verify_set(fat, slot, info, buffer)?;
        if source.is_none() {
            let record = published.encode();
            // Everything above has been verified before this last write. A
            // failed write or flush here leaves the publication status unknown.
            if boot.record.is_some() {
                fat.overwrite_file_sector(state::PATH, &record)
            } else {
                fat.write_file(state::PATH, &record)
            }.map_err(|_| PUBLICATION)?;
            fat.flush().map_err(|_| PUBLICATION)?;
            if sector_file(fat, state::PATH) != Ok(Some(record)) {
                return Err(PUBLICATION);
            }
        }
        Ok(())
    }).map_err(storage_error)?
}

fn storage_error(error: Fat32Error) -> i64 {
    if error == Fat32Error::NoSpace { SPACE } else { IO }
}

pub fn call(target: &str, source: Option<&str>, size: u32, sha256: [u8; 32]) -> i64 {
    update(target, source, FileInfo { size, sha256 }).err().unwrap_or(0)
}
