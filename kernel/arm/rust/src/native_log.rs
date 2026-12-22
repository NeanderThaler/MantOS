//! Offline opening of an existing FAT32-backed, preallocated MLGR log.
//!
//! This module is a native-pipeline model, not a hardware initialization path.
//! It uses only block-device reads while mounting and validating the file. The
//! resulting [`PreallocatedLog`] owns the supplied [`SdHost`]; later appends use
//! that host's separate checked CMD24 path, not its read-only `BlockDevice`
//! write hook.

use crate::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::fat32::{Fat32, Fat32Error};
use mantos_core::lfn::{short_name, short_name_matches};
use crate::partition::{read_mbr, Fat32Geometry, Partition, PartitionError};
use crate::preallocated_log::{decode_slot, PreallocatedLog, PreallocatedLogError};
use crate::sdhost::{RegisterIo, SdHost, SdHostError};

const FAT32_EOC: u32 = 0x0fff_fff8;
const FAT32_ENTRY_MASK: u32 = 0x0fff_ffff;
const FAT32_TYPE: u8 = 0x0c;
const LINUX_TYPE: u8 = 0x83;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_LONG_NAME: u8 = 0x0f;
/// Bounds the initial recovery scan for the small native hardware trial.
pub const MAX_NATIVE_LOG_SLOTS: u64 = 64;
/// Payload of the record Linux writes to slot 0. Reading it back proves that
/// native sector addresses mean the same thing as they do under Linux.
pub const MARKER_PAYLOAD: &str = "mantos-log marker";

/// Where Linux put the log, recorded outside the card.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExpectedLog {
    pub first_lba: u64,
    pub slot_count: u64,
    pub marker_run_id: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeLogError {
    InvalidName,
    NotInitialized,
    NotFound,
    IsDirectory,
    EmptyFile,
    UnalignedFile,
    LogTooLarge,
    NonContiguous,
    LocationMismatch,
    MarkerMismatch,
    Corrupt,
    Fat32(Fat32Error),
    Device(BlockError),
    Geometry(PartitionError),
    Log(PreallocatedLogError),
    WriteAccess(SdHostError),
}

#[derive(Clone, Copy)]
struct RootFileEntry {
    first_cluster: u32,
    file_size: u32,
}

/// Opens an existing contiguous preallocated log through the native pipeline.
///
/// `host` must already be initialized and geometry-configured. It is consumed
/// on every outcome; the returned log owns it, and [`PreallocatedLog::device`]
/// or [`PreallocatedLog::into_inner`] can recover it. No file-sized temporary
/// buffer is required.
///
/// `filename` is a root-level 8.3 name, with an optional leading `/`. The file
/// must already exist, have a nonzero size divisible by 512 bytes, and have a
/// valid chain. Every cluster used by the file must be physically contiguous:
/// [`PreallocatedLog`] addresses slots as `first_lba + slot`. No file is created
/// or preallocated by this function.
///
/// This is an offline model: it performs no MMIO mapping, pin/clock/power setup,
/// card discovery, or `BlockDevice` writes. [`PreallocatedLog::open`] only reads
/// the existing slots during recovery. Subsequent appends use `SdHost`'s
/// separate checked low-level write path; `SdHost`'s `BlockDevice` write hook
/// remains `WriteUnsupported`.
pub fn open_existing<T: RegisterIo>(
    host: SdHost<T>,
    partition_index: usize,
    filename: &str,
) -> Result<PreallocatedLog<SdHost<T>>, NativeLogError> {
    open_existing_inner(host, partition_index, filename, None, None)
}

/// Opens a log with an explicit recovery-scan slot limit.
pub fn open_existing_bounded<T: RegisterIo>(
    host: SdHost<T>,
    partition_index: usize,
    filename: &str,
    max_slots: u64,
) -> Result<PreallocatedLog<SdHost<T>>, NativeLogError> {
    open_existing_inner(host, partition_index, filename, Some(max_slots), None)
}

/// Opens a log only if it is exactly where Linux recorded it and slot 0 still
/// holds the marker. Nothing is written and no write permission is granted.
///
/// The partition may carry the Linux MBR type, as p3 does on the real card: it
/// was formatted as FAT32 without relabelling it. The boot sector, location and
/// marker identify the volume more strongly than that byte.
pub fn open_verified<T: RegisterIo>(
    host: SdHost<T>,
    partition_index: usize,
    filename: &str,
    expected: ExpectedLog,
) -> Result<PreallocatedLog<SdHost<T>>, NativeLogError> {
    open_existing_inner(
        host,
        partition_index,
        filename,
        Some(MAX_NATIVE_LOG_SLOTS),
        Some(expected),
    )
}

/// Permits writes to the next append slot and to no other sector.
pub fn allow_next_append<T: RegisterIo>(
    log: &mut PreallocatedLog<SdHost<T>>,
    card_rca: u16,
) -> Result<(), NativeLogError> {
    allow_appends(log, card_rca, 1)
}

