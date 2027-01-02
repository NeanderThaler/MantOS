//! Read-only exFAT, following Microsoft's "exFAT file system specification".
//!
//! Sector 0 of the device is the boot sector of the volume, and sectors have 512
//! bytes. Names compare without regard to the case of ASCII letters; others must
//! match exactly, as the volume's up-case table is not used.

use crate::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use crate::files::{directory_path, file_path, FileError};

const END_OF_CHAIN: u32 = 0xffff_ffff;
const ENTRY_SIZE: usize = 32;
const BITMAP: u8 = 0x81;
const FILE: u8 = 0x85;
const STREAM: u8 = 0xc0;
const NAME: u8 = 0xc1;
const ATTRIBUTE_DIRECTORY: u16 = 0x10;
/// UTF-16 units of a name, and how many of them one name entry holds.
const NAME_UNITS: usize = 255;
const UNITS_PER_ENTRY: usize = 15;
const MAX_RUN_SECTORS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExFatError {
    Device(BlockError),
    Unsupported(&'static str),
    Corrupt(&'static str),
    File(FileError),
}

impl From<FileError> for ExFatError {
    fn from(error: FileError) -> Self {
        Self::File(error)
    }
}

impl From<BlockError> for ExFatError {
    fn from(error: BlockError) -> Self {
        Self::Device(error)
    }
}

/// The clusters of a file or directory.
#[derive(Clone, Copy)]
struct Chain {
    first: u32,
    /// The clusters follow each other and the FAT says nothing about them.
    contiguous: bool,
    /// Bytes, or `u64::MAX` for as far as the FAT goes.
    length: u64,
}

/// A place in a chain, so that going forward does not start over.
#[derive(Clone, Copy)]
struct Cursor {
    chain: Chain,
    cluster: u32,
    index: u64,
}

impl Cursor {
    fn new(chain: Chain) -> Self {
        Self {
            chain,
            cluster: chain.first,
            index: 0,
        }
    }
}

/// A file or directory as its entry set describes it.
#[derive(Clone, Copy)]
struct Node {
    attributes: u16,
    chain: Chain,
    /// Bytes beyond this read as zero.
    valid: u64,
    name: [u16; NAME_UNITS],
    name_length: usize,
}

impl Node {
    fn is_directory(&self) -> bool {
        self.attributes & ATTRIBUTE_DIRECTORY != 0
    }

    fn name(&self) -> &[u16] {
        &self.name[..self.name_length]
    }

    fn is_called(&self, name: &str) -> bool {
        let fold = |unit: u16| {
            if (u16::from(b'a')..=u16::from(b'z')).contains(&unit) {
                unit - 32
            } else {
                unit
            }
        };
        name.encode_utf16().map(fold).eq(self.name().iter().copied().map(fold))
    }
}

/// Collects the entries of one set.
struct Set {
    node: Node,
    /// Secondary entries still to come.
    remaining: u8,
    expected: u16,
    checksum: u16,
    stream_seen: bool,
    units: usize,
}

fn add_to_checksum(mut checksum: u16, entry: &[u8], primary: bool) -> u16 {
    for (index, &byte) in entry.iter().enumerate() {
        if !(primary && (index == 2 || index == 3)) {
            checksum = checksum.rotate_right(1).wrapping_add(u16::from(byte));
        }
    }
    checksum
}

impl Set {
    fn start(entry: &[u8]) -> Option<Self> {
        let remaining = entry[1];
        // A stream extension and at least one name entry.
        (2..=18).contains(&remaining).then(|| Self {
            node: Node {
                attributes: u16_at(entry, 4),
                chain: Chain {
                    first: 0,
                    contiguous: false,
                    length: 0,
                },
                valid: 0,
                name: [0; NAME_UNITS],
                name_length: 0,
            },
            remaining,
            expected: u16_at(entry, 2),
            checksum: add_to_checksum(0, entry, true),
            stream_seen: false,
            units: 0,
        })
    }

    /// Takes the next secondary entry. Returns `false` if the set is broken.
    fn add(&mut self, entry: &[u8]) -> bool {
        // In use, and a secondary entry.
        if entry[0] & 0xc0 != 0xc0 {
            return false;
        }
        self.checksum = add_to_checksum(self.checksum, entry, false);
        self.remaining -= 1;
        if !self.stream_seen {
            if entry[0] != STREAM {
                return false;
            }
            self.stream_seen = true;
            self.node.name_length = usize::from(entry[3]);
            self.node.valid = u64_at(entry, 8);
            self.node.chain = Chain {
                first: u32_at(entry, 20),
                contiguous: entry[1] & 2 != 0,
                length: u64_at(entry, 24),
            };
        } else if entry[0] == NAME {
            for index in 0..UNITS_PER_ENTRY {
                if self.units < self.node.name_length {
                    self.node.name[self.units] = u16_at(entry, 2 + 2 * index);
                    self.units += 1;
                }
            }
        }
        true
    }

    fn finished(&self) -> Option<Node> {
        let complete = self.checksum == self.expected
            && self.stream_seen
            && self.node.name_length != 0
            && self.units == self.node.name_length
            && self.node.valid <= self.node.chain.length;
        complete.then_some(self.node)
    }
}

pub struct ExFat<B> {
    device: B,
    active_fat: u8,
    fat_start: u64,
    heap_start: u64,
    /// Sectors of a cluster are `1 << cluster_shift`.
    cluster_shift: u32,
    cluster_count: u32,
    root: u32,
    /// The last FAT sector read, to walk chains.
    fat_lba: u64,
    fat: Sector,
}

impl<B: BlockDevice> ExFat<B> {
    pub fn mount(mut device: B) -> Result<Self, ExFatError> {
        let mut boot = [0; SECTOR_SIZE];
        device.read_sector(0, &mut boot)?;
        if &boot[3..11] != b"EXFAT   " || boot[510..512] != [0x55, 0xaa] {
            return Err(ExFatError::Corrupt("no boot sector"));
        }
        if boot[11..64].iter().any(|&byte| byte != 0) {
            return Err(ExFatError::Corrupt("boot sector"));
        }
        if boot[105] != 1 {
            return Err(ExFatError::Unsupported("file system revision"));
        }
        if boot[108] != 9 {
            return Err(ExFatError::Unsupported("sector size"));
        }
        check_boot_region(&mut device, &boot)?;
        let length = u64_at(&boot, 72);
        let fat_offset = u64::from(u32_at(&boot, 80));
        let fat_length = u64::from(u32_at(&boot, 84));
        let heap_start = u64::from(u32_at(&boot, 88));
        let cluster_count = u32_at(&boot, 92);
        let root = u32_at(&boot, 96);
        let second_fat = boot[106] & 1 != 0;
        let cluster_shift = u32::from(boot[109]);
        let fats = u64::from(boot[110]);
        let geometry_fits = cluster_shift <= 16
            && (1..=2).contains(&fats)
            && (!second_fat || fats == 2)
            && fat_offset >= 24
            && fat_length * (SECTOR_SIZE as u64 / 4) >= u64::from(cluster_count) + 2
            && heap_start >= fat_offset + fat_length * fats
            && cluster_count > 0
            && cluster_count < 0xffff_fff0
            && heap_start + (u64::from(cluster_count) << cluster_shift) <= length
            && length <= device.sector_count()
            && root >= 2
            && root - 2 < cluster_count;
        if !geometry_fits {
            return Err(ExFatError::Corrupt("geometry"));
        }
        Ok(Self {
            device,
            active_fat: u8::from(second_fat),
            fat_start: fat_offset + if second_fat { fat_length } else { 0 },
            heap_start,
            cluster_shift,
            cluster_count,
            root,
            fat_lba: 0,
            fat: [0; SECTOR_SIZE],
        })
    }

    pub fn device_mut(&mut self) -> &mut B {
        &mut self.device
    }

    pub fn sectors_per_cluster(&self) -> u64 {
        1 << self.cluster_shift
    }

    pub fn cluster_count(&self) -> u32 {
        self.cluster_count
    }

    /// Reports the name of each entry and whether it is a directory. Names longer
    /// than 256 bytes of UTF-8 are left out.
    pub fn list_metadata(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), ExFatError> {
        let directory = self.directory(path)?;
        self.scan(directory, &mut |node| {
            let mut name = [0; 256];
            let mut length = 0;
            for unit in core::char::decode_utf16(node.name().iter().copied()) {
                let character = unit.unwrap_or(core::char::REPLACEMENT_CHARACTER);
                if length + character.len_utf8() > name.len() {
                    return false;
                }
                length += character.encode_utf8(&mut name[length..]).len();
            }
            entry(&name[..length], node.is_directory(), node.chain.length, 0);
            false
        })
    }

    pub fn list(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool),
    ) -> Result<(), ExFatError> {
        self.list_metadata(path, &mut |name, is_dir, _, _| entry(name, is_dir))
    }

    pub fn is_directory(&mut self, path: &str) -> bool {
        self.directory(path).is_ok()
    }

    pub fn is_file(&mut self, path: &str) -> bool {
        self.file(path).is_ok()
    }

    /// Reads a whole file.
    pub fn file_size(&mut self, path: &str) -> Result<u64, ExFatError> {
        Ok(self.file(path)?.chain.length)
    }

    pub fn read(&mut self, path: &str, output: &mut [u8]) -> Result<usize, ExFatError> {
        let node = self.file(path)?;
        let length = usize::try_from(node.chain.length)
            .ok()
            .filter(|&length| length <= output.len())
            .ok_or(FileError::BufferTooSmall)?;
        self.read_data(&node, 0, &mut output[..length])
    }

    /// Reads from an offset until the output is full or the file ends.
    pub fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, ExFatError> {
        let node = self.file(path)?;
        self.read_data(&node, offset, output)
    }

    /// Calls `run` with the first sector and the number of sectors of each cluster
    /// of a file, in order. Returns the bytes of the file that hold written data.
    /// Fails if a cluster is not marked as used.
    pub fn runs(
        &mut self,
        path: &str,
        run: &mut dyn FnMut(u64, u64),
    ) -> Result<u64, ExFatError> {
        let node = self.file(path)?;
        let bitmap = self.bitmap()?;
        let cluster_bytes = (SECTOR_SIZE as u64) << self.cluster_shift;
        let mut cursor = Cursor::new(node.chain);
        let mut bits = Cursor::new(bitmap);
        for index in 0..node.chain.length.div_ceil(cluster_bytes) {
            let cluster = self
                .seek(&mut cursor, index)?
                .ok_or(ExFatError::Corrupt("file shorter than its size"))?;
            let bit = u64::from(cluster - 2);
            let lba = self
                .chain_sector(&mut bits, bit / (8 * SECTOR_SIZE as u64))?
                .ok_or(ExFatError::Corrupt("allocation bitmap"))?;
            let mut sector = [0; SECTOR_SIZE];
            self.device.read_sector(lba, &mut sector)?;
            if sector[(bit / 8) as usize % SECTOR_SIZE] & 1 << (bit % 8) == 0 {
                return Err(ExFatError::Corrupt("file uses a free cluster"));
            }
            run(self.cluster_sector(cluster), self.sectors_per_cluster());
        }
        Ok(node.valid)
    }

    fn read_data(
        &mut self,
        node: &Node,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, ExFatError> {
        let size = node.chain.length;
        let count = size.saturating_sub(offset).min(output.len() as u64) as usize;
        let mut cursor = Cursor::new(node.chain);
        let mut done = 0;
        while done < count {
            let position = offset + done as u64;
            let start = (position % SECTOR_SIZE as u64) as usize;
            let part = (SECTOR_SIZE - start).min(count - done);
            let full_valid_sector = start == 0
                && part == SECTOR_SIZE
                && node.valid.saturating_sub(position) >= SECTOR_SIZE as u64;
            if !full_valid_sector {
                let mut sector = [0; SECTOR_SIZE];
                if position < node.valid {
                    let lba = self
                        .chain_sector(&mut cursor, position / SECTOR_SIZE as u64)?
                        .ok_or(ExFatError::Corrupt("file shorter than its size"))?;
                    self.device.read_sector(lba, &mut sector)?;
                    let valid = (node.valid - position).min(part as u64) as usize;
                    sector[start + valid..start + part].fill(0);
                }
                output[done..done + part].copy_from_slice(&sector[start..start + part]);
                done += part;
                continue;
            }

            let index = position / SECTOR_SIZE as u64;
            let valid_sectors =
                ((node.valid - position) / SECTOR_SIZE as u64).min(MAX_RUN_SECTORS as u64);
            let maximum = ((count - done) / SECTOR_SIZE)
                .min(MAX_RUN_SECTORS)
                .min(valid_sectors as usize);
            let lba = self
                .chain_sector(&mut cursor, index)?
                .ok_or(ExFatError::Corrupt("file shorter than its size"))?;
            let mut sectors = 1;
            while sectors < maximum {
                let Some(next) = self.chain_sector(&mut cursor, index + sectors as u64)? else {
                    break;
                };
                if next.checked_sub(lba) != Some(sectors as u64) {
                    break;
                }
                sectors += 1;
            }
            let bytes = sectors * SECTOR_SIZE;
            self.device
                .read_sectors(lba, &mut output[done..done + bytes])?;
            done += bytes;
        }
        Ok(count)
    }

    fn root_chain(&self) -> Chain {
        Chain {
            first: self.root,
            contiguous: false,
            length: u64::MAX,
        }
    }

    fn directory(&mut self, path: &str) -> Result<Chain, ExFatError> {
        self.directory_result(path).map_err(|error| match error {
            FileError::NotFound => ExFatError::File(FileError::NotFound),
            FileError::InvalidPath => ExFatError::File(FileError::InvalidPath),
            FileError::NotDirectory => ExFatError::File(FileError::NotDirectory),
            FileError::Io => ExFatError::File(FileError::Io),
            FileError::Corrupt => ExFatError::Corrupt("directory"),
            _ => ExFatError::File(error),
        })
    }

    fn directory_result(&mut self, path: &str) -> Result<Chain, FileError> {
        let path = directory_path(path)?;
        let mut directory = self.root_chain();
        if !path.is_empty() {
            for component in path.split('/') {
                let node = self
                    .find(directory, component)
                    .map_err(|error| match error {
                        ExFatError::File(error) => error,
                        ExFatError::Device(_) | ExFatError::Unsupported(_) => FileError::Io,
                        ExFatError::Corrupt(_) => FileError::Corrupt,
                    })?;
                if !node.is_directory() {
                    return Err(FileError::NotDirectory);
                }
                directory = node.chain;
            }
        }
        Ok(directory)
    }

    pub(crate) fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match self.directory_result(path) {
            Ok(_) => Ok(true),
            Err(FileError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn file(&mut self, path: &str) -> Result<Node, ExFatError> {
        let path = file_path(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let directory = self.directory(parent)?;
        let node = self.find(directory, name)?;
        if node.is_directory() {
            return Err(FileError::IsDirectory.into());
        }
        Ok(node)
    }

    fn find(&mut self, directory: Chain, name: &str) -> Result<Node, ExFatError> {
        let mut found = None;
        self.scan(directory, &mut |node| {
            if node.is_called(name) {
                found = Some(*node);
            }
            found.is_some()
        })?;
        found.ok_or(FileError::NotFound.into())
    }

    /// Calls `visit` for each file and directory until it returns `true`. Entry
    /// sets with a wrong checksum are skipped.
    fn scan(
        &mut self,
        directory: Chain,
        visit: &mut dyn FnMut(&Node) -> bool,
    ) -> Result<(), ExFatError> {
        let mut set: Option<Set> = None;
        self.entries(directory, &mut |entry| {
            if let Some(current) = set.as_mut() {
                if current.add(entry) {
                    if current.remaining != 0 {
                        return false;
                    }
                    let node = current.finished();
                    set = None;
                    return node.is_some_and(|node| visit(&node));
                }
                set = None;
            }
            if entry[0] == FILE {
                set = Set::start(entry);
            }
            false
        })
    }

    /// Calls `visit` for each entry until it returns `true` or the directory ends.
    fn entries(
        &mut self,
        directory: Chain,
        visit: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), ExFatError> {
        let mut cursor = Cursor::new(directory);
        let mut index = 0;
        while let Some(lba) = self.chain_sector(&mut cursor, index)? {
            let mut sector = [0; SECTOR_SIZE];
            self.device.read_sector(lba, &mut sector)?;
            for entry in sector.chunks_exact(ENTRY_SIZE) {
                if entry[0] == 0 || visit(entry) {
                    return Ok(());
                }
            }
            index += 1;
        }
        Ok(())
    }

    /// The allocation bitmap of the active FAT.
    fn bitmap(&mut self) -> Result<Chain, ExFatError> {
        let active = self.active_fat;
        let mut bitmap = None;
        self.entries(self.root_chain(), &mut |entry| {
            if entry[0] == BITMAP && entry[1] & 1 == active {
                bitmap = Some(Chain {
                    first: u32_at(entry, 20),
                    contiguous: false,
                    length: u64_at(entry, 24),
                });
            }
            bitmap.is_some()
        })?;
        bitmap
            .filter(|bitmap| bitmap.length >= u64::from(self.cluster_count).div_ceil(8))
            .ok_or(ExFatError::Corrupt("allocation bitmap"))
    }

    fn cluster_sector(&self, cluster: u32) -> u64 {
        self.heap_start + (u64::from(cluster - 2) << self.cluster_shift)
    }

    /// The cluster at `index` of a chain, or `None` behind its end.
    fn seek(&mut self, cursor: &mut Cursor, index: u64) -> Result<Option<u32>, ExFatError> {
        let chain = cursor.chain;
        let cluster_bytes = (SECTOR_SIZE as u64) << self.cluster_shift;
        if chain.length != u64::MAX && index >= chain.length.div_ceil(cluster_bytes) {
            return Ok(None);
        }
        if index >= u64::from(self.cluster_count) {
            return Err(ExFatError::Corrupt("endless cluster chain"));
        }
        if chain.contiguous {
            cursor.cluster = u32::try_from(u64::from(chain.first) + index)
                .map_err(|_| ExFatError::Corrupt("cluster number"))?;
        } else {
            if index < cursor.index {
                *cursor = Cursor::new(chain);
            }
            while cursor.index < index {
                let next = self.fat_entry(cursor.cluster)?;
                if next == END_OF_CHAIN {
                    return Ok(None);
                }
                cursor.cluster = next;
                cursor.index += 1;
            }
            cursor.index = index;
        }
        if cursor.cluster < 2 || cursor.cluster - 2 >= self.cluster_count {
            return Err(ExFatError::Corrupt("cluster number"));
        }
        Ok(Some(cursor.cluster))
    }

    /// The sector at `index` of a chain.
    fn chain_sector(&mut self, cursor: &mut Cursor, index: u64) -> Result<Option<u64>, ExFatError> {
        let cluster = self.seek(cursor, index >> self.cluster_shift)?;
        Ok(cluster.map(|cluster| {
            self.cluster_sector(cluster) + (index & (self.sectors_per_cluster() - 1))
        }))
    }

    fn fat_entry(&mut self, cluster: u32) -> Result<u32, ExFatError> {
        if cluster < 2 || cluster - 2 >= self.cluster_count {
            return Err(ExFatError::Corrupt("cluster number"));
        }
        let lba = self.fat_start + u64::from(cluster) / (SECTOR_SIZE as u64 / 4);
        if lba != self.fat_lba {
            self.fat_lba = 0;
            self.device.read_sector(lba, &mut self.fat)?;
            self.fat_lba = lba;
        }
        Ok(u32_at(&self.fat, cluster as usize % (SECTOR_SIZE / 4) * 4))
    }
}

/// Sector 11 repeats the checksum of the eleven sectors before it.
fn check_boot_region<B: BlockDevice>(device: &mut B, boot: &Sector) -> Result<(), ExFatError> {
    let mut checksum = 0u32;
    let mut sector = *boot;
    for index in 0..11 {
        if index != 0 {
            device.read_sector(index, &mut sector)?;
        }
        for (offset, &byte) in sector.iter().enumerate() {
            // The volume flags and the fill level change while in use.
            if !(index == 0 && matches!(offset, 106 | 107 | 112)) {
                checksum = checksum.rotate_right(1).wrapping_add(u32::from(byte));
            }
        }
    }
    device.read_sector(11, &mut sector)?;
    if sector.chunks_exact(4).any(|word| word != checksum.to_le_bytes()) {
        return Err(ExFatError::Corrupt("boot checksum"));
    }
    Ok(())
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(core::array::from_fn(|i| bytes[offset + i]))
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|i| bytes[offset + i]))
}
