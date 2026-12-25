//! Power-loss-safe settings transactions using an injected storage backend.
//!
//! The backend must provide atomic replacement rename and file/directory sync.
//! No concrete filesystem or disk adapter is implemented here. Two redundant
//! journals contain the old and new complete documents and their checksums.

use core::fmt;

use crate::CAPACITY;

const PATH_CAPACITY: usize = 256;
const JOURNAL_HEADER: usize = 56;
const JOURNAL_CAPACITY: usize = JOURNAL_HEADER + 2 * CAPACITY;
const MAGIC: [u8; 8] = *b"MNTOSJS1";
const VERSION: u8 = 1;
const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

/// Storage operations required for a transaction. `write_temp` must truncate an
/// existing temporary file. `atomic_rename` must atomically replace the destination.
/// Every rename/removal must be followed by `sync_directory` before it is durable.
pub trait TransactionBackend {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()>;
    fn write_temp(&mut self, path: &str, content: &[u8]) -> Result<(), ()>;
    fn sync(&mut self, path: &str) -> Result<(), ()>;
    fn atomic_rename(&mut self, from: &str, to: &str) -> Result<(), ()>;
    fn sync_directory(&mut self, directory: &str) -> Result<(), ()>;
    /// Returns `false` if the path was already absent.
    fn remove(&mut self, path: &str) -> Result<bool, ()>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransactionError {
    InvalidPath,
    InvalidDocument,
    TooLong,
    Backend,
    JournalDamaged,
    JournalConflict,
}

impl fmt::Display for TransactionError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidPath => "invalid transaction path",
            Self::InvalidDocument => "invalid new document",
            Self::TooLong => "document exceeds the transaction limit",
            Self::Backend => "transaction backend operation failed",
            Self::JournalDamaged => "both transaction journals are damaged",
            Self::JournalConflict => "transaction journals disagree",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recovery {
    NotRunning,
    Old,
    New,
}

/// A transaction or recovery operation on one settings file.
pub struct Transaction<'a> {
    backend: &'a mut dyn TransactionBackend,
}

impl<'a> Transaction<'a> {
    pub fn new(backend: &'a mut dyn TransactionBackend) -> Self {
        Self { backend }
    }

    /// Commits a complete new document, or `None` to remove the target.
    ///
    /// The new document is validated before any backend mutation. An earlier
    /// transaction is recovered first. After an error or a crash, call `recover`.
    pub fn commit(
        &mut self,
        target: &str,
        new: Option<&[u8]>,
        validate: &dyn Fn(&[u8]) -> bool,
    ) -> Result<(), TransactionError> {
        if new.is_some_and(|bytes| bytes.len() > CAPACITY) {
            return Err(TransactionError::TooLong);
        }
        if let Some(bytes) = new {
            if !validate(bytes) {
                return Err(TransactionError::InvalidDocument);
            }
        }
        let paths = Paths::new(target).ok_or(TransactionError::InvalidPath)?;
        let _ = self.recover_paths(&paths)?;

        let mut old_buffer = DocumentBuffer::new();
        let old = match read_document(self.backend, target, &mut old_buffer) {
            DocumentStatus::Missing => None,
            DocumentStatus::Present(length) => Some(&old_buffer.bytes[..length]),
            DocumentStatus::TooLong => return Err(TransactionError::TooLong),
            DocumentStatus::ReadError => return Err(TransactionError::Backend),
        };
        if old.is_some_and(|bytes| !validate(bytes)) {
            return Err(TransactionError::InvalidDocument);
        }
        let mut journal = JournalBuffer::new();
        let sequence = self.next_sequence(&paths, &mut journal)?;
        let journal_length = encode_journal(&mut journal, old, new, sequence)?;
        self.write_journals(&paths, &journal.bytes[..journal_length])?;

        match new {
            Some(bytes) => {
                self.backend
                    .write_temp(paths.data_temp.as_str(), bytes)
                    .map_err(|_| TransactionError::Backend)?;
                self.backend
                    .sync(paths.data_temp.as_str())
                    .map_err(|_| TransactionError::Backend)?;
                self.backend
                    .atomic_rename(paths.data_temp.as_str(), target)
                    .map_err(|_| TransactionError::Backend)?;
                self.backend
                    .sync_directory(paths.directory.as_str())
                    .map_err(|_| TransactionError::Backend)?;
            }
            None => {
                self.backend
                    .remove(target)
                    .map_err(|_| TransactionError::Backend)?;
                self.backend
                    .sync_directory(paths.directory.as_str())
                    .map_err(|_| TransactionError::Backend)?;
            }
        }
        self.cleanup(&paths)
    }

