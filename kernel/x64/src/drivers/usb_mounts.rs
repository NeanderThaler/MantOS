//! The PC `/usb` namespace, published after all boot-time probes finish.

use core::fmt::{self, Write};
use core::mem::MaybeUninit;
use mantos_core::files::{FileError, FileSystem, FOLDER_END};
use mantos_core::partition::MBR_PARTITION_COUNT;

struct Name {
    bytes: [u8; 16], // "port" + u32 decimal + "_" + MBR slot
    len: usize,
}

impl Write for Name {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.len + text.len();
        self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl Name {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap()
    }
}

struct Volume<F> {
    name: Name,
    single: bool,
    writable: bool,
    files: F,
}

pub struct Mounts<F, const N: usize> {
    volumes: [[Option<Volume<F>>; MBR_PARTITION_COUNT]; N],
    legacy: Option<(usize, usize)>,
}

impl<F, const N: usize> Mounts<F, N> {
    #[cfg(test)]
    fn new() -> Self {
        Self { volumes: [const { [const { None }; MBR_PARTITION_COUNT] }; N], legacy: None }
    }

    /// Initialize zero-file storage in place, without putting the table in the
    /// boot image or constructing a full table on the kernel stack.
    pub fn initialize(storage: &mut MaybeUninit<Self>) -> &mut Self {
        let table = storage.as_mut_ptr();
        // SAFETY: Both fields, including every array entry, are initialized
        // before forming a reference. No existing table is overwritten.
        unsafe {
            let entries = core::ptr::addr_of_mut!((*table).volumes).cast::<Option<Volume<F>>>();
            for index in 0..N * MBR_PARTITION_COUNT {
                entries.add(index).write(None);
            }
            core::ptr::addr_of_mut!((*table).legacy).write(None);
            storage.assume_init_mut()
        }
    }

    pub fn insert(&mut self, disk: usize, port: u32, slot: usize, single: bool, files: F) {
        let mut name = Name { bytes: [0; 16], len: 0 };
        write!(name, "port{port}_{}", slot + 1).unwrap();
        self.volumes[disk][slot] = Some(Volume { name, single, writable: false, files });
    }

    pub fn has_files(&self) -> bool {
        self.volumes.iter().flatten().any(Option::is_some)
    }

    pub fn for_each_name(&self, mut entry: impl FnMut(&str, bool)) {
        for volume in self.volumes.iter().flatten().flatten() {
            entry(volume.name.as_str(), volume.writable);
        }
    }

    /// Only the unambiguous old layout gets the flat path.
    pub fn select_legacy(&mut self) -> bool {
        let mut entries = self.volumes.iter().flatten().enumerate().filter_map(|(index, volume)| {
            Some((index / MBR_PARTITION_COUNT, index % MBR_PARTITION_COUNT, volume.as_ref()?.single))
        });
        let Some((disk, slot, single)) = entries.next() else { return false };
        if !single || entries.next().is_some() {
            return false;
        }
        self.legacy = Some((disk, slot));
        true
    }

    pub fn configure_writes(&mut self, mut enable: impl FnMut(&mut F) -> bool) {
        for volume in self.volumes.iter_mut().flatten().flatten() {
            volume.writable = enable(&mut volume.files);
        }
    }

    pub(crate) fn visit_volumes(&mut self, mut visit: impl FnMut(&mut F)) {
        for volume in self.volumes.iter_mut().flatten().flatten() {
            visit(&mut volume.files);
        }
    }

    pub(crate) fn installer_volume(&mut self, name: &str) -> Option<&mut F> {
        let ((disk, slot), rest) = self.locate(name).ok()?;
        let volume = self.volumes[disk][slot].as_mut()?;
        (self.legacy.is_none() && rest.is_empty() && volume.writable).then_some(&mut volume.files)
    }

    fn write_route<'a>(&mut self, path: &'a str) -> Option<(&mut F, &'a str)> {
        let ((disk, slot), rest) = self.locate(path).ok()?;
        let volume = self.volumes[disk][slot].as_mut()?;
        (volume.writable && !rest.is_empty()).then_some((&mut volume.files, rest))
    }

    fn root(&self, path: &str) -> bool {
        self.legacy.is_none() && path.is_empty()
    }

    fn route<'a>(&mut self, path: &'a str) -> Result<(&mut F, &'a str, usize), FileError> {
        let ((disk, slot), rest) = self.locate(path)?;
        let volume = self.volumes[disk][slot].as_mut().ok_or(FileError::NotFound)?;
        Ok((&mut volume.files, rest, disk))
    }

    fn locate<'a>(&self, path: &'a str) -> Result<((usize, usize), &'a str), FileError> {
        if let Some((disk, slot)) = self.legacy {
            return Ok(((disk, slot), path));
        }
        let (name, rest) = path.split_once('/').unwrap_or((path, ""));
        if rest.starts_with('/') || name.is_empty() {
            return Err(FileError::InvalidPath);
        }
        for (disk, entries) in self.volumes.iter().enumerate() {
            for (slot, volume) in entries.iter().enumerate() {
                if volume.as_ref().is_some_and(|volume| name.eq_ignore_ascii_case(volume.name.as_str())) {
                    return Ok(((disk, slot), rest));
                }
            }
        }
        Err(FileError::NotFound)
    }
}

