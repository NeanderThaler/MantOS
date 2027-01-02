//! Verified kernel-set manifests and current/fallback selection.
//!
//! This module is independent of a target filesystem. A caller supplies a
//! `KernelSetFiles` implementation or the option-based compatibility adapter;
//! all parser and verifier storage is fixed-size and `no_std`.

use crate::files::{FileError, FileSystem, RamEntryKind, RamFileSystem};
use crate::kernel_state::FOLDERS;
use crate::sha256::Sha256;
use crate::yaml::{self, Value};

pub const MAX_MODULES: usize = 8;
const VERSION_CAPACITY: usize = 40;
const NAME_CAPACITY: usize = 32;
const SET_MANIFEST_CAPACITY: usize = 512;
const MODULES_MANIFEST_CAPACITY: usize = 4096;
const IO_BUFFER: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Folder {
    Current,
    Fallback,
}

impl Folder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Fallback => "fallback",
        }
    }

    fn directory(self) -> &'static str {
        match self {
            Self::Current => "/MantOS/kernel/current",
            Self::Fallback => "/MantOS/kernel/fallback",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetError {
    NotFound,
    InvalidSlot,
    InvalidManifest,
    VersionMismatch,
    FileSetMismatch,
    SizeMismatch,
    ChecksumMismatch,
    Io,
    BufferTooSmall,
}

/// Result-based filesystem operations required by kernel-set verification.
///
/// Targets with a detailed filesystem error API can implement this trait
/// directly without changing the existing `FileSystem` interface.
pub trait KernelSetFiles {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> Result<bool, SetError>;
    fn is_directory(&mut self, path: &str) -> Result<bool, SetError>;
    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8])
        -> Result<usize, SetError>;
    fn file_size(&mut self, _path: &str) -> Result<Option<u64>, SetError> {
        Ok(None)
    }
}

/// Adapts the existing option-based API without changing its behavior.
///
/// As before, a failed read is classified through `is_file`; this fallback
/// cannot recover errors hidden by the old interface.
pub struct OptionKernelSetFiles<'a, F: FileSystem>(pub &'a mut F);

impl<F: FileSystem> KernelSetFiles for OptionKernelSetFiles<'_, F> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> Result<bool, SetError> {
        Ok(self.0.list(path, entry))
    }

    fn is_directory(&mut self, path: &str) -> Result<bool, SetError> {
        Ok(self.0.is_directory(path))
    }

    fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, SetError> {
        self.0
            .read_range(path, offset, output)
            .ok_or_else(|| read_error(self.0, path))
    }

    fn file_size(&mut self, path: &str) -> Result<Option<u64>, SetError> {
        Ok(self.0.file_size(path))
    }
}

fn set_read_error(error: FileError) -> SetError {
    match error {
        FileError::NotFound => SetError::NotFound,
        FileError::BufferTooSmall | FileError::OutputTooSmall => SetError::BufferTooSmall,
        _ => SetError::Io,
    }
}

/// Adapts the parallel result API without recovering errors from legacy
/// `Option`/`bool` return values.
pub struct FileSystemKernelSetFiles<'a, F: FileSystem>(pub &'a mut F);

impl<F: FileSystem> KernelSetFiles for FileSystemKernelSetFiles<'_, F> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> Result<bool, SetError> {
        self.0
            .list_metadata_result(path, &mut |name, is_dir, _, _| entry(name, is_dir))
            .map(|()| true)
            .map_err(set_read_error)
    }

    fn is_directory(&mut self, path: &str) -> Result<bool, SetError> {
        self.0.is_directory_result(path).map_err(set_read_error)
    }

    fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, SetError> {
        self.0
            .read_range_result(path, offset, output)
            .map_err(set_read_error)
    }

    fn file_size(&mut self, path: &str) -> Result<Option<u64>, SetError> {
        self.0.file_size_result(path).map_err(set_read_error)
    }
}

/// Detailed, allocation-free access to an in-memory RAM fixture.
pub struct RamKernelSetFiles<'fs>(pub RamFileSystem<'fs>);

