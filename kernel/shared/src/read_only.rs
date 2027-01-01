//! A file system of which nothing can be changed.

use crate::files::{FileError, FileSystem};

/// Passes every read on and refuses every change.
pub struct ReadOnly<F>(pub F);

impl<F: FileSystem> FileSystem for ReadOnly<F> {
    fn is_mounted(&self) -> bool {
        self.0.is_mounted()
    }

    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        self.0.list(path, entry)
    }

    fn list_metadata(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> bool {
        self.0.list_metadata(path, entry)
    }

    fn list_metadata_result(
        &mut self,
        path: &str,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64),
    ) -> Result<(), FileError> {
        self.0.list_metadata_result(path, entry)
    }

    fn folder_read(
        &mut self,
        path: &str,
        cursor: &mut u64,
        entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
    ) -> Result<(usize, bool), FileError> {
        self.0.folder_read(path, cursor, entry)
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        self.0.read(path, output)
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.0.read_range(path, offset, output)
    }

    fn read_range_result(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, FileError> {
        self.0.read_range_result(path, offset, output)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.0.file_size(path)
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        self.0.file_size_result(path)
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        self.0.file_time(path)
    }

    fn write(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        self.0.identity(path)
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.0.is_file(path)
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.0.is_directory(path)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        self.0.is_directory_result(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Changeable(u32);

    impl FileSystem for Changeable {
        fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool {
            true
        }
        fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> {
            Some(3)
        }
        fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> {
            Some(2)
        }
        fn write(&mut self, _: &str, _: &[u8]) -> bool {
            self.0 += 1;
            true
        }
        fn append(&mut self, _: &str, _: &[u8]) -> bool {
            self.0 += 1;
            true
        }
        fn delete(&mut self, _: &str) -> bool {
            self.0 += 1;
            true
        }
        fn is_file(&mut self, _: &str) -> bool {
            true
        }
        fn is_directory(&mut self, _: &str) -> bool {
            false
        }
        fn list_metadata_result(
            &mut self,
            _: &str,
            _: &mut dyn FnMut(&[u8], bool, u64, u64),
        ) -> Result<(), FileError> {
            Err(FileError::Corrupt)
        }
        fn folder_read(
            &mut self,
            _: &str,
            _: &mut u64,
            _: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool,
        ) -> Result<(usize, bool), FileError> {
            Err(FileError::NotFound)
        }
        fn read_range_result(&mut self, _: &str, _: u64, _: &mut [u8]) -> Result<usize, FileError> {
            Err(FileError::Io)
        }
        fn file_size_result(&mut self, _: &str) -> Result<Option<u64>, FileError> {
            Err(FileError::InvalidPath)
        }
        fn is_directory_result(&mut self, _: &str) -> Result<bool, FileError> {
            Err(FileError::NotDirectory)
        }
    }

    #[test]
    fn reads_pass_and_changes_do_not() {
        let mut files = ReadOnly(Changeable(0));
        assert_eq!(files.read("a", &mut []), Some(3));
        assert!(files.is_file("a"));
        assert!(!files.write("a", b"x"));
        assert!(!files.append("a", b"x"));
        assert!(!files.write_at("a", 0, b"x"));
        assert!(!files.delete("a"));
        assert!(!files.create_directory("b"));
        assert!(!files.rename("a", "b"));
        assert!(!files.set_length("a", 0));
        assert_eq!(files.0 .0, 0);
    }

    #[test]
    fn detailed_reads_keep_underlying_errors() {
        let mut files = ReadOnly(Changeable(0));
        assert_eq!(files.read_range_result("a", 0, &mut []), Err(FileError::Io));
        assert_eq!(files.file_size_result("a"), Err(FileError::InvalidPath));
        assert_eq!(
            files.list_metadata_result("a", &mut |_, _, _, _| {}),
            Err(FileError::Corrupt)
        );
        let mut cursor = 0;
        assert_eq!(
            files.folder_read("a", &mut cursor, &mut |_, _, _, _| true),
            Err(FileError::NotFound)
        );
        assert_eq!(files.is_directory_result("a"), Err(FileError::NotDirectory));
    }
}
