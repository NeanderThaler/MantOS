//! ARM boot-set selection through a small target interface.
//!
//! This is intentionally not connected to `system.rs`. A target adapter can
//! later provide its mounted files without changing the selection rules.

use mantos_core::block::BlockDevice;
use mantos_core::fat32::Fat32;
use mantos_core::files::FileSystem;
use mantos_core::kernel_sets::{self, Folder, KernelSetFiles, SetError, SetInfo};
use mantos_core::kernel_state::{self, Selection, State, STATE_STABLE};

pub trait BootTarget {
    type Files: FileSystem;

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R>;
}

/// Provides the files of an ARM target without starting any process.
pub trait FileSystemSource {
    type Files: FileSystem;

    fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R>;
}

/// Provides result-based kernel-set access without changing `FileSystem`.
pub trait ResultFileSystemSource {
    type Files: KernelSetFiles;

    fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Result<R, SetError>;
}

/// Adapts an injected filesystem source to the boot-selection interface.
pub struct ArmBootTarget<S>(core::marker::PhantomData<S>);

impl<S> ArmBootTarget<S> {
    pub const fn new() -> Self {
        Self(core::marker::PhantomData)
    }
}

impl<S: FileSystemSource> BootTarget for ArmBootTarget<S> {
    type Files = S::Files;

    fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        S::with_files(operation)
    }
}

#[cfg(target_arch = "arm")]
impl FileSystemSource for crate::target::Pi {
    type Files = crate::process::PiFiles;

    fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
        <Self as mantos_core::runtime::Target>::files(operation)
    }
}

/// Selects and verifies the ARM boot set without starting a program.
pub fn select<T: BootTarget>() -> Result<(Folder, SetInfo), SetError> {
    T::files(|files| kernel_sets::select_set(files)).unwrap_or(Err(SetError::Io))
}

/// Selects through a source with detailed mount and filesystem errors.
pub fn select_result<T: ResultFileSystemSource>() -> Result<(Folder, SetInfo), SetError> {
    T::with_files(|files| kernel_sets::select_set_with(files))?
}

#[cfg(any(target_arch = "arm", test))]
fn select_with_files<F: FileSystem>(files: &mut F) -> Result<(Folder, SetInfo), SetError> {
    let mut files = mantos_core::kernel_sets::FileSystemKernelSetFiles(files);
    kernel_sets::select_set_with(&mut files)
}

fn read_stable_state<F: KernelSetFiles + ?Sized>(files: &mut F) -> Result<State, SetError> {
    let mut sector = [0u8; mantos_core::block::SECTOR_SIZE];
    let mut length = 0usize;
    while length < sector.len() {
        let count = files.read_range(kernel_state::PATH, length as u64, &mut sector[length..])?;
        if count == 0 || count > sector.len() - length {
            return Err(SetError::InvalidManifest);
        }
        length += count;
    }
    let mut extra = [0u8; 1];
    if files.read_range(kernel_state::PATH, sector.len() as u64, &mut extra)? != 0 {
        return Err(SetError::BufferTooSmall);
    }
    State::decode(&sector).ok_or(SetError::InvalidManifest)
}

fn select_stable_with_files<F: KernelSetFiles + ?Sized>(
    files: &mut F,
    selection: Selection,
) -> Result<(&'static str, SetInfo), SetError> {
    if !matches!(selection, Selection::Active | Selection::Fallback) {
        return Err(SetError::InvalidSlot);
    }
    let state = read_stable_state(files)?;
    if state.trial != STATE_STABLE {
        return Err(SetError::InvalidSlot);
    }
    let folder = selection.folder(state).ok_or(SetError::InvalidSlot)?;
    let info = match folder {
        "current" => kernel_sets::load_set_with(files, Folder::Current),
        "fallback" => kernel_sets::load_set_with(files, Folder::Fallback),
        _ => kernel_sets::load_slot_with(files, folder),
    }?;
    Ok((folder, info))
}

/// Selects the active or fallback folder named by a stable `boot.st8` record.
pub fn select_stable<T: BootTarget>(
    selection: Selection,
) -> Result<(&'static str, SetInfo), SetError> {
    T::files(|files| {
        let mut files = mantos_core::kernel_sets::FileSystemKernelSetFiles(files);
        select_stable_with_files(&mut files, selection)
    })
    .unwrap_or(Err(SetError::Io))
}

