//! Connects the desktop's screen-size settings to the shared settings library.

use mantos_sdk as sdk;
use mantos_settings::{Files, ScreenSize};

const FOLDERS: [&str; 2] = ["/MantOS", "/MantOS/conf"];
const PATH: &str = "/MantOS/conf/desktop.yml";

/// The SDK operations used by the desktop files adapter. Keeping this small
/// interface separate lets the host tests exercise the adapter without syscalls.
trait Platform {
    fn status(&mut self, path: &str) -> Option<sdk::FileStatus>;
    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize>;
    fn write(&mut self, path: &str, content: &[u8]) -> bool;
    fn delete(&mut self, path: &str) -> bool;
    fn is_directory(&mut self, path: &str) -> bool;
    fn make_directory(&mut self, path: &str) -> bool;
    fn entries(
        &mut self,
        path: &str,
        output: &mut [u8],
        visit: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> bool;
}

struct Sdk;

impl Platform for Sdk {
    fn status(&mut self, path: &str) -> Option<sdk::FileStatus> {
        sdk::file_status(path)
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        sdk::read_file_range(path, 0, output)
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        sdk::write_file(path, content)
    }

    fn delete(&mut self, path: &str) -> bool {
        sdk::delete_file(path)
    }

    fn is_directory(&mut self, path: &str) -> bool {
        sdk::path_is_directory(path)
    }

    fn make_directory(&mut self, path: &str) -> bool {
        sdk::make_directory(path)
    }

    fn entries(
        &mut self,
        path: &str,
        output: &mut [u8],
        visit: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> bool {
        sdk::folder_entries(path, output, visit)
    }
}

/// Adapts the SDK to the shared library's injected storage interface.
struct SdkFiles<P> {
    platform: P,
}

impl<P> SdkFiles<P> {
    fn new(platform: P) -> Self {
        Self { platform }
    }
}

impl<P: Platform> Files for SdkFiles<P> {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        let Some(status) = self.platform.status(path) else {
            // `file_status == None` also covers I/O errors. List the parent so
            // an absent file is not confused with an unreadable existing one.
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let parent = if parent.is_empty() { "/" } else { parent };
            if !self.platform.is_directory(parent) {
                return Ok(None);
            }
            let mut found = false;
            let listed =
                self.platform
                    .entries(parent, &mut [0; 512], &mut |entry, is_directory, _, _| {
                        if !is_directory && entry.eq_ignore_ascii_case(name.as_bytes()) {
                            found = true;
                        }
                    });
            return if listed && !found { Ok(None) } else { Err(()) };
        };
        let length = usize::try_from(status.size).map_err(|_| ())?;
        if length > output.len() {
            return Ok(Some(length));
        }
        self.platform.read(path, output).map(Some).ok_or(())
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        if path == PATH {
            for folder in FOLDERS {
                if !self.platform.is_directory(folder) && !self.platform.make_directory(folder) {
                    return false;
                }
            }
        }
        self.platform.write(path, content)
    }

