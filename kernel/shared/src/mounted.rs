//! Another file system in a folder of the root, such as the memory card at `sd`.

use crate::files::{FileError, FileSystem};

/// Serves the folder `name` from a file system which is set at run time, and all
/// other paths from `inner`. Without one, everything comes from `inner`.
pub struct WithMount<F, M: FileSystem + ?Sized + 'static = dyn FileSystem> {
    pub inner: F,
    name: &'static str,
    mounted: Option<&'static mut M>,
    identity_base: u64,
    writable: bool,
}

impl<F> WithMount<F> {
    pub const fn new(inner: F, name: &'static str) -> Self {
        Self::new_typed(inner, name)
    }
}

impl<F, M: FileSystem + ?Sized + 'static> WithMount<F, M> {
    pub const fn new_typed(inner: F, name: &'static str) -> Self {
        Self {
            inner,
            name,
            mounted: None,
            identity_base: 0,
            writable: false,
        }
    }

    pub fn mount(&mut self, files: &'static mut M) {
        self.mount_with_policy(files, 0, true);
    }

    /// Offsets the mounted filesystem's file identities. The caller must
    /// reserve a disjoint range for each mount, including previous mounts.
    pub fn mount_with_policy(&mut self, files: &'static mut M, base: u64, writable: bool) {
        self.mounted = Some(files);
        self.identity_base = base;
        self.writable = writable;
    }

    pub fn unmount(&mut self) {
        self.mounted = None;
    }

    pub fn has_mount(&self) -> bool {
        self.mounted.is_some()
    }

    pub fn parts(&mut self) -> Option<(&mut F, &mut M)> {
        Some((&mut self.inner, self.mounted.as_deref_mut()?))
    }

    fn is_routed(&self, path: &str) -> bool {
        let path = path.strip_prefix('/').unwrap_or(path);
        let (first, _) = path.split_once('/').unwrap_or((path, ""));
        first.eq_ignore_ascii_case(self.name) && self.mounted.is_some()
    }

    /// The mounted file system and the path inside it, if `path` leads there.
    fn route<'a>(&mut self, path: &'a str) -> Option<(&mut M, &'a str)> {
        let path = path.strip_prefix('/').unwrap_or(path);
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        if !first.eq_ignore_ascii_case(self.name) {
            return None;
        }
        let files = self.mounted.as_deref_mut()?;
        Some((files, rest))
    }

    fn result_route<'a>(
        &mut self,
        path: &'a str,
    ) -> Result<Option<(&mut M, &'a str)>, FileError> {
        let path = path.strip_prefix('/').unwrap_or(path);
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        if !first.eq_ignore_ascii_case(self.name) {
            return Ok(None);
        }
        if rest.starts_with('/') {
            return Err(FileError::InvalidPath);
        }
        match self.mounted.as_deref_mut() {
            Some(files) => Ok(Some((files, rest))),
            None => Ok(None),
        }
    }
}