/// Permits writes to exactly the next `count` append slots, which must be free.
pub fn allow_appends<T: RegisterIo>(
    log: &mut PreallocatedLog<SdHost<T>>,
    card_rca: u16,
    count: u64,
) -> Result<(), NativeLogError> {
    let slot = log.next_slot();
    if slot == 0 || count == 0 || count > log.slot_count() - slot {
        return Err(NativeLogError::LocationMismatch);
    }
    let lba = log.first_lba() + slot;
    log.device_mut()
        .allow_writes(card_rca, lba, count)
        .map_err(NativeLogError::WriteAccess)
}

fn open_existing_inner<T: RegisterIo>(
    host: SdHost<T>,
    partition_index: usize,
    filename: &str,
    max_slots: Option<u64>,
    expected: Option<ExpectedLog>,
) -> Result<PreallocatedLog<SdHost<T>>, NativeLogError> {
    if !host.is_initialized() {
        return Err(NativeLogError::NotInitialized);
    }
    let filename = filename.strip_prefix('/').unwrap_or(filename);
    short_name(filename).ok_or(NativeLogError::InvalidName)?;

    let mut fat = if expected.is_some() {
        mount_linux_typed(host, partition_index)
    } else {
        Fat32::mount_partition_at(host, partition_index)
    }
    .map_err(NativeLogError::Fat32)?;
    let geometry = *fat.geometry();
    let entry = find_root_file(&mut fat, &geometry, filename)?;
    if entry.file_size == 0 {
        return Err(NativeLogError::EmptyFile);
    }
    if entry.file_size % SECTOR_SIZE as u32 != 0 {
        return Err(NativeLogError::UnalignedFile);
    }
    let slot_count = u64::from(entry.file_size / SECTOR_SIZE as u32);
    if max_slots.is_some_and(|maximum| slot_count > maximum) {
        return Err(NativeLogError::LogTooLarge);
    }
    let (first_lba, slot_count) = validate_contiguous_chain(&mut fat, &geometry, entry)?;
    if let Some(expected) = expected {
        if (first_lba, slot_count) != (expected.first_lba, expected.slot_count) {
            return Err(NativeLogError::LocationMismatch);
        }
        let slot = read_sector(&mut fat, first_lba)?;
        let marked = decode_slot(&slot).is_some_and(|record| {
            record.run_id() == expected.marker_run_id && record.payload() == MARKER_PAYLOAD
        });
        if !marked {
            return Err(NativeLogError::MarkerMismatch);
        }
    }
    let host = fat.into_inner();
    PreallocatedLog::open(host, first_lba, slot_count).map_err(NativeLogError::Log)
}

fn mount_linux_typed<B: BlockDevice>(
    mut device: B,
    index: usize,
) -> Result<Fat32<B>, Fat32Error> {
    let mbr = read_mbr(&mut device)?;
    let partition = match mbr.entries().get(index) {
        Some(Some(entry)) if entry.partition_type() == LINUX_TYPE => {
            Partition::new(index, FAT32_TYPE, entry.start_lba(), entry.sector_count())?
        }
        _ => mbr.fat32_partition_at(index)?,
    };
    Fat32::mount_partition(device, partition)
}

/// Validates the exact chain without reading the file into a large buffer.
/// Every cluster containing file data must be physically contiguous, and the
/// chain must end at the directory entry's required cluster count. Extra
/// allocated clusters are rejected so the native slot bound also bounds FAT
/// metadata reads.
fn validate_contiguous_chain<B: BlockDevice>(
    fat: &mut Fat32<B>,
    geometry: &Fat32Geometry,
    entry: RootFileEntry,
) -> Result<(u64, u64), NativeLogError> {
    let slot_count = u64::from(entry.file_size / SECTOR_SIZE as u32);
    let sectors_per_cluster = geometry.sectors_per_cluster();
    let required_clusters = slot_count
        .checked_add(sectors_per_cluster - 1)
        .ok_or(NativeLogError::Corrupt)?
        / sectors_per_cluster;
    let first_lba = data_lba(geometry, entry.first_cluster, 0)?;
    let mut cluster = entry.first_cluster;
    let mut chain_length = 0u64;

    loop {
        if chain_length >= required_clusters {
            return Err(NativeLogError::Corrupt);
        }
        validate_cluster(geometry, cluster)?;
        if chain_length < required_clusters {
            let expected_lba = first_lba
                .checked_add(
                    chain_length
                        .checked_mul(sectors_per_cluster)
                        .ok_or(NativeLogError::Corrupt)?,
                )
                .ok_or(NativeLogError::Corrupt)?;
            if data_lba(geometry, cluster, 0)? != expected_lba {
                return Err(NativeLogError::NonContiguous);
            }
        }
        chain_length += 1;

        let next = next_cluster(fat, geometry, cluster)?;
        if next >= FAT32_EOC {
            break;
        }
        if chain_length >= required_clusters {
            return Err(NativeLogError::Corrupt);
        }
        validate_cluster(geometry, next)?;
        cluster = next;
    }

    if chain_length != required_clusters {
        return Err(NativeLogError::Corrupt);
    }
    Ok((first_lba, slot_count))
}