impl KernelSetFiles for RamKernelSetFiles<'_> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> Result<bool, SetError> {
        let entries = self.0.list_entries(path).map_err(set_read_error)?;
        for item in entries {
            entry(
                item.name.as_bytes(),
                matches!(item.kind, RamEntryKind::Directory(_)),
            );
        }
        Ok(true)
    }

    fn is_directory(&mut self, path: &str) -> Result<bool, SetError> {
        self.0
            .list_entries(path)
            .map(|_| true)
            .or_else(|error| match error {
                FileError::NotFound => Ok(false),
                error => Err(set_read_error(error)),
            })
    }

    fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, SetError> {
        let data = self.0.open(path).map_err(set_read_error)?;
        let start = usize::try_from(offset).map_or(data.len(), |offset| offset.min(data.len()));
        let count = output.len().min(data.len() - start);
        output[..count].copy_from_slice(&data[start..start + count]);
        Ok(count)
    }

    fn file_size(&mut self, path: &str) -> Result<Option<u64>, SetError> {
        self.0
            .open(path)
            .map(|data| Some(data.len() as u64))
            .or_else(|error| match error {
                FileError::NotFound => Ok(None),
                error => Err(set_read_error(error)),
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    bytes: [u8; VERSION_CAPACITY],
    len: usize,
}

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty()
            || bytes.len() > VERSION_CAPACITY
            || !bytes[0].is_ascii_alphanumeric()
            || bytes.last() == Some(&b' ')
            || !bytes.iter().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(*byte, b'.' | b'_' | b'-' | b' ')
            })
        {
            return None;
        }
        let mut result = Self {
            bytes: [0; VERSION_CAPACITY],
            len: bytes.len(),
        };
        result.bytes[..bytes.len()].copy_from_slice(bytes);
        Some(result)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileInfo {
    pub size: u32,
    pub sha256: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleInfo {
    name: [u8; NAME_CAPACITY],
    pub size: u32,
    pub sha256: [u8; 32],
}

impl ModuleInfo {
    const EMPTY: Self = Self {
        name: [0; NAME_CAPACITY],
        size: 0,
        sha256: [0; 32],
    };

    pub fn name(&self) -> &str {
        let len = self
            .name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(NAME_CAPACITY);
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetManifest {
    pub version: Version,
    pub kernel: FileInfo,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleManifest {
    pub version: Version,
    entries: [ModuleInfo; MAX_MODULES],
    len: usize,
}

impl ModuleManifest {
    pub fn entries(&self) -> &[ModuleInfo] {
        &self.entries[..self.len]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetInfo {
    pub manifest: SetManifest,
    pub modules: ModuleManifest,
}

impl SetInfo {
    pub fn version(&self) -> &str {
        self.manifest.version.as_str()
    }
}

fn parse_name(text: &str) -> Option<[u8; NAME_CAPACITY]> {
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() >= NAME_CAPACITY
        || !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit()
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
    {
        return None;
    }
    let mut result = [0; NAME_CAPACITY];
    result[..bytes.len()].copy_from_slice(bytes);
    Some(result)
}

fn parse_size(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut value = 0u32;
    for byte in bytes {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    (value != 0).then_some(value)
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_digest(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut result = [0; 32];
    for (index, output) in result.iter_mut().enumerate() {
        *output = (hex(bytes[index * 2])? << 4) | hex(bytes[index * 2 + 1])?;
    }
    Some(result)
}

/// Parses exactly the four fields of the existing PC `set.yml` format.
pub fn parse_set_manifest(text: &str) -> Result<SetManifest, SetError> {
    let mut version = None;
    let mut kernel = false;
    let mut size = None;
    let mut digest = None;
    let result = yaml::read(text, &mut |path, value| match (path, value) {
        (["version"], Value::Text(text)) => {
            if version.is_some() {
                return false;
            }
            let Some(parsed) = Version::parse(text) else {
                return false;
            };
            version = Some(parsed);
            true
        }
        (["kernel"], Value::Text(text)) => {
            if kernel || text != "kernel.sys" {
                return false;
            }
            kernel = true;
            true
        }
        (["size"], Value::Text(text)) => {
            if size.is_some() {
                return false;
            }
            let Some(parsed) = parse_size(text) else {
                return false;
            };
            size = Some(parsed);
            true
        }
        (["sha256"], Value::Text(text)) => {
            if digest.is_some() {
                return false;
            }
            let Some(parsed) = parse_digest(text) else {
                return false;
            };
            digest = Some(parsed);
            true
        }
        _ => false,
    });
    if result.is_err() {
        return Err(SetError::InvalidManifest);
    }
    let (Some(version), Some(size), Some(digest)) = (version, size, digest) else {
        return Err(SetError::InvalidManifest);
    };
    if !kernel {
        return Err(SetError::InvalidManifest);
    }
    Ok(SetManifest {
        version,
        kernel: FileInfo {
            size,
            sha256: digest,
        },
    })
}

/// Parses the canonical nested `modules.yml` emitted by the host layout tool.
pub fn parse_modules_manifest(text: &str) -> Result<ModuleManifest, SetError> {
    let mut version = None;
    let mut entries = [ModuleInfo::EMPTY; MAX_MODULES];
    let mut len = 0;
    let mut current: Option<usize> = None;
    let mut field = 0u8;
    let mut stage = 0u8;
    let result = yaml::read(text, &mut |path, value| match (path, value) {
        (["version"], Value::Text(text)) => {
            if stage != 0 || version.is_some() {
                return false;
            }
            let Some(parsed) = Version::parse(text) else {
                return false;
            };
            version = Some(parsed);
            stage = 1;
            true
        }
        (["modules"], Value::Text("")) => {
            if stage != 1 || len != 0 {
                return false;
            }
            stage = 2;
            true
        }
        (["modules", name, "size"], Value::Text(text)) => {
            if !matches!(stage, 1 | 2) {
                return false;
            }
            let Some(parsed_name) = parse_name(name) else {
                return false;
            };
            let index = match current {
                Some(index) if entries[index].name() == *name => {
                    if field != 0 {
                        return false;
                    }
                    index
                }
                Some(_) => {
                    if field != 2
                        || len == MAX_MODULES
                        || entries[..len].iter().any(|entry| entry.name == parsed_name)
                    {
                        return false;
                    }
                    let index = len;
                    entries[index] = ModuleInfo {
                        name: parsed_name,
                        ..ModuleInfo::EMPTY
                    };
                    current = Some(index);
                    len += 1;
                    field = 0;
                    index
                }
                None => {
                    if len != 0 || len == MAX_MODULES {
                        return false;
                    }
                    let index = len;
                    entries[index] = ModuleInfo {
                        name: parsed_name,
                        ..ModuleInfo::EMPTY
                    };
                    current = Some(index);
                    len += 1;
                    field = 0;
                    index
                }
            };
            stage = 2;
            let Some(size) = parse_size(text) else {
                return false;
            };
            entries[index].size = size;
            field = 1;
            true
        }
        (["modules", name, "sha256"], Value::Text(text)) => {
            if stage != 2 {
                return false;
            }
            let Some(index) = current else { return false };
            if field != 1 || entries[index].name() != *name {
                return false;
            }
            let Some(digest) = parse_digest(text) else {
                return false;
            };
            entries[index].sha256 = digest;
            field = 2;
            true
        }
        _ => false,
    });
    if result.is_err() || stage != 2 {
        return Err(SetError::InvalidManifest);
    }
    if current.is_some_and(|_| field != 2) {
        return Err(SetError::InvalidManifest);
    }
    let Some(version) = version else {
        return Err(SetError::InvalidManifest);
    };
    Ok(ModuleManifest {
        version,
        entries,
        len,
    })
}

fn file_path<'a>(folder: &str, name: &str, output: &'a mut [u8; 128]) -> Option<&'a str> {
    let prefix = b"/MantOS/kernel/";
    let folder = folder.as_bytes();
    let name = name.as_bytes();
    let length = prefix.len() + folder.len() + 1 + name.len();
    if length > output.len() {
        return None;
    }
    output[..prefix.len()].copy_from_slice(prefix);
    let mut at = prefix.len();
    output[at..at + folder.len()].copy_from_slice(folder);
    at += folder.len();
    output[at] = b'/';
    at += 1;
    output[at..at + name.len()].copy_from_slice(name);
    core::str::from_utf8(&output[..length]).ok()
}

fn read_error<F: FileSystem>(files: &mut F, path: &str) -> SetError {
    if files.is_file(path) {
        SetError::Io
    } else {
        SetError::NotFound
    }
}

fn read_bounded<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    path: &str,
    output: &mut [u8],
) -> Result<usize, SetError> {
    let mut length = 0usize;
    loop {
        if length == output.len() {
            let mut extra = [0];
            return match files.read_range(path, length as u64, &mut extra)? {
                0 => Ok(length),
                _ => Err(SetError::BufferTooSmall),
            };
        }
        let count = files.read_range(path, length as u64, &mut output[length..])?;
        if count == 0 {
            return Ok(length);
        }
        if count > output.len() - length {
            return Err(SetError::BufferTooSmall);
        }
        length += count;
    }
}

fn verify_file<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    path: &str,
    info: FileInfo,
) -> Result<(), SetError> {
    if files
        .file_size(path)?
        .is_some_and(|size| size != u64::from(info.size))
    {
        return Err(SetError::SizeMismatch);
    }
    let mut hash = Sha256::new();
    let mut offset = 0u64;
    let mut buffer = [0u8; IO_BUFFER];
    while offset < u64::from(info.size) {
        let count = files.read_range(path, offset, &mut buffer)?;
        if count == 0 || count > buffer.len() || offset + count as u64 > u64::from(info.size) {
            return Err(SetError::SizeMismatch);
        }
        hash.update(&buffer[..count]);
        offset += count as u64;
    }
    let mut extra = [0];
    if files.read_range(path, offset, &mut extra)? != 0 {
        return Err(SetError::SizeMismatch);
    }
    if hash.finish() != info.sha256 {
        return Err(SetError::ChecksumMismatch);
    }
    Ok(())
}

fn check_file_set<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    folder: &str,
    modules: &ModuleManifest,
) -> Result<(), SetError> {
    let mut seen = [false; MAX_MODULES + 3];
    let mut count = 0usize;
    let mut valid = true;
    let mut directory_storage = [0u8; 128];
    let directory = file_path(folder, "", &mut directory_storage)
        .map(|path| path.strip_suffix('/').unwrap_or(path))
        .ok_or(SetError::InvalidSlot)?;
    if !files.list(directory, &mut |name, is_dir| {
        if is_dir {
            valid = false;
            return;
        }
        let Ok(name) = core::str::from_utf8(name) else {
            valid = false;
            return;
        };
        let index = if name == "kernel.sys" {
            0
        } else if name == "set.yml" {
            1
        } else if name == "modules.yml" {
            2
        } else {
            let Some(index) = modules
                .entries()
                .iter()
                .position(|entry| entry.name() == name)
            else {
                valid = false;
                return;
            };
            index + 3
        };
        if seen[index] {
            valid = false;
            return;
        }
        seen[index] = true;
        count = count.saturating_add(1);
    })? {
        return Err(SetError::FileSetMismatch);
    }
    let required = 3 + modules
        .entries()
        .iter()
        .filter(|entry| entry.name[0] != 0)
        .count();
    let complete = seen[..3].iter().all(|seen| *seen)
        && modules
            .entries()
            .iter()
            .enumerate()
            .all(|(index, entry)| seen[index + 3] == (entry.name[0] != 0));
    if !valid || count != required || !complete {
        return Err(SetError::FileSetMismatch);
    }
    Ok(())
}

/// Reads and verifies one complete current or fallback set.
pub fn load_set<F: FileSystem>(files: &mut F, folder: Folder) -> Result<SetInfo, SetError> {
    load_set_with(&mut OptionKernelSetFiles(files), folder)
}

/// Loads a set through detailed target-provided read errors.
pub fn load_set_with<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    folder: Folder,
) -> Result<SetInfo, SetError> {
    load_folder_with(files, folder.as_str())
}

fn read_modules_manifest<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    folder: &str,
) -> Result<ModuleManifest, SetError> {
    let mut path_storage = [0u8; 128];
    let path =
        file_path(folder, "modules.yml", &mut path_storage).ok_or(SetError::InvalidManifest)?;
    let mut bytes = [0u8; MODULES_MANIFEST_CAPACITY];
    let length = read_bounded(files, path, &mut bytes)?;
    let text = core::str::from_utf8(&bytes[..length]).map_err(|_| SetError::InvalidManifest)?;
    parse_modules_manifest(text)
}

/// The module list of one folder, for a target which does not start its kernel
/// from the folder and so needs neither `set.yml` nor `kernel.sys`.
pub fn modules_of<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    folder: Folder,
) -> Result<ModuleManifest, SetError> {
    read_modules_manifest(files, folder.as_str())
}

