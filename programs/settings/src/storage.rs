//! PC storage adapter for the settings editor.
//!
//! The PC kernel's FAT32 filesystem implements [`FileSystem`]. This adapter
//! keeps the settings crate independent of a concrete disk and of target code.

use mantos_core::files::{file_path, FileSystem};

use super::Files;

/// Exposes a PC filesystem through the settings storage interface.
///
/// No disk is opened or written by this type; the caller supplies the mounted
/// filesystem. Replacement and power-loss behavior remain backend concerns.
pub struct PcStorage<'a> {
    files: &'a mut dyn FileSystem,
}

impl<'a> PcStorage<'a> {
    pub const fn new(files: &'a mut dyn FileSystem) -> Self {
        Self { files }
    }

    pub fn into_inner(self) -> &'a mut dyn FileSystem {
        self.files
    }

    /// `FileSystem::read` uses `None` for a missing file, an I/O error, and a
    /// short output buffer. A size query handles the last case without reading.
    /// If no size is available, listing the parent distinguishes an absent entry
    /// from an existing entry whose read failed. A failed parent listing is an
    /// error, never permission to treat a file as absent.
    fn read_missing(&mut self, path: &str) -> Result<Option<usize>, ()> {
        let path = file_path(path).map_err(|_| ())?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut found = false;
        let listed = self.files.list_metadata(parent, &mut |entry, _, _, _| {
            if entry.eq_ignore_ascii_case(name.as_bytes()) {
                found = true;
            }
        });
        if listed && !found {
            Ok(None)
        } else {
            Err(())
        }
    }
}

impl Files for PcStorage<'_> {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        if let Some(size) = self.files.file_size(path) {
            let length = usize::try_from(size).map_err(|_| ())?;
            if length > output.len() {
                // `Files::read` explicitly permits a real length larger than
                // `output`; the editor uses this to reject oversized documents.
                return Ok(Some(length));
            }
            return self.files.read(path, output).map(Some).ok_or(());
        }
        if let Some(length) = self.files.read(path, output) {
            return Ok(Some(length));
        }
        self.read_missing(path)
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        self.files.write(path, content)
    }

    fn delete(&mut self, path: &str) -> bool {
        self.files.delete(path)
    }
}