impl<F: FileSystem, M: FileSystem + ?Sized + 'static> FileSystem for WithMount<F, M> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        if let Some((files, rest)) = self.route(path) {
            return files.list(rest, entry);
        }
        if matches!(path, "" | "/")
            && self.mounted.as_ref().is_some_and(|files| files.is_mounted())
        {
            let name = self.name.as_bytes();
            let listed = self.inner.list(path, &mut |other, is_directory| {
                if !other.eq_ignore_ascii_case(name) {
                    entry(other, is_directory);
                }
            });
            entry(name, true);
            return listed;
        }
        self.inner.list(path, entry)
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        if let Some((files, rest)) = self.result_route(path)? {
            return files.list_metadata_result(rest, entry);
        }
        if matches!(path, "" | "/")
            && self.mounted.as_ref().is_some_and(|files| files.is_mounted())
        {
            let name = self.name.as_bytes();
            let result =
                self.inner
                    .list_metadata_result(path, &mut |other, is_directory, size, time| {
                        if !other.eq_ignore_ascii_case(name) {
                            entry(other, is_directory, size, time);
                        }
                    });
            entry(name, true, 0, 0);
            return result;
        }
        self.inner.list_metadata_result(path, entry)
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        if let Some((files, rest)) = self.route(path) {
            return files.folder_read(rest, cursor, entry);
        }
        let mounted = matches!(path, "" | "/")
            && self.mounted.as_ref().is_some_and(|files| files.is_mounted());
        if !mounted {
            return self.inner.folder_read(path, cursor, entry);
        }
        if *cursor == crate::files::FOLDER_END {
            return Ok((0, false));
        }
        let name = self.name.as_bytes();
        if *cursor == crate::files::folder_mount_cursor(name[0]) {
            return if entry(name, true, 0, 0) {
                *cursor = crate::files::FOLDER_END;
                Ok((1, false))
            } else {
                Err(FileError::OutputTooSmall)
            };
        }
        let mut count = 0usize;
        let result = self.inner.folder_read(path, cursor, &mut |other, is_dir, size, time| {
            if other.eq_ignore_ascii_case(name) {
                return true;
            }
            if entry(other, is_dir, size, time) {
                count += 1;
                true
            } else {
                false
            }
        });
        let (_, full) = result?;
        if full {
            return Ok((count, true));
        }
        if entry(name, true, 0, 0) {
            *cursor = crate::files::FOLDER_END;
            Ok((count + 1, false))
        } else {
            *cursor = crate::files::folder_mount_cursor(name[0]);
            if count == 0 {
                Err(FileError::OutputTooSmall)
            } else {
                Ok((count, true))
            }
        }
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        match self.route(path) {
            Some((files, rest)) => files.read(rest, output),
            None => self.inner.read(path, output),
        }
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.read_range_result(path, offset, output).ok()
    }

    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        match self.result_route(path)? {
            Some((files, rest)) => files.read_range_result(rest, offset, output),
            None => self.inner.read_range_result(path, offset, output),
        }
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        match self.result_route(path)? {
            Some((files, rest)) => files.file_size_result(rest),
            None => self.inner.file_size_result(path),
        }
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        match self.route(path) {
            Some((files, rest)) => files.file_time(rest),
            None => self.inner.file_time(path),
        }
    }

    fn set_time(&mut self, time: u64) {
        self.inner.set_time(time);
        if let Some(files) = self.mounted.as_deref_mut() {
            files.set_time(time);
        }
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        let writable = self.writable;
        match self.route(path) {
            Some((files, rest)) => writable && files.write(rest, input),
            None => self.inner.write(path, input),
        }
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        let writable = self.writable;
        match self.route(path) {
            Some((files, rest)) => writable && files.append(rest, input),
            None => self.inner.append(path, input),
        }
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        let writable = self.writable;
        match self.route(path) {
            Some((files, rest)) => writable && files.write_at(rest, offset, input),
            None => self.inner.write_at(path, offset, input),
        }
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        let base = self.identity_base;
        match self.route(path) {
            Some((files, rest)) => files.identity(rest)?.checked_add(base),
            None => self.inner.identity(path),
        }
    }

    fn is_file(&mut self, path: &str) -> bool {
        match self.route(path) {
            Some((files, rest)) => files.is_file(rest),
            None => self.inner.is_file(path),
        }
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        match self.result_route(path)? {
            Some((files, rest)) => files.is_directory_result(rest),
            None => self.inner.is_directory_result(path),
        }
    }

    fn create_directory(&mut self, path: &str) -> bool {
        let writable = self.writable;
        match self.route(path) {
            Some((files, rest)) => writable && files.create_directory(rest),
            None => self.inner.create_directory(path),
        }
    }

    fn delete(&mut self, path: &str) -> bool {
        let writable = self.writable;
        match self.route(path) {
            Some((files, rest)) => writable && files.delete(rest),
            None => self.inner.delete(path),
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        let from_routed = self.is_routed(from);
        if from_routed != self.is_routed(to) {
            return false;
        }
        if from_routed {
            if !self.writable {
                return false;
            }
            let path = to.strip_prefix('/').unwrap_or(to);
            let destination = path.split_once('/').map_or("", |(_, rest)| rest);
            return match self.route(from) {
                Some((files, source)) => files.rename(source, destination),
                None => false,
            };
        }
        self.inner.rename(from, to)
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        let writable = self.writable;
        match self.route(path) {
            Some((files, rest)) => writable && files.set_length(rest, length),
            None => self.inner.set_length(path, length),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::boxed::Box;
    use std::vec::Vec;

    use super::*;
    use crate::files::{example_image, RamEntry, RamFileSystem};

    static CARD: [RamEntry; 1] = [RamEntry::file("card.txt", b"card")];

    #[test]
    fn the_folder_appears_once_it_is_mounted() {
        let mut files = WithMount::new(example_image(), "sd");
        assert!(!files.is_directory("/sd"));
        files.mount(Box::leak(Box::new(RamFileSystem::new(&CARD))));
        assert!(files.is_directory("/sd") && files.is_file("/SD/card.txt"));
        assert!(!files.is_file("card.txt") && files.is_file("hello.txt"));
        let mut names = Vec::new();
        assert!(files.list("/", &mut |name, _| names.push(name.to_vec())));
        assert_eq!(names.last(), Some(&b"sd".to_vec()));
    }

    #[test]
    fn mount_policy_blocks_mutations_and_changes_file_identity_on_remount() {
        let mut files = WithMount::new(example_image(), "sata");
        struct Fixture;
        impl FileSystem for Fixture {
            fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool { false }
            fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> { None }
            fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> { None }
            fn is_file(&mut self, _: &str) -> bool { true }
            fn is_directory(&mut self, _: &str) -> bool { false }
            fn identity(&mut self, _: &str) -> Option<u64> { Some(7) }
            fn write(&mut self, _: &str, _: &[u8]) -> bool { panic!("read-only write reached volume") }
            fn delete(&mut self, _: &str) -> bool { panic!("read-only delete reached volume") }
        }
        files.mount_with_policy(Box::leak(Box::new(Fixture)), 100, false);
        assert!(!files.write("/SATA/test", b"blocked"));
        assert!(!files.delete("/sata/test"));
        assert_eq!(files.identity("/sata/test"), Some(107));
        files.unmount();
        assert_eq!(files.identity("/sata/test"), None);
        files.mount_with_policy(Box::leak(Box::new(Fixture)), 200, true);
        assert_eq!(files.identity("/sata/test"), Some(207));
    }
}