    /// Recovers the old or new complete version after a crash.
    ///
    /// A valid journal is required. If both journal copies are damaged or
    /// disagree, no files are changed and `JournalDamaged`/`JournalConflict`
    /// is returned instead of guessing.
    pub fn recover(&mut self, target: &str) -> Result<Recovery, TransactionError> {
        let paths = Paths::new(target).ok_or(TransactionError::InvalidPath)?;
        self.recover_paths(&paths)
    }

    fn next_sequence(
        &mut self,
        paths: &Paths,
        journal: &mut JournalBuffer,
    ) -> Result<u64, TransactionError> {
        let primary = read_journal(self.backend, paths.primary.as_str(), journal);
        let backup = read_journal(self.backend, paths.backup.as_str(), journal);
        let selected = select_journal(primary, backup)?;
        match selected {
            Some((_, info)) => info
                .sequence
                .checked_add(1)
                .ok_or(TransactionError::JournalConflict),
            None => Ok(1),
        }
    }

    fn write_journals(&mut self, paths: &Paths, bytes: &[u8]) -> Result<(), TransactionError> {
        for slot in [JournalSlot::Primary, JournalSlot::Backup] {
            self.backend
                .write_temp(paths.journal_temp.as_str(), bytes)
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .sync(paths.journal_temp.as_str())
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .atomic_rename(paths.journal_temp.as_str(), slot.path(paths).as_str())
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .sync_directory(paths.directory.as_str())
                .map_err(|_| TransactionError::Backend)?;
        }
        Ok(())
    }

    fn recover_paths(&mut self, paths: &Paths) -> Result<Recovery, TransactionError> {
        let target = paths.target.as_str();
        let mut journal = JournalBuffer::new();
        let primary = read_journal(self.backend, paths.primary.as_str(), &mut journal);
        let backup = read_journal(self.backend, paths.backup.as_str(), &mut journal);
        let Some((slot, _)) = select_journal(primary, backup)? else {
            return Ok(Recovery::NotRunning);
        };
        let selected_path = slot.path(paths);
        let info = match read_journal(self.backend, selected_path.as_str(), &mut journal) {
            JournalStatus::Valid(info) => info,
            _ => return Err(TransactionError::JournalDamaged),
        };

        let mut document = DocumentBuffer::new();
        let target_status = read_document(self.backend, target, &mut document);
        if target_status == DocumentStatus::ReadError {
            return Err(TransactionError::Backend);
        }
        if matches(
            target_status,
            &document,
            info.new_present,
            info.new_len,
            info.new_sum,
        ) {
            self.cleanup(paths)?;
            return Ok(Recovery::New);
        }
        if matches(
            target_status,
            &document,
            info.old_present,
            info.old_len,
            info.old_sum,
        ) {
            self.cleanup(paths)?;
            return Ok(Recovery::Old);
        }

        let temp_status = read_document(self.backend, paths.data_temp.as_str(), &mut document);
        if info.new_present
            && matches(
                temp_status,
                &document,
                info.new_present,
                info.new_len,
                info.new_sum,
            )
        {
            self.backend
                .atomic_rename(paths.data_temp.as_str(), target)
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .sync_directory(paths.directory.as_str())
                .map_err(|_| TransactionError::Backend)?;
            self.cleanup(paths)?;
            return Ok(Recovery::New);
        }

        if info.old_present {
            let old_start = JOURNAL_HEADER;
            let old_end = old_start + info.old_len;
            self.backend
                .write_temp(paths.data_temp.as_str(), &journal.bytes[old_start..old_end])
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .sync(paths.data_temp.as_str())
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .atomic_rename(paths.data_temp.as_str(), target)
                .map_err(|_| TransactionError::Backend)?;
            self.backend
                .sync_directory(paths.directory.as_str())
                .map_err(|_| TransactionError::Backend)?;
            self.cleanup(paths)?;
            return Ok(Recovery::Old);
        }

        if target_status != DocumentStatus::Missing {
            self.backend
                .remove(target)
                .map_err(|_| TransactionError::Backend)?;
        }
        self.backend
            .sync_directory(paths.directory.as_str())
            .map_err(|_| TransactionError::Backend)?;
        self.cleanup(paths)?;
        Ok(Recovery::Old)
    }