/// Reads a listed module into `output`, which has its listed size, and checks it.
pub fn read_module<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    folder: Folder,
    entry: &ModuleInfo,
    output: &mut [u8],
) -> Result<(), SetError> {
    let mut path_storage = [0u8; 128];
    let path = file_path(folder.as_str(), entry.name(), &mut path_storage)
        .ok_or(SetError::InvalidManifest)?;
    if output.len() != entry.size as usize {
        return Err(SetError::SizeMismatch);
    }
    match read_bounded(files, path, output) {
        Ok(length) if length == output.len() => {}
        Ok(_) | Err(SetError::BufferTooSmall) => return Err(SetError::SizeMismatch),
        Err(error) => return Err(error),
    }
    let mut hash = Sha256::new();
    hash.update(output);
    if hash.finish() != entry.sha256 {
        return Err(SetError::ChecksumMismatch);
    }
    Ok(())
}

fn load_folder_with<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    folder: &str,
) -> Result<SetInfo, SetError> {
    let mut path_storage = [0u8; 128];
    let path = file_path(folder, "set.yml", &mut path_storage).ok_or(SetError::InvalidManifest)?;
    let mut set_bytes = [0u8; SET_MANIFEST_CAPACITY];
    let length = read_bounded(files, path, &mut set_bytes)?;
    let text = core::str::from_utf8(&set_bytes[..length]).map_err(|_| SetError::InvalidManifest)?;
    let manifest = parse_set_manifest(text)?;

    let modules = read_modules_manifest(files, folder)?;
    if manifest.version != modules.version {
        return Err(SetError::VersionMismatch);
    }
    check_file_set(files, folder, &modules)?;

    let path =
        file_path(folder, "kernel.sys", &mut path_storage).ok_or(SetError::InvalidManifest)?;
    verify_file(files, path, manifest.kernel)?;
    for entry in modules.entries() {
        let path =
            file_path(folder, entry.name(), &mut path_storage).ok_or(SetError::InvalidManifest)?;
        verify_file(
            files,
            path,
            FileInfo {
                size: entry.size,
                sha256: entry.sha256,
            },
        )?;
    }
    Ok(SetInfo { manifest, modules })
}