fn find_root_file<B: BlockDevice>(
    fat: &mut Fat32<B>,
    geometry: &Fat32Geometry,
    filename: &str,
) -> Result<RootFileEntry, NativeLogError> {
    let wanted = short_name(filename).ok_or(NativeLogError::InvalidName)?;
    let mut cluster = geometry.root_cluster();
    let mut chain_length = 0u64;

    loop {
        if chain_length >= geometry.cluster_count() {
            return Err(NativeLogError::Corrupt);
        }
        chain_length += 1;
        validate_cluster(geometry, cluster)?;

        for sector_index in 0..geometry.sectors_per_cluster() {
            let lba = data_lba(geometry, cluster, sector_index)?;
            let sector = read_sector(fat, lba)?;
            for entry in sector.chunks_exact(32) {
                if entry[0] == 0x00 {
                    return Err(NativeLogError::NotFound);
                }
                if entry[0] == 0xe5 {
                    continue;
                }
                let attributes = entry[11];
                if attributes == ATTR_LONG_NAME || attributes & ATTR_VOLUME_ID != 0 {
                    continue;
                }
                if short_name_matches(&entry[..11], &wanted) {
                    if attributes & ATTR_DIRECTORY != 0 {
                        return Err(NativeLogError::IsDirectory);
                    }
                    let high = u32::from(u16::from_le_bytes([entry[20], entry[21]]));
                    let low = u32::from(u16::from_le_bytes([entry[26], entry[27]]));
                    return Ok(RootFileEntry {
                        first_cluster: (high << 16) | low,
                        file_size: read_u32(&entry[28..32]),
                    });
                }
            }
        }

        let next = next_cluster(fat, geometry, cluster)?;
        if next >= FAT32_EOC {
            return Err(NativeLogError::NotFound);
        }
        validate_cluster(geometry, next)?;
        cluster = next;
    }
}

fn next_cluster<B: BlockDevice>(
    fat: &mut Fat32<B>,
    geometry: &Fat32Geometry,
    cluster: u32,
) -> Result<u32, NativeLogError> {
    validate_cluster(geometry, cluster)?;
    let offset = u64::from(cluster)
        .checked_mul(4)
        .ok_or(NativeLogError::Corrupt)?;
    let fat_sector = offset / SECTOR_SIZE as u64;
    if fat_sector >= geometry.fat_size_sectors() {
        return Err(NativeLogError::Corrupt);
    }
    let fat_start = geometry
        .active_fat_start_absolute_lba()
        .map_err(NativeLogError::Geometry)?;
    let lba = fat_start
        .checked_add(fat_sector)
        .ok_or(NativeLogError::Corrupt)?;
    let sector = read_sector(fat, lba)?;
    let offset = (offset % SECTOR_SIZE as u64) as usize;
    Ok(read_u32(&sector[offset..offset + 4]) & FAT32_ENTRY_MASK)
}

fn data_lba(
    geometry: &Fat32Geometry,
    cluster: u32,
    sector_index: u64,
) -> Result<u64, NativeLogError> {
    validate_cluster(geometry, cluster)?;
    if sector_index >= geometry.sectors_per_cluster() {
        return Err(NativeLogError::Corrupt);
    }
    let cluster_offset = (u64::from(cluster) - 2)
        .checked_mul(geometry.sectors_per_cluster())
        .ok_or(NativeLogError::Corrupt)?;
    let relative = geometry
        .data_start_lba()
        .checked_add(cluster_offset)
        .and_then(|value| value.checked_add(sector_index))
        .ok_or(NativeLogError::Corrupt)?;
    if relative >= geometry.volume_end_lba() {
        return Err(NativeLogError::Corrupt);
    }
    geometry
        .partition()
        .absolute_offset(relative)
        .map_err(NativeLogError::Geometry)
}

fn validate_cluster(geometry: &Fat32Geometry, cluster: u32) -> Result<(), NativeLogError> {
    let maximum = geometry
        .cluster_count()
        .checked_add(1)
        .ok_or(NativeLogError::Corrupt)?;
    if cluster < 2 || u64::from(cluster) > maximum {
        Err(NativeLogError::Corrupt)
    } else {
        Ok(())
    }
}

fn read_sector<B: BlockDevice>(fat: &mut Fat32<B>, lba: u64) -> Result<Sector, NativeLogError> {
    let mut sector = [0u8; SECTOR_SIZE];
    fat.device_mut()
        .read_sector(lba, &mut sector)
        .map_err(NativeLogError::Device)?;
    Ok(sector)
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
