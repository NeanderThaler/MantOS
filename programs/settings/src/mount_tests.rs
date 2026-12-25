use std::string::String;

use mantos_core::files::FileSystem;

use super::{Files, Mount, MountError, MountGuard};

const KEYBOARD: &str = "/MantOS/conf/keyboard.yml";

#[derive(Default)]
struct MockFiles {
    text: Option<String>,
    fail_read: bool,
    fail_write: bool,
    fail_delete: bool,
}

impl MockFiles {
    fn with_text(text: &str) -> Self {
        Self {
            text: Some(text.into()),
            ..Self::default()
        }
    }
}

impl FileSystem for MockFiles {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        self.list_metadata(path, &mut |name, is_dir, _, _| {
            entry(name, is_dir);
        })
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        if !matches!(path, "" | "/" | "MantOS/conf" | "/MantOS/conf") {
            return false;
        }
        if let Some(text) = &self.text {
            entry(b"keyboard.yml", false, text.len() as u64, 0);
        }
        true
    }

    fn read(&mut self, _path: &str, output: &mut [u8]) -> Option<usize> {
        if self.fail_read {
            return None;
        }
        let text = self.text.as_ref()?;
        if text.len() > output.len() {
            return None;
        }
        output[..text.len()].copy_from_slice(text.as_bytes());
        Some(text.len())
    }

    fn read_range(&mut self, _path: &str, _offset: u64, _output: &mut [u8]) -> Option<usize> {
        None
    }

    fn file_size(&mut self, _path: &str) -> Option<u64> {
        self.text.as_ref().map(|text| text.len() as u64)
    }

    fn write(&mut self, _path: &str, input: &[u8]) -> bool {
        if self.fail_write {
            return false;
        }
        let Ok(text) = core::str::from_utf8(input) else {
            return false;
        };
        self.text = Some(text.into());
        true
    }

    fn is_file(&mut self, _path: &str) -> bool {
        self.text.is_some()
    }

    fn is_directory(&mut self, path: &str) -> bool {
        matches!(path, "" | "/" | "MantOS/conf" | "/MantOS/conf")
    }

    fn delete(&mut self, _path: &str) -> bool {
        if self.fail_delete {
            return false;
        }
        self.text.take().is_some()
    }
}

struct MockMount {
    files: MockFiles,
    mounted: bool,
    fail_acquire: bool,
    active: usize,
    releases: usize,
}

impl MockMount {
    fn with_text(text: &str) -> Self {
        Self {
            files: MockFiles::with_text(text),
            mounted: true,
            fail_acquire: false,
            active: 0,
            releases: 0,
        }
    }
}

impl Mount for MockMount {
    type Files = MockFiles;

    fn with_files<R>(
        &mut self,
        operation: impl FnOnce(&mut MockFiles) -> R,
    ) -> Result<Option<R>, MountError> {
        if self.fail_acquire {
            return Err(MountError::Failed);
        }
        if !self.mounted {
            return Ok(None);
        }
        self.active += 1;
        let result = operation(&mut self.files);
        self.active -= 1;
        self.releases += 1;
        Ok(Some(result))
    }
}

#[test]
fn mounted_guard_supports_storage_read_write_and_delete() {
    let mut mount = MockMount::with_text("layout: en\n");
    {
        let mut guard = MountGuard::new(&mut mount);
        let result = guard.with_storage(|storage| {
            let mut output = [0; 64];
            let length = storage.read(KEYBOARD, &mut output).unwrap().unwrap();
            assert_eq!(&output[..length], b"layout: en\n");
            storage.write(KEYBOARD, b"layout: de\n")
        });
        assert_eq!(result, Ok(Some(true)));
        let result = guard.with_storage(|storage| storage.delete(KEYBOARD));
        assert_eq!(result, Ok(Some(true)));
    }
    assert_eq!(mount.active, 0);
    assert_eq!(mount.releases, 2);
    assert!(mount.files.text.is_none());
}

#[test]
fn missing_mount_and_acquisition_failure_do_not_call_the_operation() {
    let mut mount = MockMount::with_text("layout: en\n");
    mount.mounted = false;
    let mut called = false;
    {
        let mut guard = MountGuard::new(&mut mount);
        let result = guard.with_storage(|_| {
            called = true;
        });
        assert_eq!(result, Ok(None));
    }
    assert!(!called);

    mount.mounted = true;
    mount.fail_acquire = true;
    {
        let mut guard = MountGuard::new(&mut mount);
        let result = guard.with_storage(|_| {
            called = true;
        });
        assert_eq!(result, Err(MountError::Failed));
    }
    assert!(!called);
    assert_eq!(mount.releases, 0);
}

#[test]
fn operation_errors_are_preserved_and_the_guard_is_released() {
    let mut mount = MockMount::with_text("layout: en\n");
    mount.files.fail_read = true;
    {
        let mut guard = MountGuard::new(&mut mount);
        let result = guard.with_storage(|storage| {
            let mut output = [0; 64];
            storage.read(KEYBOARD, &mut output)
        });
        assert_eq!(result, Ok(Some(Err(()))));
    }
    assert_eq!(mount.active, 0);
    assert_eq!(mount.releases, 1);
}

#[test]
fn unmount_after_a_guard_prevents_further_storage_access() {
    let mut mount = MockMount::with_text("layout: en\n");
    {
        let mut guard = MountGuard::new(&mut mount);
        assert!(guard
            .with_storage(|storage| storage.write(KEYBOARD, b"layout: de\n"))
            .unwrap()
            .unwrap());
    }
    mount.mounted = false;
    {
        let mut guard = MountGuard::new(&mut mount);
        assert_eq!(
            guard.with_storage(|storage| storage.delete(KEYBOARD)),
            Ok(None)
        );
    }
    assert_eq!(mount.releases, 1);
    assert_eq!(mount.files.text.as_deref(), Some("layout: de\n"));
}