fn slot_folder(name: &str) -> Option<&'static str> {
    FOLDERS[3..].iter().copied().find(|folder| *folder == name)
}

/// Loads and verifies the named slot `a`, `b`, `c`, or `d`.
pub fn load_slot<F: FileSystem>(files: &mut F, name: &str) -> Result<SetInfo, SetError> {
    load_slot_with(&mut OptionKernelSetFiles(files), name)
}

/// Loads a named slot through detailed target-provided read errors.
pub fn load_slot_with<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    name: &str,
) -> Result<SetInfo, SetError> {
    let folder = slot_folder(name).ok_or(SetError::InvalidSlot)?;
    load_folder_with(files, folder)
}

/// Loads and verifies slot number 3 (`a`) through 6 (`d`).
pub fn load_slot_number<F: FileSystem>(files: &mut F, number: u8) -> Result<SetInfo, SetError> {
    load_slot_number_with(&mut OptionKernelSetFiles(files), number)
}

/// Loads a numbered slot through detailed target-provided read errors.
pub fn load_slot_number_with<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    number: u8,
) -> Result<SetInfo, SetError> {
    if !(3..=6).contains(&number) {
        return Err(SetError::InvalidSlot);
    }
    load_folder_with(files, FOLDERS[number as usize])
}

/// Selects a valid current set, or fallback only when current has no entries.
/// A partial or damaged current set is an error rather than an implicit fallback.
pub fn select_set<F: FileSystem>(files: &mut F) -> Result<(Folder, SetInfo), SetError> {
    select_set_with(&mut OptionKernelSetFiles(files))
}