#[cfg(test)]
mod tests {
        use super::*;
        use mantos_core::files::{RamEntry, RamFileSystem};

        static FIRST: [RamEntry; 1] = [RamEntry::file("same", b"one")];
        static SECOND: [RamEntry; 1] = [RamEntry::file("same", b"two")];

        #[test]
        fn device_write_capability_controls_mutations_and_rename_stays_on_one_volume() {
            struct Writable(bool);
            impl FileSystem for Writable {
                fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool { false }
                fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> { None }
                fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> { None }
                fn is_file(&mut self, _: &str) -> bool { false }
                fn is_directory(&mut self, _: &str) -> bool { false }
                fn write(&mut self, path: &str, _: &[u8]) -> bool { path == "same" }
                fn rename(&mut self, from: &str, to: &str) -> bool { from == "same" && to == "new" }
            }
            for (single, can_write) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut mounts = Mounts::<_, 2>::new();
                mounts.insert(0, 11, 0, single, Writable(can_write));
                if !single {
                    mounts.insert(0, 11, 1, false, Writable(can_write));
                    mounts.insert(1, 12, 0, true, Writable(false));
                }
                assert_eq!(mounts.select_legacy(), single);
                mounts.configure_writes(|files| files.0);
                let (path, new) = if single { ("same", "new") } else { ("PORT11_1/same", "port11_1/new") };
                assert_eq!(mounts.write(path, b"test"), can_write);
                assert_eq!(mounts.rename(path, new), can_write);
                if !single {
                    assert_eq!(mounts.write("port11_2/same", b"test"), can_write);
                    assert!(!mounts.write("port12_1/same", b"test"));
                    assert!(!mounts.rename(path, "port11_2/new"));
                    assert!(!mounts.rename(path, "port12_1/new"));
                    assert!(!mounts.rename(path, "port11_1"));
                }
            }
        }

        #[test]
        fn numbered_paths_list_and_page_without_compacting_slots() {
            let mut mounts = Mounts::<_, 2>::new();
            mounts.insert(0, 11, 1, false, RamFileSystem::new(&FIRST));
            mounts.insert(1, 15, 3, true, RamFileSystem::new(&SECOND));
            assert!(!mounts.select_legacy());
            let mut output = [0; 3];
            assert_eq!(mounts.read("PORT11_2/same", &mut output), Some(3));
            assert_eq!(&output, b"one");
            assert_eq!(mounts.read("port15_4/same", &mut output), Some(3));
            assert_eq!(&output, b"two");
            assert_eq!(mounts.read_range_result("port11_1/same", 0, &mut output), Err(FileError::NotFound));
            assert_ne!(mounts.identity("port11_2/same"), mounts.identity("port15_4/same"));
            assert!(!mounts.rename("port11_2/same", "port15_4/same"));

            let mut cursor = 0;
            assert_eq!(mounts.folder_read("", &mut cursor, &mut |_, _, _, _| false), Err(FileError::OutputTooSmall));
            assert_eq!(mounts.folder_read("", &mut cursor, &mut |name, dir, _, _| dir && name == b"port11_2"), Ok((1, true)));
            assert_eq!(mounts.folder_read("", &mut cursor, &mut |name, dir, _, _| dir && name == b"port15_4"), Ok((1, false)));
            assert_eq!(cursor, FOLDER_END);
        }

        #[test]
        fn a_lone_survivor_on_multi_partition_media_keeps_its_numbered_path() {
            let mut mounts = Mounts::<_, 1>::new();
            mounts.insert(0, 11, 2, false, RamFileSystem::new(&FIRST));
            assert!(!mounts.select_legacy());
            assert!(!mounts.is_file("same"));
            assert!(mounts.is_file("port11_3/same"));

            let mut mounts = Mounts::<_, 1>::new();
            mounts.insert(0, 11, 2, true, RamFileSystem::new(&FIRST));
            assert!(mounts.select_legacy());
            assert!(mounts.is_file("same"));
            assert!(!mounts.is_file("port11_3/same"));
        }
}

