//! Read-only internal A/B bootstrap. No trial consumption or confirmation.

use mantos_core::{
    block::BlockDevice,
    dedicated_volume::{Dedicated, Expected, Refusal},
    fat32::Fat32,
    sha256::Sha256,
};

use crate::tab::reload;

const IMAGES: [&str; 2] = ["/MantOS/kernel/a.img", "/MantOS/kernel/b.img"];
const RECORDS: [&str; 2] = ["/MantOS/kernel/a.rec", "/MantOS/kernel/b.rec"];
const RECORD_SIZE: usize = 88;

/// Deadline is independent of UI progress; a hardware watchdog backs it up.
pub fn runtime_trial_expired(elapsed_ticks: u64, ticks_per_second: u64) -> bool {
    elapsed_ticks >= 10 * ticks_per_second
}

#[cfg(test)]
mod trial_tests {
    use super::runtime_trial_expired;

    #[test]
    fn runtime_trial_returns_at_deadline_even_if_ui_keeps_running() {
        assert!(!runtime_trial_expired(999, 100));
        assert!(runtime_trial_expired(1000, 100));
        assert!(runtime_trial_expired(1500, 100));
    }
}

#[derive(Debug)]
pub enum Failure {
    Volume(Refusal),
    ConflictingGenerations,
    NoBootableSlot,
}

/// Only a fresh entry may arm the copier. The copier transfers whole words.
pub fn handoff(trial: bool, fallback: bool, selected: &Selected) -> Option<(usize, usize)> {
    let (offset, length) = selected.kernel;
    if trial
        || fallback
        || length == 0
        || offset % 4 != 0
        || length % 4 != 0
        || selected.image_length > reload::CAPACITY
        || offset.checked_add(length)? > selected.image_length
    {
        return None;
    }
    Some((offset, length))
}

#[derive(Debug, Eq, PartialEq)]
pub struct Selected {
    /// 0 = A, 1 = B.
    pub slot: u8,
    pub generation: u64,
    pub image_length: usize,
    /// Offset and length of the checked raw kernel in the staging buffer.
    pub kernel: (usize, usize),
}

#[derive(Clone, Copy)]
struct Record {
    slot: usize,
    generation: u64,
    length: usize,
    digest: [u8; 32],
}