    fn delete(&mut self, path: &str) -> bool {
        self.platform.delete(path)
    }
}

fn load_with_files(files: &mut dyn Files) -> Option<(u32, u32)> {
    mantos_settings::load_desktop(files)
        .ok()
        .flatten()
        .map(|size| (size.width, size.height))
}

/// Returns the saved width and height.
pub fn load() -> Option<(u32, u32)> {
    let mut files = SdkFiles::new(Sdk);
    load_with_files(&mut files)
}

fn save_with_files(files: &mut dyn Files, (width, height): (u32, u32)) -> bool {
    mantos_settings::save_desktop(files, ScreenSize { width, height }).is_ok()
}

/// Saves both dimensions through the shared catalog and document editor.
pub fn save(size: (u32, u32)) -> bool {
    let mut files = SdkFiles::new(Sdk);
    save_with_files(&mut files, size)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::string::String;

    use super::*;

    #[derive(Default)]
    struct Memory {
        files: BTreeMap<String, String>,
        directories: BTreeSet<String>,
        reads: usize,
        writes: usize,
        fail_read: bool,
        fail_status: bool,
        fail_write: bool,
    }

    impl Memory {
        fn new() -> Self {
            let mut memory = Self::default();
            for folder in ["/", "/MantOS", "/MantOS/conf"] {
                memory.directories.insert(folder.into());
            }
            memory
        }

        fn with(path: &str, text: &str) -> Self {
            let mut memory = Self::new();
            memory.files.insert(path.into(), text.into());
            memory
        }

        fn parent(path: &str) -> &str {
            let (parent, _) = path.rsplit_once('/').unwrap_or(("", path));
            if parent.is_empty() {
                "/"
            } else {
                parent
            }
        }
    }

    impl Platform for Memory {
        fn status(&mut self, path: &str) -> Option<sdk::FileStatus> {
            if self.fail_status {
                return None;
            }
            self.files
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(path))
                .map(|(_, text)| sdk::FileStatus {
                    size: text.len() as u64,
                    kind: 1,
                    time: 0,
                })
        }

        fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
            self.reads += 1;
            if self.fail_read {
                return None;
            }
            let text = self
                .files
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(path))?
                .1;
            if text.len() > output.len() {
                return None;
            }
            output[..text.len()].copy_from_slice(text.as_bytes());
            Some(text.len())
        }

        fn write(&mut self, path: &str, content: &[u8]) -> bool {
            self.writes += 1;
            if self.fail_write {
                return false;
            }
            self.files
                .insert(path.into(), String::from_utf8(content.to_vec()).unwrap());
            true
        }

        fn delete(&mut self, path: &str) -> bool {
            self.files.remove(path).is_some()
        }

        fn is_directory(&mut self, path: &str) -> bool {
            self.directories.contains(path)
        }

        fn make_directory(&mut self, path: &str) -> bool {
            self.directories.insert(path.into());
            true
        }

        fn entries(
            &mut self,
            path: &str,
            _output: &mut [u8],
            visit: &mut dyn FnMut(&[u8], bool, u64, u64),
        ) -> bool {
            for (file, text) in &self.files {
                if Self::parent(file) == path {
                    let name = file.rsplit('/').next().unwrap_or(file);
                    visit(name.as_bytes(), false, text.len() as u64, 0);
                }
            }
            true
        }
    }

    #[test]
    fn shared_adapter_reads_modern_and_legacy_u32_pairs() {
        let old = "# keep\r\nscreen:\r\n  width: 1920 # columns\r\n  height: 1080\r\n";
        let mut files = SdkFiles::new(Memory::with(PATH, old));
        assert_eq!(load_with_files(&mut files), Some((1920, 1080)));
        assert_eq!(files.platform.files[PATH], old);

        let mut memory = Memory::new();
        memory.files.insert(
            "/desktop.cfg".into(),
            "resolution = 4294967295 x 1\r\n".into(),
        );
        let mut files = SdkFiles::new(memory);
        assert_eq!(load_with_files(&mut files), Some((u32::MAX, 1)));

        let mut memory = Memory::with(PATH, "screen:\n  width: 799\n  height: 600\n");
        memory
            .files
            .insert("/DESKTOP.CFG".into(), "resolution=1920x1080\n".into());
        let mut files = SdkFiles::new(memory);
        assert_eq!(load_with_files(&mut files), Some((799, 600)));
        assert_eq!(files.platform.reads, 1);
    }

    #[test]
    fn shared_adapter_saves_one_valid_pair_and_preserves_source() {
        let old = "# my screen\r\nscreen:\r\n  height: '2' # rows\r\n  width: 1\r\ncolor: red\r\n";
        let new =
            "# my screen\r\nscreen:\r\n  height: 1080 # rows\r\n  width: 1920\r\ncolor: red\r\n";
        let mut files = SdkFiles::new(Memory::with(PATH, old));
        assert!(save_with_files(&mut files, (1920, 1080)));
        assert_eq!(files.platform.files[PATH], new);
        assert_eq!(files.platform.writes, 1);
        assert_eq!(load_with_files(&mut files), Some((1920, 1080)));
    }

    #[test]
    fn shared_adapter_refuses_invalid_or_incomplete_pairs_without_writing() {
        for (width, height) in [(799, 600), (1920, 599), (2561, 1080), (1920, 1601)] {
            let old = "screen:\n  width: 1000\n  height: 1000\n";
            let mut files = SdkFiles::new(Memory::with(PATH, old));
            assert!(!save_with_files(&mut files, (width, height)));
            assert_eq!(files.platform.files[PATH], old);
            assert_eq!(files.platform.writes, 0);
        }

        let old = "screen:\n  width: 1000\n";
        let mut files = SdkFiles::new(Memory::with(PATH, old));
        assert!(!save_with_files(&mut files, (1920, 1080)));
        assert_eq!(files.platform.files[PATH], old);
        assert_eq!(files.platform.writes, 0);
    }

    #[test]
    fn shared_adapter_creates_a_complete_new_document() {
        let mut files = SdkFiles::new(Memory::new());
        assert!(save_with_files(&mut files, (1280, 720)));
        assert!(files.platform.directories.contains("/MantOS/conf"));
        let text = &files.platform.files[PATH];
        assert!(text.contains("screen:"));
        assert!(text.contains("width: 1280"));
        assert!(text.contains("height: 720"));
        assert_eq!(files.platform.writes, 1);
        assert_eq!(load_with_files(&mut files), Some((1280, 720)));
    }

    #[test]
    fn sdk_adapter_distinguishes_absence_read_errors_and_oversize() {
        let mut files = SdkFiles::new(Memory::new());
        assert_eq!(files.read("/desktop.cfg", &mut [0; 32]), Ok(None));

        let old = "screen:\n  width: 1920\n  height: 1080\n";
        let mut files = SdkFiles::new(Memory::with(PATH, old));
        assert_eq!(files.read(PATH, &mut [0; 4]), Ok(Some(old.len())));
        files.platform.fail_read = true;
        assert!(files.read(PATH, &mut [0; 4096]).is_err());

        let mut files = SdkFiles::new(Memory::with(PATH, old));
        files.platform.fail_status = true;
        assert!(files.read(PATH, &mut [0; 4096]).is_err());
    }
}