    fn cleanup(&mut self, paths: &Paths) -> Result<(), TransactionError> {
        for path in [&paths.data_temp, &paths.journal_temp] {
            self.backend
                .remove(path.as_str())
                .map_err(|_| TransactionError::Backend)?;
        }
        self.backend
            .sync_directory(paths.directory.as_str())
            .map_err(|_| TransactionError::Backend)?;

        let mut journal = JournalBuffer::new();
        let primary = read_journal(self.backend, paths.primary.as_str(), &mut journal);
        let backup = read_journal(self.backend, paths.backup.as_str(), &mut journal);
        let selected = select_journal(primary, backup)?;
        let Some((current, _)) = selected else {
            return Ok(());
        };
        // Keep the selected current journal until every older record is gone.
        // Deleting the current journal first could resurrect an older version.
        let older = match current {
            JournalSlot::Primary => &paths.backup,
            JournalSlot::Backup => &paths.primary,
        };
        self.backend
            .remove(older.as_str())
            .map_err(|_| TransactionError::Backend)?;
        self.backend
            .sync_directory(paths.directory.as_str())
            .map_err(|_| TransactionError::Backend)?;
        self.backend
            .remove(current.path(paths).as_str())
            .map_err(|_| TransactionError::Backend)?;
        self.backend
            .sync_directory(paths.directory.as_str())
            .map_err(|_| TransactionError::Backend)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DocumentStatus {
    Missing,
    Present(usize),
    TooLong,
    ReadError,
}

struct DocumentBuffer {
    bytes: [u8; CAPACITY + 1],
}

impl DocumentBuffer {
    const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY + 1],
        }
    }
}

fn read_document(
    backend: &mut dyn TransactionBackend,
    path: &str,
    buffer: &mut DocumentBuffer,
) -> DocumentStatus {
    match backend.read(path, &mut buffer.bytes) {
        Ok(None) => DocumentStatus::Missing,
        Ok(Some(length)) if length <= CAPACITY => DocumentStatus::Present(length),
        Ok(Some(_)) => DocumentStatus::TooLong,
        Err(()) => DocumentStatus::ReadError,
    }
}

fn matches(
    status: DocumentStatus,
    buffer: &DocumentBuffer,
    present: bool,
    length: usize,
    sum: u64,
) -> bool {
    match (status, present) {
        (DocumentStatus::Missing, false) => true,
        (DocumentStatus::Present(actual), true) => {
            actual == length && checksum(&buffer.bytes[..actual]) == sum
        }
        _ => false,
    }
}

struct JournalBuffer {
    bytes: [u8; JOURNAL_CAPACITY],
}

impl JournalBuffer {
    const fn new() -> Self {
        Self {
            bytes: [0; JOURNAL_CAPACITY],
        }
    }
}

#[derive(Clone, Copy)]
struct JournalInfo {
    sequence: u64,
    journal_sum: u64,
    old_present: bool,
    new_present: bool,
    old_len: usize,
    new_len: usize,
    old_sum: u64,
    new_sum: u64,
}