/// Selects a set through detailed target-provided read errors.
pub fn select_set_with<F: KernelSetFiles + ?Sized>(
    files: &mut F,
) -> Result<(Folder, SetInfo), SetError> {
    let directory = Folder::Current.directory();
    if !files.is_directory(directory)? {
        return load_set_with(files, Folder::Fallback).map(|info| (Folder::Fallback, info));
    }
    let mut present = false;
    files.list(directory, &mut |_, _| present = true)?;
    if present {
        load_set_with(files, Folder::Current).map(|info| (Folder::Current, info))
    } else {
        load_set_with(files, Folder::Fallback).map(|info| (Folder::Fallback, info))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::files::{RamEntry, RamFileSystem};
    use crate::memory_files::{PageAllocator, WithMemoryFiles};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write as _;
    use std::format;
    use std::string::{String, ToString};
    use std::vec::Vec;

    struct MockFs {
        files: BTreeMap<String, Vec<u8>>,
        directories: BTreeSet<String>,
        report_sizes: bool,
        fail_reads: bool,
    }

    impl MockFs {
        fn new() -> Self {
            let mut result = Self {
                files: BTreeMap::new(),
                directories: BTreeSet::new(),
                report_sizes: true,
                fail_reads: false,
            };
            for path in [
                "/MantOS",
                "/MantOS/kernel",
                "/MantOS/kernel/current",
                "/MantOS/kernel/fallback",
            ] {
                result.directories.insert(path.into());
            }
            result
        }

        fn add(&mut self, folder: &str, name: &str, data: &[u8]) {
            self.files
                .insert(format!("/MantOS/kernel/{folder}/{name}"), data.to_vec());
        }

        fn add_set(
            &mut self,
            folder: &str,
            version: &str,
            kernel: &[u8],
            modules: &[(&str, &[u8])],
        ) {
            let set = format!(
                "version: {version}\nkernel: kernel.sys\nsize: {}\nsha256: {}\n",
                kernel.len(),
                digest(kernel),
            );
            self.add(folder, "kernel.sys", kernel);
            self.add(folder, "set.yml", set.as_bytes());
            let mut manifest = format!("version: {version}\nmodules:\n");
            for (name, data) in modules {
                manifest.push_str(&format!(
                    "  {name}:\n    size: {}\n    sha256: {}\n",
                    data.len(),
                    digest(data),
                ));
            }
            self.add(folder, "modules.yml", manifest.as_bytes());
            for (name, data) in modules {
                self.add(folder, name, data);
            }
        }
    }

    impl FileSystem for MockFs {
        fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
            let prefix = format!("{}/", path.trim_end_matches('/'));
            let names: Vec<String> = self
                .files
                .keys()
                .filter_map(|key| {
                    key.strip_prefix(&prefix)
                        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
                        .map(str::to_string)
                })
                .collect();
            for name in names {
                entry(name.as_bytes(), false);
            }
            true
        }

        fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
            let data = self.files.get(path)?;
            if data.len() > output.len() {
                return None;
            }
            output[..data.len()].copy_from_slice(data);
            Some(data.len())
        }

        fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
            if self.fail_reads {
                return None;
            }
            let data = self.files.get(path)?;
            let start = usize::try_from(offset).ok()?.min(data.len());
            let count = output.len().min(data.len() - start);
            output[..count].copy_from_slice(&data[start..start + count]);
            Some(count)
        }

        fn file_size(&mut self, path: &str) -> Option<u64> {
            if !self.report_sizes {
                return None;
            }
            self.files.get(path).map(|data| data.len() as u64)
        }

        fn is_file(&mut self, path: &str) -> bool {
            self.files.contains_key(path)
        }

        fn is_directory(&mut self, path: &str) -> bool {
            self.directories.contains(path)
        }

        fn write(&mut self, _: &str, _: &[u8]) -> bool {
            false
        }
    }

    struct NoopAllocator;

    impl PageAllocator for NoopAllocator {
        fn allocate_page(&mut self) -> Option<*mut u8> {
            None
        }

        fn free_page(&mut self, _: *mut u8) {}

        fn total_memory(&self) -> u64 {
            4096
        }
    }

    fn file_info(data: &[u8]) -> FileInfo {
        let mut hash = Sha256::new();
        hash.update(data);
        FileInfo {
            size: data.len() as u32,
            sha256: hash.finish(),
        }
    }

    fn check_read_semantics<F: FileSystem>(files: &mut F) {
        let mut files = OptionKernelSetFiles(files);
        assert_eq!(read_bounded(&mut files, "data", &mut [0; 3]), Ok(3));
        assert_eq!(
            read_bounded(&mut files, "data", &mut [0; 2]),
            Err(SetError::BufferTooSmall)
        );
        assert_eq!(read_bounded(&mut files, "empty", &mut []), Ok(0));
        assert_eq!(
            read_bounded(&mut files, "data", &mut []),
            Err(SetError::BufferTooSmall)
        );
        assert_eq!(verify_file(&mut files, "data", file_info(b"abc")), Ok(()));
        assert_eq!(verify_file(&mut files, "empty", file_info(b"")), Ok(()));
        assert_eq!(
            read_bounded(&mut files, "missing", &mut [0; 1]),
            Err(SetError::NotFound)
        );
        assert_eq!(
            verify_file(&mut files, "missing", file_info(b"abc")),
            Err(SetError::NotFound)
        );
    }

    struct ResultFiles {
        files: BTreeMap<String, Result<Vec<u8>, SetError>>,
    }

    impl KernelSetFiles for ResultFiles {
        fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> Result<bool, SetError> {
            Ok(true)
        }

        fn is_directory(&mut self, _: &str) -> Result<bool, SetError> {
            Ok(true)
        }

        fn read_range(
            &mut self,
            path: &str,
            offset: u64,
            output: &mut [u8],
        ) -> Result<usize, SetError> {
            let data = match self.files.get(path) {
                None => return Err(SetError::NotFound),
                Some(Err(error)) => return Err(*error),
                Some(Ok(data)) => data,
            };
            let start = usize::try_from(offset)
                .ok()
                .unwrap_or(data.len())
                .min(data.len());
            let count = output.len().min(data.len() - start);
            output[..count].copy_from_slice(&data[start..start + count]);
            Ok(count)
        }
    }

    #[test]
    fn result_adapter_distinguishes_io_missing_eof_and_empty_files() {
        let mut files = ResultFiles {
            files: BTreeMap::from([
                ("data".into(), Ok(b"abc".to_vec())),
                ("empty".into(), Ok(Vec::new())),
                ("broken".into(), Err(SetError::Io)),
            ]),
        };

        assert_eq!(read_bounded(&mut files, "data", &mut [0; 8]), Ok(3));
        assert_eq!(read_bounded(&mut files, "empty", &mut []), Ok(0));
        assert_eq!(verify_file(&mut files, "empty", file_info(b"")), Ok(()));
        assert_eq!(
            read_bounded(&mut files, "missing", &mut [0; 1]),
            Err(SetError::NotFound)
        );
        assert_eq!(
            verify_file(&mut files, "missing", file_info(b"abc")),
            Err(SetError::NotFound)
        );
        assert_eq!(
            read_bounded(&mut files, "broken", &mut [0; 1]),
            Err(SetError::Io)
        );
        assert_eq!(
            verify_file(&mut files, "broken", file_info(b"abc")),
            Err(SetError::Io)
        );
    }

    fn digest(data: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(data);
        let mut result = String::new();
        for byte in hash.finish() {
            write!(&mut result, "{byte:02x}").unwrap();
        }
        result
    }

    fn populated() -> MockFs {
        let mut files = MockFs::new();
        files.add_set("current", "current-v1", b"abc", &[("a-module", b"abc")]);
        files.add_set("fallback", "fallback-v1", b"def", &[("a-module", b"ghi")]);
        files
    }

    #[test]
    fn selects_verified_current_and_fallback_only_when_current_is_absent() {
        let mut files = populated();
        let (folder, info) = select_set(&mut files).unwrap();
        assert_eq!(folder, Folder::Current);
        assert_eq!(info.version(), "current-v1");
        assert_eq!(info.modules.entries()[0].name(), "a-module");

        files
            .files
            .retain(|path, _| !path.starts_with("/MantOS/kernel/current/"));
        let (folder, info) = select_set(&mut files).unwrap();
        assert_eq!(folder, Folder::Fallback);
        assert_eq!(info.version(), "fallback-v1");
    }

    #[test]
    fn damaged_current_is_not_hidden_by_a_valid_fallback() {
        let mut files = populated();
        files
            .files
            .get_mut("/MantOS/kernel/current/a-module")
            .unwrap()[0] = b'X';
        assert_eq!(select_set(&mut files), Err(SetError::ChecksumMismatch));

        let mut files = populated();
        files.files.remove("/MantOS/kernel/current/a-module");
        assert_eq!(select_set(&mut files), Err(SetError::FileSetMismatch));
    }

    #[test]
    fn version_file_set_size_and_checksum_are_checked() {
        let mut files = populated();
        let path = "/MantOS/kernel/current/modules.yml";
        let text = String::from_utf8(files.files[path].clone())
            .unwrap()
            .replace("current-v1", "other-v1");
        files.files.insert(path.into(), text.into_bytes());
        assert_eq!(
            load_set(&mut files, Folder::Current),
            Err(SetError::VersionMismatch)
        );

        let mut files = populated();
        files.add("current", "unexpected", b"x");
        assert_eq!(
            load_set(&mut files, Folder::Current),
            Err(SetError::FileSetMismatch)
        );

        let mut files = populated();
        files.files.remove("/MantOS/kernel/current/a-module");
        assert_eq!(
            load_set(&mut files, Folder::Current),
            Err(SetError::FileSetMismatch)
        );

        let mut files = populated();
        files
            .files
            .get_mut("/MantOS/kernel/current/kernel.sys")
            .unwrap()[0] = b'X';
        assert_eq!(
            load_set(&mut files, Folder::Current),
            Err(SetError::ChecksumMismatch)
        );
    }

    #[test]
    fn multiple_and_empty_module_sets_are_verified() {
        let mut files = MockFs::new();
        files.add_set("current", "empty", b"kernel", &[]);
        let info = load_set(&mut files, Folder::Current).unwrap();
        assert_eq!(info.modules.entries().len(), 0);

        files.add_set(
            "current",
            "multi",
            b"kernel",
            &[("a-module", b"abc"), ("b-module", b"defg")],
        );
        let info = load_set(&mut files, Folder::Current).unwrap();
        assert_eq!(info.modules.entries().len(), 2);
        assert_eq!(info.modules.entries()[0].name(), "a-module");
        assert_eq!(info.modules.entries()[1].name(), "b-module");

        let sum = digest(b"abc");
        let duplicate = format!(
            "version: v1\nmodules:\n  a-module:\n    size: 3\n    sha256: {sum}\n  a-module:\n    size: 3\n    sha256: {sum}\n"
        );
        assert!(parse_modules_manifest(&duplicate).is_err());
    }

    #[test]
    fn declared_file_size_is_checked_against_the_filesystem() {
        let mut files = populated();
        let path = "/MantOS/kernel/current/set.yml";
        let text = String::from_utf8(files.files[path].clone())
            .unwrap()
            .replace("size: 3", "size: 4");
        files.files.insert(path.into(), text.into_bytes());
        assert_eq!(
            load_set(&mut files, Folder::Current),
            Err(SetError::SizeMismatch)
        );
    }

    #[test]
    fn verification_does_not_require_file_size_metadata() {
        let mut files = populated();
        files.report_sizes = false;
        assert!(load_set(&mut files, Folder::Current).is_ok());
    }

    #[test]
    fn ram_and_memory_files_have_the_same_eof_and_empty_file_semantics() {
        static ROOT: &[RamEntry] = &[RamEntry::file("data", b"abc"), RamEntry::file("empty", b"")];
        let mut ram = RamFileSystem::new(ROOT);
        check_read_semantics(&mut ram);

        let mut wrapped = WithMemoryFiles::new(Some(RamFileSystem::new(ROOT)), NoopAllocator);
        check_read_semantics(&mut wrapped);
    }

    #[test]
    fn read_errors_remain_distinct_from_missing_files() {
        let mut files = populated();
        files.report_sizes = false;
        files.fail_reads = true;
        let mut files = OptionKernelSetFiles(&mut files);
        assert_eq!(
            read_bounded(&mut files, "/MantOS/kernel/current/set.yml", &mut [0; 8]),
            Err(SetError::Io)
        );
        assert_eq!(
            verify_file(
                &mut files,
                "/MantOS/kernel/current/kernel.sys",
                file_info(b"abc"),
            ),
            Err(SetError::Io)
        );
    }

    #[test]
    fn manifest_parsers_reject_missing_duplicate_and_invalid_entries() {
        let sum = digest(b"abc");
        let valid = format!("version: v1\nmodules:\n  a-module:\n    size: 3\n    sha256: {sum}\n");
        assert!(parse_modules_manifest(&valid).is_ok());
        for invalid in [
            valid.replace("size: 3\n    sha256", "size: 3\n    size: 3\n    sha256"),
            valid.replace("a-module", "BAD"),
            valid.split("    sha256:").next().unwrap().to_string(),
            format!("version: v1\nmodules:\n  a-module:\n    sha256: {sum}\n    size: 3\n"),
        ] {
            assert!(parse_modules_manifest(&invalid).is_err(), "{invalid}");
        }

        let set = format!("version: v1\nkernel: kernel.sys\nsize: 3\nsha256: {sum}\n");
        assert!(parse_set_manifest(&set).is_ok());
        for invalid in [
            set.replace("kernel: kernel.sys", "kernel: other"),
            set.replace("size: 3\n", ""),
            set.replace("version: v1", "version: v1\nversion: v1"),
        ] {
            assert!(parse_set_manifest(&invalid).is_err(), "{invalid}");
        }
    }
}