impl<F: FileSystem, const N: usize> FileSystem for Mounts<F, N> {
    fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
        self.list_metadata_result(path, &mut |name, dir, _, _| entry(name, dir)).is_ok()
    }

    fn list_metadata(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> bool {
        self.list_metadata_result(path, entry).is_ok()
    }

    fn list_metadata_result(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool, u64, u64)) -> Result<(), FileError> {
        if self.root(path) {
            self.for_each_name(|name, _| entry(name.as_bytes(), true, 0, 0));
            return Ok(());
        }
        let (files, rest, _) = self.route(path)?;
        files.list_metadata_result(rest, entry)
    }

    fn folder_read(&mut self, path: &str, cursor: &mut u64, entry: &mut dyn FnMut(&[u8], bool, u64, u64) -> bool) -> Result<(usize, bool), FileError> {
        if !self.root(path) {
            let (files, rest, _) = self.route(path)?;
            return files.folder_read(rest, cursor, entry);
        }
        if *cursor == FOLDER_END {
            return Ok((0, false));
        }
        if *cursor >= (N * MBR_PARTITION_COUNT) as u64 {
            return Err(FileError::InvalidPath);
        }
        let mut count = 0;
        for (index, volume) in self.volumes.iter().flatten().enumerate().skip(*cursor as usize) {
            if let Some(volume) = volume {
                if !entry(volume.name.as_str().as_bytes(), true, 0, 0) {
                    *cursor = index as u64;
                    return if count == 0 { Err(FileError::OutputTooSmall) } else { Ok((count, true)) };
                }
                count += 1;
            }
        }
        *cursor = FOLDER_END;
        Ok((count, false))
    }

    fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
        let (files, rest, _) = self.route(path).ok()?;
        files.read(rest, output)
    }

    fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
        self.read_range_result(path, offset, output).ok()
    }

    fn read_range_result(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Result<usize, FileError> {
        let (files, rest, _) = self.route(path)?;
        files.read_range_result(rest, offset, output)
    }

    fn file_size(&mut self, path: &str) -> Option<u64> {
        self.file_size_result(path).ok().flatten()
    }

    fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
        let (files, rest, _) = self.route(path)?;
        files.file_size_result(rest)
    }

    fn file_time(&mut self, path: &str) -> Option<u64> {
        let (files, rest, _) = self.route(path).ok()?;
        files.file_time(rest)
    }

    fn identity(&mut self, path: &str) -> Option<u64> {
        let (files, rest, disk) = self.route(path).ok()?;
        // FAT32 identities are absolute byte addresses and MBR bounds them below 2^42.
        files.identity(rest)?.checked_add((1 << 56) + ((disk as u64) << 42))
    }

    fn is_file(&mut self, path: &str) -> bool {
        self.route(path).is_ok_and(|(files, rest, _)| files.is_file(rest))
    }

    fn is_directory(&mut self, path: &str) -> bool {
        self.is_directory_result(path).unwrap_or(false)
    }

    fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
        if self.root(path) {
            return Ok(true);
        }
        match self.route(path) {
            Ok((files, rest, _)) => files.is_directory_result(rest),
            Err(FileError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn set_time(&mut self, time: u64) {
        for volume in self.volumes.iter_mut().flatten().flatten().filter(|volume| volume.writable) {
            volume.files.set_time(time);
        }
    }

    fn write(&mut self, path: &str, input: &[u8]) -> bool {
        self.write_route(path).is_some_and(|(files, rest)| files.write(rest, input))
    }

    fn append(&mut self, path: &str, input: &[u8]) -> bool {
        self.write_route(path).is_some_and(|(files, rest)| files.append(rest, input))
    }

    fn write_at(&mut self, path: &str, offset: u64, input: &[u8]) -> bool {
        self.write_route(path).is_some_and(|(files, rest)| files.write_at(rest, offset, input))
    }

    fn create_directory(&mut self, path: &str) -> bool {
        self.write_route(path).is_some_and(|(files, rest)| files.create_directory(rest))
    }

    fn delete(&mut self, path: &str) -> bool {
        self.write_route(path).is_some_and(|(files, rest)| files.delete(rest))
    }

    fn rename(&mut self, from: &str, to: &str) -> bool {
        let (Ok((source, from)), Ok((target, to))) = (self.locate(from), self.locate(to)) else {
            return false;
        };
        if source != target || from.is_empty() || to.is_empty() { return false; }
        self.volumes[source.0][source.1].as_mut().is_some_and(|volume| volume.writable && volume.files.rename(from, to))
    }

    fn set_length(&mut self, path: &str, length: u64) -> bool {
        self.write_route(path).is_some_and(|(files, rest)| files.set_length(rest, length))
    }
}