fn read_record<B: BlockDevice>(fs: &mut Fat32<B>, slot: usize) -> Option<Record> {
    let mut bytes = [0; RECORD_SIZE];
    if fs.file_size(RECORDS[slot]).ok()? != RECORD_SIZE as u64
        || fs.read_file(RECORDS[slot], &mut bytes).ok()? != RECORD_SIZE
        || bytes[..7] != *b"MABOOT\x01"
        || usize::from(bytes[7]) != slot
    {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(&bytes[..56]);
    if hash.finish() != bytes[56..] {
        return None;
    }
    let generation = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let length = usize::try_from(u64::from_le_bytes(bytes[16..24].try_into().ok()?)).ok()?;
    if generation == 0 || !(1..=reload::CAPACITY).contains(&length) {
        return None;
    }
    Some(Record {
        slot,
        generation,
        length,
        digest: bytes[24..56].try_into().ok()?,
    })
}

/// Read at most two bounded candidates. On error the caller must not arm or
/// use `stage`; it may contain bytes from an invalid image. There are no
/// writes, including when falling back. This does not validate runtime health.
pub fn select<B: BlockDevice>(
    disk: B,
    expected: Expected,
    stage: &mut [u8],
) -> Result<Selected, Failure> {
    select_inner(disk, expected, stage, None)
}

fn select_inner<B: BlockDevice>(
    disk: B,
    expected: Expected,
    stage: &mut [u8],
    pinned: Option<&[u8; 32]>,
) -> Result<Selected, Failure> {
    let mut fs = Dedicated::open(disk, expected)
        .and_then(Dedicated::mount_read_only)
        .map_err(Failure::Volume)?;
    let mut records = [read_record(&mut fs, 0), read_record(&mut fs, 1)];
    if let [Some(a), Some(b)] = records {
        if a.generation == b.generation {
            return Err(Failure::ConflictingGenerations);
        }

        if a.generation < b.generation {
            records.swap(0, 1);
        }
    }
    for record in records.into_iter().flatten() {
        if pinned.is_some_and(|digest| digest != &record.digest) {
            continue;
        }
        let Some(image) = stage.get_mut(..record.length) else {
            continue;
        };
        let name = IMAGES[record.slot];
        if fs.file_size(name).ok() != Some(record.length as u64)
            || fs.read_file(name, image) != Ok(record.length)
        {
            continue;
        }
        if let Ok(kernel) = reload::check(image, Some(&record.digest)) {
            let selected = Selected {
                slot: record.slot as u8,
                generation: record.generation,
                image_length: record.length,
                kernel,
            };
            if handoff(false, false, &selected).is_some() {
                return Ok(selected);
            }
        }
    }
    Err(Failure::NoBootableSlot)
}

/// Default candidate cannot start a different payload published on FAT32.
pub fn select_pinned<B: BlockDevice>(
    disk: B,
    expected: Expected,
    stage: &mut [u8],
    digest: &[u8; 32],
) -> Result<Selected, Failure> {
    select_inner(disk, expected, stage, Some(digest))
}

#[cfg(all(target_arch = "arm", feature = "emmc-bootstrap-loader"))]
pub mod tablet {
    use super::*;
    use crate::tab::{emmc::lba0, Mmio};
    use mantos_core::block::{BlockError, Sector};

    #[derive(Debug)]
    pub enum Refusal {
        Plan,
        Card,
        Budget,
        Io,
        Selection(Failure),
    }

    struct Disk {
        host: Mmio,
        sectors: u64,
        remaining: usize,
        failed: bool,
    }

    impl BlockDevice for &mut Disk {
        fn sector_count(&self) -> u64 {
            self.sectors
        }

        fn read_sector_data(&mut self, lba: u64, output: &mut Sector) -> Result<(), BlockError> {
            if self.failed || self.remaining == 0 {
                return Err(BlockError::ReadFailed);
            }
            let address = u32::try_from(lba).map_err(|_| BlockError::OutOfBounds)?;
            self.remaining -= 1;
            let mut data = [0; 512];
            if lba0::read_partition_sector(&mut self.host, address, &mut data).is_err() {
                self.failed = true;
                return Err(BlockError::ReadFailed);
            }
            *output = data;
            Ok(())
        }
    }

    /// # Safety
    /// Fresh, exclusive SM-T805 entry after the assembly takeover; no DMA,
    /// interrupts or services. `stage` must be the reserved reload buffer.
    pub unsafe fn load(plan: &[u8], stage: &mut [u8]) -> Result<Selected, Refusal> {
        // Version, capacity/start/extent, GPT wire GUIDs and LBA0 SHA-256.
        let length = if cfg!(any(
            feature = "emmc-default-loader",
            feature = "emmc-runtime-trial-loader"
        )) {
            128
        } else {
            96
        };
        if plan.len() != length || &plan[..8] != b"MABPLAN\x01" {
            return Err(Refusal::Plan);
        }
        let number = |offset| u64::from_le_bytes(plan[offset..offset + 8].try_into().unwrap());
        let expected = Expected {
            disk_sectors: number(8),
            slot: 22,
            start: number(16),
            sectors: number(24),
            type_guid: plan[32..48].try_into().unwrap(),
            partition_guid: plan[48..64].try_into().unwrap(),
        };
        if expected.disk_sectors == 0
            || expected.disk_sectors > u64::from(u32::MAX)
            || expected.type_guid == [0; 16]
            || expected.partition_guid == [0; 16]
            || plan[64..96] == [0; 32]
        {
            return Err(Refusal::Plan);
        }
        let mut disk = Disk {
            host: unsafe { Mmio::new(lba0::HOST) },
            sectors: expected.disk_sectors,
            remaining: 32_768,
            failed: false,
        };
        let mut sector = [0; 512];
        lba0::read_ext_csd(&mut disk.host, &mut sector).map_err(|_| Refusal::Io)?;
        if sector[192] != 7
            || sector[179] & 7 != 0
            || sector[61] != 0
            || u64::from(u32::from_le_bytes(sector[212..216].try_into().unwrap())) != disk.sectors
        {
            return Err(Refusal::Card);
        }
        (&mut disk)
            .read_sector(0, &mut sector)
            .map_err(|_| Refusal::Io)?;
        let mut hash = Sha256::new();
        hash.update(&sector);
        if hash.finish() != plan[64..96] {
            return Err(Refusal::Card);
        }
        let pin = plan.get(96..128).and_then(|bytes| bytes.try_into().ok());
        let result = if let Some(digest) = pin {
            select_pinned(&mut disk, expected, stage, digest)
        } else {
            select(&mut disk, expected, stage)
        };
        if disk.failed {
            return Err(Refusal::Io);
        }
        if disk.remaining == 0 {
            return Err(Refusal::Budget);
        }
        result.map_err(Refusal::Selection)
    }
}
