use std::collections::{BTreeMap, BTreeSet};
use std::string::String;

use mantos_core::files::FileSystem;

use super::{change, find, read, Files, PcStorage, CAPACITY};

const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";
const NETWORK: &str = "/MantOS/conf/network.yml";
const PASSWORD: &str = "/MantOS/conf/password.yml";

fn normalized(path: &str) -> &str {
    path.strip_prefix('/').unwrap_or(path)
}

fn parent(path: &str) -> &str {
    normalized(path)
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent)
}

fn name(path: &str) -> &str {
    normalized(path).rsplit('/').next().unwrap_or("")
}

#[derive(Default)]
struct MockFiles {
    files: BTreeMap<String, String>,
    directories: BTreeSet<String>,
    fail_read: bool,
    fail_write: bool,
    fail_delete: bool,
    fail_list: bool,
    no_size: bool,
    reads: usize,
    writes: usize,
    deletes: usize,
}

impl MockFiles {
    fn with_file(path: &str, text: &str) -> Self {
        let mut files = Self::default();
        files.insert(path, text);
        files
    }

    fn ensure_parent(&mut self, path: &str) {
        let mut current = String::new();
        if let Some((parent, _)) = normalized(path).rsplit_once('/') {
            for component in parent.split('/') {
                if !current.is_empty() {
                    current.push('/');
                }
                current.push_str(component);
                self.directories.insert(current.clone());
            }
        }
        self.directories.insert(String::new());
    }

    fn insert(&mut self, path: &str, text: &str) {
        self.ensure_parent(path);
        self.files.insert(normalized(path).into(), text.into());
    }
}

impl FileSystem for MockFiles {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        self.list_metadata(path, &mut |name, is_dir, _, _| {
            entry(name, is_dir);
        })
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        if self.fail_list {
            return false;
        }
        let path = normalized(path);
        if !self.directories.contains(path) {
            return false;
        }
        for (file, text) in &self.files {
            if parent(file) == path {
                entry(name(file).as_bytes(), false, text.len() as u64, 0);
            }
        }
        for directory in &self.directories {
            if directory != path && parent(directory) == path {
                entry(name(directory).as_bytes(), true, 0, 0);
            }
        }
        true
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.reads += 1;
        if self.fail_read {
            return None;
        }
        let text = self.files.get(normalized(path))?;
        if text.len() > output.len() {
            return None;
        }
        output[..text.len()].copy_from_slice(text.as_bytes());
        Some(text.len())
    }

    fn read_range(&mut self, _path: &str, _offset: u64, _output: &mut [u8]) -> Option<usize> {
        None
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        if self.no_size {
            return None;
        }
        self.files
            .get(normalized(path))
            .map(|text| text.len() as u64)
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.writes += 1;
        if self.fail_write {
            return false;
        }
        let Ok(text) = core::str::from_utf8(input) else {
            return false;
        };
        self.insert(path, text);
        true
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.files.contains_key(normalized(path))
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.directories.contains(normalized(path))
    }

    fn delete(&mut self, path: &str) -> bool {
        self.deletes += 1;
        if self.fail_delete {
            return false;
        }
        self.files.remove(normalized(path)).is_some()
    }
}

#[test]
fn read_write_and_delete_delegate_to_the_filesystem() {
    let mut files = MockFiles::with_file(KEYBOARD, "layout: en\n");
    {
        let mut storage = PcStorage::new(&mut files);
        let mut output = [0; 64];
        let length = storage.read(KEYBOARD, &mut output).unwrap().unwrap();
        assert_eq!(&output[..length], b"layout: en\n");
        assert!(storage.write(KEYBOARD, b"layout: de\n"));
        assert!(storage.delete(KEYBOARD));
        assert!(!storage.delete(KEYBOARD));
    }
    assert!(!files.files.contains_key(normalized(KEYBOARD)));
    assert_eq!(files.writes, 1);
    assert_eq!(files.deletes, 2);
}

#[test]
fn missing_files_and_read_errors_are_distinguished_without_file_size() {
    let mut files = MockFiles::with_file(KEYBOARD, "layout: en\n");
    files.no_size = true;
    {
        let mut storage = PcStorage::new(&mut files);
        let mut output = [0; 64];
        assert_eq!(
            storage.read("/MantOS/conf/missing.yml", &mut output),
            Ok(None)
        );
    }

    files.fail_read = true;
    {
        let mut storage = PcStorage::new(&mut files);
        let mut output = [0; 64];
        assert_eq!(storage.read(KEYBOARD, &mut output), Err(()));
    }

    // With size metadata, a failed read is an error directly, not a missing file.
    files.no_size = false;
    {
        let mut storage = PcStorage::new(&mut files);
        let mut output = [0; 64];
        assert_eq!(storage.read(KEYBOARD, &mut output), Err(()));
    }

    files.fail_list = true;
    {
        let mut storage = PcStorage::new(&mut files);
        let mut output = [0; 64];
        assert_eq!(
            storage.read("/MantOS/conf/missing.yml", &mut output),
            Err(())
        );
    }
}

#[test]
fn oversized_input_reports_its_real_length_and_secrets_stay_hidden() {
    let text = "x".repeat(CAPACITY + 1);
    let mut files = MockFiles::with_file(NETWORK, &text);
    {
        let mut storage = PcStorage::new(&mut files);
        let mut output = [0; 8];
        assert_eq!(storage.read(NETWORK, &mut output), Ok(Some(CAPACITY + 1)));
        assert_eq!(files.reads, 0);
    }

    let mut files = MockFiles::with_file(PASSWORD, "hash: do-not-print\n");
    let mut storage = PcStorage::new(&mut files);
    let mut output = String::new();
    assert!(read(&mut storage, find("password").unwrap(), &mut output).unwrap());
    assert!(output.is_empty());
}

#[test]
fn editor_writes_and_deletes_through_the_adapter() {
    let mut files = MockFiles::with_file(KEYBOARD, "# keep\nlayout: en\n");
    {
        let mut storage = PcStorage::new(&mut files);
        change(&mut storage, &[("keyboard.layout", Some("de"))]).unwrap();
    }
    assert_eq!(files.files[normalized(KEYBOARD)], "# keep\nlayout: de\n");

    let mut files = MockFiles::with_file(NETWORK, "time: none\n");
    {
        let mut storage = PcStorage::new(&mut files);
        change(&mut storage, &[("network.time", None)]).unwrap();
    }
    assert!(!files.files.contains_key(normalized(NETWORK)));
    assert_eq!(files.deletes, 1);
}

#[test]
fn write_and_delete_failures_leave_the_mock_unchanged() {
    let mut files = MockFiles::with_file(KEYBOARD, "layout: en\n");
    files.fail_write = true;
    files.fail_delete = true;
    {
        let mut storage = PcStorage::new(&mut files);
        assert!(!storage.write(KEYBOARD, b"layout: de\n"));
        assert!(!storage.delete(KEYBOARD));
    }
    assert_eq!(files.files[normalized(KEYBOARD)], "layout: en\n");
    assert_eq!(files.writes, 1);
    assert_eq!(files.deletes, 1);
}
