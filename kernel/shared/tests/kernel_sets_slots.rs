use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::string::String;
use std::vec::Vec;

use mantos_core::files::FileSystem;
use mantos_core::kernel_sets::{
    load_slot, load_slot_number, load_slot_number_with, modules_of, read_module, Folder,
    OptionKernelSetFiles, SetError,
};
use mantos_core::kernel_state::FOLDERS;
use mantos_core::sha256::Sha256;

struct MemoryFiles {
    files: BTreeMap<String, Vec<u8>>,
    directories: BTreeSet<String>,
}

impl MemoryFiles {
    fn new() -> Self {
        let mut directories = BTreeSet::from([
            "/MantOS".to_string(),
            "/MantOS/kernel".to_string(),
            "/MantOS/kernel/current".to_string(),
            "/MantOS/kernel/fallback".to_string(),
        ]);
        for folder in &FOLDERS[3..] {
            directories.insert(format!("/MantOS/kernel/{folder}"));
        }
        Self {
            files: BTreeMap::new(),
            directories,
        }
    }

    fn add_set(&mut self, folder: &str, version: &str, kernel: &[u8], module: &[u8]) {
        let path = |name| format!("/MantOS/kernel/{folder}/{name}");
        let set = format!(
            "version: {version}\nkernel: kernel.sys\nsize: {}\nsha256: {}\n",
            kernel.len(),
            digest(kernel),
        );
        let modules = format!(
            "version: {version}\nmodules:\n  test-module:\n    size: {}\n    sha256: {}\n",
            module.len(),
            digest(module),
        );
        self.files.insert(path("kernel.sys"), kernel.to_vec());
        self.files.insert(path("test-module"), module.to_vec());
        self.files.insert(path("set.yml"), set.into_bytes());
        self.files.insert(path("modules.yml"), modules.into_bytes());
    }

    fn path(folder: &str, name: &str) -> String {
        format!("/MantOS/kernel/{folder}/{name}")
    }
}

impl FileSystem for MemoryFiles {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        if !self.directories.contains(path) {
            return false;
        }
        let prefix = format!("{path}/");
        let names: Vec<String> = self
            .files
            .keys()
            .filter_map(|candidate| {
                candidate
                    .strip_prefix(&prefix)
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
        let data = self.files.get(path)?;
        let start = usize::try_from(offset).ok()?.min(data.len());
        let count = output.len().min(data.len() - start);
        output[..count].copy_from_slice(&data[start..start + count]);
        Some(count)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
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

fn digest(data: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(data);
    let mut result = String::new();
    for byte in hash.finish() {
        write!(&mut result, "{byte:02x}").unwrap();
    }
    result
}

fn populated() -> MemoryFiles {
    let mut files = MemoryFiles::new();
    for (index, folder) in FOLDERS[3..].iter().enumerate() {
        files.add_set(
            folder,
            &format!("slot-{}", index + 3),
            &[b'k' + index as u8],
            &[b'm' + index as u8],
        );
    }
    files
}

#[test]
fn named_and_numbered_slots_load_the_same_verified_sets() {
    let mut files = populated();
    for (index, name) in FOLDERS[3..].iter().enumerate() {
        let number = index as u8 + 3;
        let named = load_slot(&mut files, name).unwrap();
        let numbered = load_slot_number(&mut files, number).unwrap();
        assert_eq!(named.version(), format!("slot-{number}"));
        assert_eq!(numbered, named);
    }

    let detailed = load_slot_number_with(&mut OptionKernelSetFiles(&mut files), 3).unwrap();
    assert_eq!(detailed.version(), "slot-3");
}

#[test]
fn invalid_slot_identifiers_fail_before_loading() {
    let mut files = populated();
    for name in ["", "current", "fallback", "A", "aa", " e"] {
        assert_eq!(load_slot(&mut files, name), Err(SetError::InvalidSlot));
    }
    for number in [0, 1, 2, 7, 255] {
        assert_eq!(
            load_slot_number(&mut files, number),
            Err(SetError::InvalidSlot)
        );
    }
}

#[test]
fn missing_and_extra_files_are_rejected() {
    let mut files = populated();
    files.files.remove(&MemoryFiles::path("a", "test-module"));
    assert_eq!(load_slot(&mut files, "a"), Err(SetError::FileSetMismatch));

    let mut files = populated();
    files
        .files
        .insert(MemoryFiles::path("a", "unexpected"), vec![0]);
    assert_eq!(load_slot(&mut files, "a"), Err(SetError::FileSetMismatch));
}

#[test]
fn resized_kernel_and_module_files_are_rejected() {
    let mut files = populated();
    files
        .files
        .get_mut(&MemoryFiles::path("a", "kernel.sys"))
        .unwrap()
        .push(b'x');
    assert_eq!(load_slot(&mut files, "a"), Err(SetError::SizeMismatch));

    let mut files = populated();
    files
        .files
        .get_mut(&MemoryFiles::path("a", "test-module"))
        .unwrap()
        .push(b'x');
    assert_eq!(load_slot(&mut files, "a"), Err(SetError::SizeMismatch));
}

#[test]
fn damaged_kernel_and_module_checksums_are_rejected() {
    let mut files = populated();
    files
        .files
        .get_mut(&MemoryFiles::path("a", "kernel.sys"))
        .unwrap()[0] ^= 1;
    assert_eq!(load_slot(&mut files, "a"), Err(SetError::ChecksumMismatch));

    let mut files = populated();
    files
        .files
        .get_mut(&MemoryFiles::path("a", "test-module"))
        .unwrap()[0] ^= 1;
    assert_eq!(load_slot(&mut files, "a"), Err(SetError::ChecksumMismatch));
}

#[test]
fn modules_are_read_and_checked_without_a_kernel_beside_them() {
    let mut files = MemoryFiles::new();
    files.add_set("current", "v1", b"kernel", b"module");
    files.files.remove(&MemoryFiles::path("current", "kernel.sys"));
    files.files.remove(&MemoryFiles::path("current", "set.yml"));
    let path = MemoryFiles::path("current", "test-module");
    let read = |files: &mut MemoryFiles| {
        let mut files = OptionKernelSetFiles(files);
        let manifest = modules_of(&mut files, Folder::Current)?;
        let mut output = [0; 6];
        read_module(&mut files, Folder::Current, &manifest.entries()[0], &mut output)?;
        Ok(output)
    };
    assert_eq!(read(&mut files), Ok(*b"module"));
    for (content, error) in [
        (&b"modulf"[..], SetError::ChecksumMismatch),
        (b"modul", SetError::SizeMismatch),
        (b"modules", SetError::SizeMismatch),
    ] {
        files.files.insert(path.clone(), content.to_vec());
        assert_eq!(read(&mut files), Err(error));
    }
    files.files.remove(&path);
    assert_eq!(read(&mut files), Err(SetError::NotFound));
}