#[derive(Clone, Copy)]
enum JournalStatus {
    Missing,
    Valid(JournalInfo),
    Invalid,
    ReadError,
}

#[derive(Clone, Copy)]
enum JournalSlot {
    Primary,
    Backup,
}

impl JournalSlot {
    fn path(self, paths: &Paths) -> &PathBuf {
        match self {
            Self::Primary => &paths.primary,
            Self::Backup => &paths.backup,
        }
    }
}

fn read_journal(
    backend: &mut dyn TransactionBackend,
    path: &str,
    buffer: &mut JournalBuffer,
) -> JournalStatus {
    match backend.read(path, &mut buffer.bytes) {
        Ok(None) => JournalStatus::Missing,
        Ok(Some(length)) if length <= JOURNAL_CAPACITY => {
            match decode_journal(&buffer.bytes[..length]) {
                Some(info) => JournalStatus::Valid(info),
                None => JournalStatus::Invalid,
            }
        }
        Ok(Some(_)) => JournalStatus::Invalid,
        Err(()) => JournalStatus::ReadError,
    }
}

fn select_journal(
    primary: JournalStatus,
    backup: JournalStatus,
) -> Result<Option<(JournalSlot, JournalInfo)>, TransactionError> {
    match (primary, backup) {
        (JournalStatus::ReadError, _) | (_, JournalStatus::ReadError) => {
            Err(TransactionError::Backend)
        }
        (JournalStatus::Missing, JournalStatus::Missing) => Ok(None),
        (JournalStatus::Invalid, JournalStatus::Invalid) => Err(TransactionError::JournalDamaged),
        (JournalStatus::Valid(info), JournalStatus::Valid(other)) => {
            if info.sequence == other.sequence && info.journal_sum != other.journal_sum {
                return Err(TransactionError::JournalConflict);
            }
            if other.sequence > info.sequence {
                Ok(Some((JournalSlot::Backup, other)))
            } else {
                Ok(Some((JournalSlot::Primary, info)))
            }
        }
        (JournalStatus::Valid(info), _) => Ok(Some((JournalSlot::Primary, info))),
        (_, JournalStatus::Valid(info)) => Ok(Some((JournalSlot::Backup, info))),
        _ => Err(TransactionError::JournalDamaged),
    }
}

fn encode_journal(
    buffer: &mut JournalBuffer,
    old: Option<&[u8]>,
    new: Option<&[u8]>,
    sequence: u64,
) -> Result<usize, TransactionError> {
    let old_length = old.map_or(0, |bytes| bytes.len());
    let new_length = new.map_or(0, |bytes| bytes.len());
    if old_length > CAPACITY || new_length > CAPACITY {
        return Err(TransactionError::TooLong);
    }
    let length = JOURNAL_HEADER + old_length + new_length;
    if length > JOURNAL_CAPACITY {
        return Err(TransactionError::TooLong);
    }
    for byte in &mut buffer.bytes {
        *byte = 0;
    }
    buffer.bytes[..8].copy_from_slice(&MAGIC);
    buffer.bytes[8] = VERSION;
    buffer.bytes[9] = u8::from(old.is_some()) | (u8::from(new.is_some()) << 1);
    put_u32(&mut buffer.bytes, 12, old_length as u32);
    put_u32(&mut buffer.bytes, 16, new_length as u32);
    put_u64(&mut buffer.bytes, 20, checksum(old.unwrap_or(&[])));
    put_u64(&mut buffer.bytes, 28, checksum(new.unwrap_or(&[])));
    put_u64(&mut buffer.bytes, 44, sequence);
    if let Some(bytes) = old {
        buffer.bytes[JOURNAL_HEADER..JOURNAL_HEADER + old_length].copy_from_slice(bytes);
    }
    let new_start = JOURNAL_HEADER + old_length;
    if let Some(bytes) = new {
        buffer.bytes[new_start..new_start + new_length].copy_from_slice(bytes);
    }
    let sum = journal_checksum(&buffer.bytes[..length]);
    put_u64(&mut buffer.bytes, 36, sum);
    Ok(length)
}