/// Selects a stable set through a source with detailed filesystem errors.
pub fn select_stable_result<T: ResultFileSystemSource>(
    selection: Selection,
) -> Result<(&'static str, SetInfo), SetError> {
    T::with_files(|files| select_stable_with_files(files, selection))?
}

/// Mounts FAT32 partition p3 read-only and selects its stable kernel set.
pub fn select_stable_p3<B: BlockDevice>(
    device: B,
    selection: Selection,
) -> Result<(&'static str, SetInfo), SetError> {
    let mut fat = Fat32::mount_partition_at(device, 2).map_err(|_| SetError::Io)?;
    let mut files = mantos_core::kernel_sets::FileSystemKernelSetFiles(&mut fat);
    select_stable_with_files(&mut files, selection)
}

/// Selects through the real Pi files without starting a program or changing boot.
#[cfg(target_arch = "arm")]
pub fn select_pi_result() -> Result<(Folder, SetInfo), SetError> {
    <crate::target::Pi as mantos_core::runtime::Target>::files(|files| select_with_files(files))
        .unwrap_or(Err(SetError::Io))
}

/// Selects a stable ARM set through the real Pi files without starting a program.
#[cfg(target_arch = "arm")]
pub fn select_pi_stable_result(selection: Selection) -> Result<(&'static str, SetInfo), SetError> {
    <crate::target::Pi as mantos_core::runtime::Target>::files(|files| {
        let mut files = mantos_core::kernel_sets::FileSystemKernelSetFiles(files);
        select_stable_with_files(&mut files, selection)
    })
    .unwrap_or(Err(SetError::Io))
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    use super::*;
    use crate::kernel_fixture;
    use crate::target::Pi;
    use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
    use mantos_core::files::{FileError, RamEntry, RamFileSystem};
    use mantos_core::kernel_sets::{FileSystemKernelSetFiles, RamKernelSetFiles};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::vec;
    use std::vec::Vec;

    std::thread_local! {
        static MOUNTED: RefCell<Option<RamFileSystem<'static>>> = RefCell::new(None);
    }

    impl FileSystemSource for Pi {
        type Files = RamFileSystem<'static>;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            MOUNTED.with(|mounted| {
                let mut mounted = mounted.borrow_mut();
                let files = mounted.as_mut()?;
                Some(operation(files))
            })
        }
    }

    fn mount_mock(files: Option<RamFileSystem<'static>>) {
        MOUNTED.with(|mounted| *mounted.borrow_mut() = files);
    }

    const SET: &[u8] = b"version: current-v1\nkernel: kernel.sys\nsize: 3\nsha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n";
    const FALLBACK_SET: &[u8] = b"version: fallback-v1\nkernel: kernel.sys\nsize: 3\nsha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n";
    const MODULES: &[u8] = b"version: current-v1\nmodules:\n  a-module:\n    size: 3\n    sha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n";
    const FALLBACK_MODULES: &[u8] = b"version: fallback-v1\nmodules:\n  a-module:\n    size: 3\n    sha256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n";

    static CURRENT: &[RamEntry] = &[
        RamEntry::file("kernel.sys", b"abc"),
        RamEntry::file("set.yml", SET),
        RamEntry::file("modules.yml", MODULES),
        RamEntry::file("a-module", b"abc"),
    ];
    static FALLBACK: &[RamEntry] = &[
        RamEntry::file("kernel.sys", b"abc"),
        RamEntry::file("set.yml", FALLBACK_SET),
        RamEntry::file("modules.yml", FALLBACK_MODULES),
        RamEntry::file("a-module", b"abc"),
    ];
    static KERNEL: &[RamEntry] = &[
        RamEntry::directory("current", CURRENT),
        RamEntry::directory("fallback", FALLBACK),
    ];
    static MANTOS: &[RamEntry] = &[RamEntry::directory("kernel", KERNEL)];
    static ROOT: &[RamEntry] = &[RamEntry::directory("MantOS", MANTOS)];
    static FALLBACK_KERNEL: &[RamEntry] = &[RamEntry::directory("fallback", FALLBACK)];
    static FALLBACK_MANTOS: &[RamEntry] = &[RamEntry::directory("kernel", FALLBACK_KERNEL)];
    static FALLBACK_ROOT: &[RamEntry] = &[RamEntry::directory("MantOS", FALLBACK_MANTOS)];

    struct MockTarget<const CURRENT_PRESENT: bool>;

    impl<const CURRENT_PRESENT: bool> BootTarget for MockTarget<CURRENT_PRESENT> {
        type Files = RamFileSystem<'static>;

        fn files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            let root = if CURRENT_PRESENT { ROOT } else { FALLBACK_ROOT };
            Some(operation(&mut RamFileSystem::new(root)))
        }
    }

    struct MissingTarget;

    impl BootTarget for MissingTarget {
        type Files = RamFileSystem<'static>;

        fn files<R>(_: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            None
        }
    }

    struct MockSource<const MOUNTED: bool>;

    impl<const MOUNTED: bool> FileSystemSource for MockSource<MOUNTED> {
        type Files = RamFileSystem<'static>;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            if !MOUNTED {
                return None;
            }
            Some(operation(&mut RamFileSystem::new(ROOT)))
        }
    }

    struct ResultRamFiles(RamFileSystem<'static>);

    impl KernelSetFiles for ResultRamFiles {
        fn list(
            &mut self,
            path: &str,
            entry: &mut dyn FnMut(&[u8], bool),
        ) -> Result<bool, SetError> {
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
            match self.0.read_range(path, offset, output) {
                Some(count) => Ok(count),
                None if self.0.is_file(path) => Err(SetError::Io),
                None => Err(SetError::NotFound),
            }
        }

        fn file_size(&mut self, path: &str) -> Result<Option<u64>, SetError> {
            Ok(self.0.file_size(path))
        }
    }

    struct ResultRamSource<const MOUNTED: bool>;

    impl<const MOUNTED: bool> ResultFileSystemSource for ResultRamSource<MOUNTED> {
        type Files = ResultRamFiles;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Result<R, SetError> {
            if !MOUNTED {
                return Err(SetError::Io);
            }
            Ok(operation(&mut ResultRamFiles(RamFileSystem::new(ROOT))))
        }
    }

    struct ResultMockSource;

    impl ResultFileSystemSource for ResultMockSource {
        type Files = ResultMockFiles;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Result<R, SetError> {
            Ok(operation(&mut ResultMockFiles))
        }
    }

    struct ResultMockFiles;

    impl KernelSetFiles for ResultMockFiles {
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
            match path {
                "missing" => Err(SetError::NotFound),
                "broken" => Err(SetError::Io),
                "empty" => Ok(0),
                "data" if offset >= 3 => Ok(0),
                "data" => {
                    let count = output.len().min(3 - offset as usize);
                    output[..count]
                        .copy_from_slice(&b"abc"[offset as usize..offset as usize + count]);
                    Ok(count)
                }
                _ => Err(SetError::NotFound),
            }
        }
    }

    fn read_mock(path: &str, offset: u64, output: &mut [u8]) -> Result<usize, SetError> {
        ResultMockSource::with_files(|files| files.read_range(path, offset, output))?
    }

    struct FailingFiles(RamFileSystem<'static>);

    impl FileSystem for FailingFiles {
        fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
            self.0.list(path, entry)
        }

        fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
            self.0.read(path, output)
        }

        fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> {
            None
        }

        fn file_size(&mut self, path: &str) -> Option<u64> {
            self.0.file_size(path)
        }

        fn is_file(&mut self, path: &str) -> bool {
            self.0.is_file(path)
        }

        fn is_directory(&mut self, path: &str) -> bool {
            self.0.is_directory(path)
        }

        fn write(&mut self, _: &str, _: &[u8]) -> bool {
            false
        }
    }

    struct FailingSource;

    impl FileSystemSource for FailingSource {
        type Files = FailingFiles;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            Some(operation(&mut FailingFiles(RamFileSystem::new(ROOT))))
        }
    }

    #[test]
    fn arm_adapter_uses_a_successful_mount() {
        assert_eq!(
            select::<ArmBootTarget<MockSource<true>>>().unwrap().0,
            Folder::Current
        );
    }

    #[test]
    fn arm_adapter_reports_a_missing_mount() {
        assert_eq!(
            select::<ArmBootTarget<MockSource<false>>>(),
            Err(SetError::Io)
        );
    }

    #[test]
    fn arm_adapter_maps_read_errors_to_io() {
        assert_eq!(select::<ArmBootTarget<FailingSource>>(), Err(SetError::Io));
    }

    #[test]
    fn complete_arm_fixture_selects_after_mount() {
        mount_mock(Some(RamFileSystem::new(ROOT)));
        let (folder, info) = select::<ArmBootTarget<Pi>>().unwrap();
        assert_eq!(folder, Folder::Current);
        assert_eq!(info.version(), "current-v1");
        assert_eq!(info.modules.entries().len(), 1);

        mount_mock(Some(RamFileSystem::new(FALLBACK_ROOT)));
        let (folder, info) = select::<ArmBootTarget<Pi>>().unwrap();
        assert_eq!(folder, Folder::Fallback);
        assert_eq!(info.version(), "fallback-v1");

        mount_mock(None);
        assert_eq!(select::<ArmBootTarget<Pi>>(), Err(SetError::Io));
    }

    struct GeneratedSource<const FALLBACK: bool>;

    impl<const FALLBACK: bool> FileSystemSource for GeneratedSource<FALLBACK> {
        type Files = RamFileSystem<'static>;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Option<R> {
            let mut files = if FALLBACK {
                kernel_fixture::fallback_filesystem()
            } else {
                kernel_fixture::filesystem()
            };
            Some(operation(&mut files))
        }
    }

    impl<const FALLBACK: bool> ResultFileSystemSource for GeneratedSource<FALLBACK> {
        type Files = RamKernelSetFiles<'static>;

        fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Result<R, SetError> {
            let files = if FALLBACK {
                kernel_fixture::fallback_filesystem()
            } else {
                kernel_fixture::filesystem()
            };
            Ok(operation(&mut RamKernelSetFiles(files)))
        }
    }

    #[test]
    fn generated_fixture_drives_existing_boot_and_result_selection() {
        let mut state = [0; 512];
        assert_eq!(
            kernel_fixture::filesystem().read("/MantOS/kernel/boot.st8", &mut state),
            Some(512)
        );
        assert_eq!(&state[..8], b"MNTKST1\0");

        assert_eq!(
            select_result::<GeneratedSource<false>>()
                .unwrap()
                .1
                .version(),
            kernel_fixture::CURRENT_VERSION
        );
        assert_eq!(
            select_result::<GeneratedSource<true>>()
                .unwrap()
                .1
                .version(),
            kernel_fixture::FALLBACK_VERSION
        );
        assert_eq!(
            select::<ArmBootTarget<GeneratedSource<false>>>()
                .unwrap()
                .1
                .version(),
            kernel_fixture::CURRENT_VERSION
        );
        assert_eq!(
            select::<ArmBootTarget<GeneratedSource<true>>>()
                .unwrap()
                .1
                .version(),
            kernel_fixture::FALLBACK_VERSION
        );
    }

    #[test]
    fn stable_selection_loads_legacy_active_and_fallback_folders() {
        let (folder, info) =
            select_stable::<ArmBootTarget<GeneratedSource<false>>>(Selection::Active).unwrap();
        assert_eq!(folder, "current");
        assert_eq!(info.version(), kernel_fixture::CURRENT_VERSION);

        let (folder, info) =
            select_stable_result::<GeneratedSource<true>>(Selection::Fallback).unwrap();
        assert_eq!(folder, "fallback");
        assert_eq!(info.version(), kernel_fixture::FALLBACK_VERSION);
    }

    static NUMBERED: &[RamEntry] = &[
        RamEntry::directory("a", CURRENT),
        RamEntry::directory("b", FALLBACK),
    ];
    static NUMBERED_KERNEL: &[RamEntry] = &[RamEntry::directory("kernel", NUMBERED)];
    static NUMBERED_ROOT: &[RamEntry] = &[RamEntry::directory("MantOS", NUMBERED_KERNEL)];
    static DAMAGED: &[RamEntry] = &[
        RamEntry::file("kernel.sys", b"abd"),
        RamEntry::file("set.yml", SET),
        RamEntry::file("modules.yml", MODULES),
        RamEntry::file("a-module", b"abc"),
    ];
    static DAMAGED_KERNEL: &[RamEntry] = &[RamEntry::directory("a", DAMAGED)];
    static DAMAGED_MANTOS: &[RamEntry] = &[RamEntry::directory("kernel", DAMAGED_KERNEL)];
    static DAMAGED_ROOT: &[RamEntry] = &[RamEntry::directory("MantOS", DAMAGED_MANTOS)];

    struct StableFiles {
        files: RamKernelSetFiles<'static>,
        state: [u8; 512],
        state_length: usize,
        fail_reads: bool,
        fail_set_reads: bool,
    }

    impl StableFiles {
        fn new(root: &'static [RamEntry], state: State) -> Self {
            Self {
                files: RamKernelSetFiles(RamFileSystem::new(root)),
                state: state.encode(),
                state_length: 512,
                fail_reads: false,
                fail_set_reads: false,
            }
        }
    }

    impl KernelSetFiles for StableFiles {
        fn list(
            &mut self,
            path: &str,
            entry: &mut dyn FnMut(&[u8], bool),
        ) -> Result<bool, SetError> {
            self.files.list(path, entry)
        }

        fn is_directory(&mut self, path: &str) -> Result<bool, SetError> {
            self.files.is_directory(path)
        }

        fn read_range(
            &mut self,
            path: &str,
            offset: u64,
            output: &mut [u8],
        ) -> Result<usize, SetError> {
            if self.fail_reads {
                return Err(SetError::Io);
            }
            if path != kernel_state::PATH {
                if self.fail_set_reads {
                    return Err(SetError::Io);
                }
                return self.files.read_range(path, offset, output);
            }
            let start = usize::try_from(offset)
                .unwrap_or(self.state_length)
                .min(self.state_length);
            let count = output.len().min(self.state_length - start);
            output[..count].copy_from_slice(&self.state[start..start + count]);
            Ok(count)
        }

        fn file_size(&mut self, path: &str) -> Result<Option<u64>, SetError> {
            self.files.file_size(path)
        }
    }

    fn stable_state(trial: u8) -> State {
        State {
            trial,
            ..State::stable(7, 3, 4, 5)
        }
    }

    #[test]
    fn stable_selection_loads_numbered_active_and_fallback_slots() {
        let mut active = StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        let (folder, info) = select_stable_with_files(&mut active, Selection::Active).unwrap();
        assert_eq!(folder, "a");
        assert_eq!(info.version(), "current-v1");

        let mut fallback =
            StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        let (folder, info) = select_stable_with_files(&mut fallback, Selection::Fallback).unwrap();
        assert_eq!(folder, "b");
        assert_eq!(info.version(), "fallback-v1");
    }

    #[test]
    fn stable_selection_rejects_missing_and_damaged_selected_sets() {
        let mut missing = StableFiles::new(ROOT, stable_state(kernel_state::STATE_STABLE));
        assert_eq!(
            select_stable_with_files(&mut missing, Selection::Active),
            Err(SetError::NotFound)
        );

        let mut damaged = StableFiles::new(DAMAGED_ROOT, stable_state(kernel_state::STATE_STABLE));
        assert_eq!(
            select_stable_with_files(&mut damaged, Selection::Active),
            Err(SetError::ChecksumMismatch)
        );
    }

    #[test]
    fn stable_selection_rejects_invalid_staged_and_unsupported_states() {
        let mut invalid = StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        invalid.state[8] ^= 1;
        assert_eq!(
            select_stable_with_files(&mut invalid, Selection::Active),
            Err(SetError::InvalidManifest)
        );

        let mut staged = StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STAGED));
        assert_eq!(
            select_stable_with_files(&mut staged, Selection::Active),
            Err(SetError::InvalidSlot)
        );

        let mut candidate =
            StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        assert_eq!(
            select_stable_with_files(&mut candidate, Selection::Candidate),
            Err(SetError::InvalidSlot)
        );
    }

    #[test]
    fn stable_selection_preserves_read_errors_and_rejects_short_records() {
        let mut broken = StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        broken.fail_reads = true;
        assert_eq!(
            select_stable_with_files(&mut broken, Selection::Active),
            Err(SetError::Io)
        );

        let mut broken_set =
            StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        broken_set.fail_set_reads = true;
        assert_eq!(
            select_stable_with_files(&mut broken_set, Selection::Active),
            Err(SetError::Io)
        );

        let mut short = StableFiles::new(NUMBERED_ROOT, stable_state(kernel_state::STATE_STABLE));
        short.state_length = 511;
        assert_eq!(
            select_stable_with_files(&mut short, Selection::Active),
            Err(SetError::InvalidManifest)
        );
    }

    #[test]
    fn result_adapter_selects_and_reports_a_missing_mount() {
        assert_eq!(
            select_result::<ResultRamSource<true>>().unwrap().0,
            Folder::Current
        );
        assert_eq!(select_result::<ResultRamSource<false>>(), Err(SetError::Io));
    }

    #[test]
    fn result_adapter_preserves_read_errors_eof_and_empty_files() {
        let mut output = [0; 8];
        assert_eq!(read_mock("data", 0, &mut output), Ok(3));
        assert_eq!(read_mock("data", 3, &mut output), Ok(0));
        assert_eq!(read_mock("empty", 0, &mut output), Ok(0));
        assert_eq!(
            read_mock("missing", 0, &mut output),
            Err(SetError::NotFound)
        );
        assert_eq!(read_mock("broken", 0, &mut output), Err(SetError::Io));
    }

    #[test]
    fn selects_current_or_fallback_through_the_target_adapter() {
        assert_eq!(select::<MockTarget<true>>().unwrap().0, Folder::Current);
        assert_eq!(select::<MockTarget<false>>().unwrap().0, Folder::Fallback);
        assert_eq!(select::<MissingTarget>(), Err(SetError::Io));
    }

    struct PiResultMock {
        files: RamFileSystem<'static>,
        fail_reads: bool,
    }

    impl FileSystem for PiResultMock {
        fn list(&mut self, path: &str, entry: &mut dyn FnMut(&[u8], bool)) -> bool {
            self.files.list(path, entry)
        }

        fn list_metadata_result(
            &mut self,
            path: &str,
            entry: &mut dyn FnMut(&[u8], bool, u64, u64),
        ) -> Result<(), FileError> {
            self.files.list_metadata_result(path, entry)
        }

        fn read(&mut self, path: &str, output: &mut [u8]) -> Option<usize> {
            self.files.read(path, output)
        }

        fn read_range(&mut self, path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
            self.files.read_range(path, offset, output)
        }

        fn read_range_result(
            &mut self,
            path: &str,
            offset: u64,
            output: &mut [u8],
        ) -> Result<usize, FileError> {
            if self.fail_reads {
                return Err(FileError::Io);
            }
            self.files.read_range_result(path, offset, output)
        }

        fn file_size(&mut self, path: &str) -> Option<u64> {
            self.files.file_size(path)
        }

        fn file_size_result(&mut self, path: &str) -> Result<Option<u64>, FileError> {
            self.files.file_size_result(path)
        }

        fn is_file(&mut self, path: &str) -> bool {
            self.files.is_file(path)
        }

        fn is_directory(&mut self, path: &str) -> bool {
            self.files.is_directory(path)
        }

        fn is_directory_result(&mut self, path: &str) -> Result<bool, FileError> {
            self.files.is_directory_result(path)
        }

        fn write(&mut self, _: &str, _: &[u8]) -> bool {
            false
        }
    }

    fn select_pi_mock(files: &mut PiResultMock) -> Result<(Folder, SetInfo), SetError> {
        select_with_files(files)
    }

    #[test]
    fn pi_result_helper_preserves_not_found_io_and_eof() {
        let mut missing = PiResultMock {
            files: RamFileSystem::new(&[]),
            fail_reads: false,
        };
        assert_eq!(select_pi_mock(&mut missing), Err(SetError::NotFound));

        let mut broken = PiResultMock {
            files: RamFileSystem::new(ROOT),
            fail_reads: true,
        };
        assert_eq!(select_pi_mock(&mut broken), Err(SetError::Io));

        let mut complete = PiResultMock {
            files: RamFileSystem::new(ROOT),
            fail_reads: false,
        };
        let (folder, info) = select_pi_mock(&mut complete).unwrap();
        assert_eq!(folder, Folder::Current);
        assert_eq!(info.version(), "current-v1");

        let mut adapter = FileSystemKernelSetFiles(&mut complete.files);
        let mut output = [0; 4];
        assert_eq!(
            adapter.read_range("/MantOS/kernel/current/kernel.sys", 3, &mut output),
            Ok(0)
        );
        assert_eq!(
            adapter.read_range("/MantOS/kernel/current/missing", 0, &mut output),
            Err(SetError::NotFound)
        );
    }

    const P3_START: u64 = 300;
    const P3_SECTORS: u64 = 256;
    const DEVICE_SECTORS: usize = (P3_START + P3_SECTORS) as usize;
    const P3_FAT1: u64 = P3_START + 1;
    const P3_FAT2: u64 = P3_FAT1 + 4;
    const P3_DATA: u64 = P3_START + 9;
    const FAT32_EOC: u32 = 0x0fff_fff8;

    pub(crate) struct FakeFat32Device {
        sectors: Vec<Sector>,
        fail_read_lba: Option<u64>,
        writes: Rc<Cell<usize>>,
    }

    impl FakeFat32Device {
        fn new(sector_count: usize) -> Self {
            Self {
                sectors: vec![[0; SECTOR_SIZE]; sector_count],
                fail_read_lba: None,
                writes: Rc::new(Cell::new(0)),
            }
        }

        fn set_sector(&mut self, lba: u64, sector: &Sector) {
            self.sectors[lba as usize] = *sector;
        }
    }

    impl BlockDevice for FakeFat32Device {
        fn sector_count(&self) -> u64 {
            self.sectors.len() as u64
        }

        fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            if self.fail_read_lba == Some(lba) {
                return Err(BlockError::ReadFailed);
            }
            let source = self
                .sectors
                .get(lba as usize)
                .ok_or(BlockError::OutOfBounds)?;
            buffer.copy_from_slice(source);
            Ok(())
        }

        fn write_sector_data(&mut self, _: u64, _: &Sector) -> Result<(), BlockError> {
            self.writes.set(self.writes.get() + 1);
            Err(BlockError::WriteUnsupported)
        }
    }

    fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn set_fat(device: &mut FakeFat32Device, fat_lba: u64, cluster: u32, value: u32) {
        let offset = cluster as usize * 4;
        let lba = fat_lba + (offset / SECTOR_SIZE) as u64;
        let mut sector = device.sectors[lba as usize];
        put_u32(&mut sector, offset % SECTOR_SIZE, value);
        device.set_sector(lba, &sector);
    }

    fn data_lba(cluster: u32) -> u64 {
        P3_DATA + u64::from(cluster - 2)
    }

    fn put_file(device: &mut FakeFat32Device, cluster: u32, contents: &[u8]) {
        assert!(contents.len() <= SECTOR_SIZE);
        for fat_lba in [P3_FAT1, P3_FAT2] {
            set_fat(device, fat_lba, cluster, FAT32_EOC);
        }
        let mut sector = [0; SECTOR_SIZE];
        sector[..contents.len()].copy_from_slice(contents);
        device.set_sector(data_lba(cluster), &sector);
    }

    fn put_entry(
        sector: &mut Sector,
        slot: usize,
        name: &[u8; 11],
        attributes: u8,
        cluster: u32,
        size: usize,
    ) {
        let offset = slot * 32;
        sector[offset..offset + 11].copy_from_slice(name);
        sector[offset + 11] = attributes;
        // FAT NT flags expose the lowercase names used by kernel-set manifests.
        sector[offset + 12] = 0x18;
        put_u16(sector, offset + 26, cluster as u16);
        put_u32(sector, offset + 28, size as u32);
    }

    fn put_directory(device: &mut FakeFat32Device, cluster: u32) -> Sector {
        for fat_lba in [P3_FAT1, P3_FAT2] {
            set_fat(device, fat_lba, cluster, FAT32_EOC);
        }
        [0; SECTOR_SIZE]
    }

    pub(crate) fn fat32_p3_image() -> FakeFat32Device {
        let mut device = FakeFat32Device::new(DEVICE_SECTORS);
        let mut mbr = [0; SECTOR_SIZE];
        let partition = 446 + 2 * 16;
        mbr[partition] = 0x80;
        mbr[partition + 4] = 0x0c;
        put_u32(&mut mbr, partition + 8, P3_START as u32);
        put_u32(&mut mbr, partition + 12, P3_SECTORS as u32);
        mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
        device.set_sector(0, &mbr);

        let mut bpb = [0; SECTOR_SIZE];
        bpb[..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
        put_u16(&mut bpb, 11, SECTOR_SIZE as u16);
        bpb[13] = 1;
        put_u16(&mut bpb, 14, 1);
        bpb[16] = 2;
        put_u32(&mut bpb, 32, P3_SECTORS as u32);
        put_u32(&mut bpb, 36, 4);
        put_u32(&mut bpb, 44, 2);
        bpb[510..512].copy_from_slice(&[0x55, 0xaa]);
        device.set_sector(P3_START, &bpb);

        let mut root = put_directory(&mut device, 2);
        put_entry(&mut root, 0, b"MANTOS     ", 0x10, 3, 0);
        device.set_sector(data_lba(2), &root);
        let mut mantos = put_directory(&mut device, 3);
        put_entry(&mut mantos, 0, b"KERNEL     ", 0x10, 4, 0);
        device.set_sector(data_lba(3), &mantos);
        let mut kernel = put_directory(&mut device, 4);
        put_entry(&mut kernel, 0, b"BOOT    ST8", 0x20, 7, SECTOR_SIZE);
        put_entry(&mut kernel, 1, b"A          ", 0x10, 5, 0);
        put_entry(&mut kernel, 2, b"B          ", 0x10, 6, 0);
        device.set_sector(data_lba(4), &kernel);

        for (cluster, first_cluster, set, modules) in [
            (5, 8, SET, MODULES),
            (6, 12, FALLBACK_SET, FALLBACK_MODULES),
        ] {
            let mut directory = put_directory(&mut device, cluster);
            put_entry(&mut directory, 0, b"KERNEL  SYS", 0x20, first_cluster, 3);
            put_entry(
                &mut directory,
                1,
                b"SET     YML",
                0x20,
                first_cluster + 1,
                set.len(),
            );
            put_entry(
                &mut directory,
                2,
                b"MODULES YML",
                0x20,
                first_cluster + 2,
                modules.len(),
            );
            put_entry(
                &mut directory,
                3,
                b"A-MODULE   ",
                0x20,
                first_cluster + 3,
                3,
            );
            device.set_sector(data_lba(cluster), &directory);
            put_file(&mut device, first_cluster, b"abc");
            put_file(&mut device, first_cluster + 1, set);
            put_file(&mut device, first_cluster + 2, modules);
            put_file(&mut device, first_cluster + 3, b"abc");
        }
        put_file(
            &mut device,
            7,
            &stable_state(kernel_state::STATE_STABLE).encode(),
        );
        device
    }

    /// The same image with the two sets in `current` and `fallback`.
    pub(crate) fn fat32_p3_image_with_named_folders() -> FakeFat32Device {
        let mut device = fat32_p3_image();
        let mut kernel = put_directory(&mut device, 4);
        put_entry(&mut kernel, 0, b"CURRENT    ", 0x10, 5, 0);
        put_entry(&mut kernel, 1, b"FALLBACK   ", 0x10, 6, 0);
        device.set_sector(data_lba(4), &kernel);
        device
    }

    #[test]
    fn stable_p3_selects_active_and_fallback_without_writes() {
        for (selection, folder, version) in [
            (Selection::Active, "a", "current-v1"),
            (Selection::Fallback, "b", "fallback-v1"),
        ] {
            let device = fat32_p3_image();
            let writes = Rc::clone(&device.writes);
            let (selected, info) = select_stable_p3(device, selection).unwrap();
            assert_eq!(selected, folder);
            assert_eq!(info.version(), version);
            assert_eq!(writes.get(), 0);
        }
    }

    #[test]
    fn stable_p3_rejects_missing_and_damaged_selected_sets() {
        let mut missing = fat32_p3_image();
        missing.set_sector(data_lba(7), &State::stable(7, 5, 4, 6).encode());
        assert_eq!(
            select_stable_p3(missing, Selection::Active),
            Err(SetError::NotFound)
        );

        let mut damaged = fat32_p3_image();
        let mut damaged_kernel = [0; SECTOR_SIZE];
        damaged_kernel[..3].copy_from_slice(b"abd");
        damaged.set_sector(data_lba(8), &damaged_kernel);
        assert_eq!(
            select_stable_p3(damaged, Selection::Active),
            Err(SetError::ChecksumMismatch)
        );
    }

    #[test]
    fn stable_p3_maps_partition_mount_and_read_errors_to_io() {
        assert_eq!(
            select_stable_p3(FakeFat32Device::new(DEVICE_SECTORS), Selection::Active),
            Err(SetError::Io)
        );

        let mut mount_error = fat32_p3_image();
        mount_error.set_sector(P3_START, &[0; SECTOR_SIZE]);
        assert_eq!(
            select_stable_p3(mount_error, Selection::Active),
            Err(SetError::Io)
        );

        let mut mount_read_error = fat32_p3_image();
        mount_read_error.fail_read_lba = Some(0);
        assert_eq!(
            select_stable_p3(mount_read_error, Selection::Active),
            Err(SetError::Io)
        );

        let mut file_read_error = fat32_p3_image();
        file_read_error.fail_read_lba = Some(data_lba(7));
        assert_eq!(
            select_stable_p3(file_read_error, Selection::Active),
            Err(SetError::Io)
        );
    }

    #[test]
    fn stable_p3_test_device_rejects_every_write() {
        let device = fat32_p3_image();
        let writes = Rc::clone(&device.writes);
        let mut device = device;
        assert_eq!(
            device.write_sector(1, &[0; SECTOR_SIZE]),
            Err(BlockError::WriteUnsupported)
        );
        assert_eq!(writes.get(), 1);

        let device = fat32_p3_image();
        let writes = Rc::clone(&device.writes);
        select_stable_p3(device, Selection::Active).unwrap();
        assert_eq!(writes.get(), 0);
    }
}