fn decode_journal(bytes: &[u8]) -> Option<JournalInfo> {
    if bytes.len() < JOURNAL_HEADER || bytes.len() > JOURNAL_CAPACITY {
        return None;
    }
    if bytes[..8] != MAGIC || bytes[8] != VERSION || bytes[9] & !3 != 0 {
        return None;
    }
    if bytes[10..12].iter().any(|byte| *byte != 0)
        || bytes[52..JOURNAL_HEADER].iter().any(|byte| *byte != 0)
    {
        return None;
    }
    let old_len = get_u32(bytes, 12) as usize;
    let new_len = get_u32(bytes, 16) as usize;
    if old_len > CAPACITY || new_len > CAPACITY || JOURNAL_HEADER + old_len + new_len != bytes.len()
    {
        return None;
    }
    let old_present = bytes[9] & 1 != 0;
    let new_present = bytes[9] & 2 != 0;
    if (!old_present && old_len != 0) || (!new_present && new_len != 0) {
        return None;
    }
    let sequence = get_u64(bytes, 44);
    if sequence == 0 {
        return None;
    }
    let journal_sum = get_u64(bytes, 36);
    if journal_sum != journal_checksum(bytes) {
        return None;
    }
    let old_sum = get_u64(bytes, 20);
    let new_sum = get_u64(bytes, 28);
    let old_start = JOURNAL_HEADER;
    let new_start = old_start + old_len;
    if checksum(&bytes[old_start..new_start]) != old_sum || checksum(&bytes[new_start..]) != new_sum
    {
        return None;
    }
    Some(JournalInfo {
        sequence,
        journal_sum,
        old_present,
        new_present,
        old_len,
        new_len,
        old_sum,
        new_sum,
    })
}

fn checksum(bytes: &[u8]) -> u64 {
    hash_bytes(FNV_OFFSET, bytes)
}

fn journal_checksum(bytes: &[u8]) -> u64 {
    let hash = hash_bytes(FNV_OFFSET, &bytes[..36]);
    hash_bytes(hash, &bytes[44..])
}

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn get_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ])
}

struct PathBuf {
    bytes: [u8; PATH_CAPACITY],
    length: usize,
}

impl PathBuf {
    fn from_str(text: &str) -> Option<Self> {
        if text.len() > PATH_CAPACITY {
            return None;
        }
        let mut result = Self {
            bytes: [0; PATH_CAPACITY],
            length: text.len(),
        };
        result.bytes[..text.len()].copy_from_slice(text.as_bytes());
        Some(result)
    }

    fn append(&mut self, suffix: &str) -> Option<()> {
        let end = self.length.checked_add(suffix.len())?;
        if end > PATH_CAPACITY {
            return None;
        }
        self.bytes[self.length..end].copy_from_slice(suffix.as_bytes());
        self.length = end;
        Some(())
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }
}

struct Paths {
    target: PathBuf,
    data_temp: PathBuf,
    journal_temp: PathBuf,
    primary: PathBuf,
    backup: PathBuf,
    directory: PathBuf,
}

impl Paths {
    fn new(target: &str) -> Option<Self> {
        if target.is_empty() || target.as_bytes().contains(&0) {
            return None;
        }
        let mut data_temp = PathBuf::from_str(target)?;
        data_temp.append(".tmp")?;
        let mut journal_temp = PathBuf::from_str(target)?;
        journal_temp.append(".txn.tmp")?;
        let mut primary = PathBuf::from_str(target)?;
        primary.append(".txn")?;
        let mut backup = PathBuf::from_str(target)?;
        backup.append(".txn.bak")?;
        let parent = target
            .rfind('/')
            .map_or("/", |at| if at == 0 { "/" } else { &target[..at] });
        Some(Self {
            target: PathBuf::from_str(target)?,
            data_temp,
            journal_temp,
            primary,
            backup,
            directory: PathBuf::from_str(parent)?,
        })
    }
}
