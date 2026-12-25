//! Host-checkable selection logic for the isolated Pi QEMU firmware.
#![no_std]

use mantos_core::files::FileSystem;
use mantos_core::kernel_sets::{self, Folder, RamKernelSetFiles, SetError};
use mantos_core::kernel_state::{self, State};

#[path = "../../rust/src/kernel_fixture.rs"]
mod generated;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Current = 1,
    Fallback = 2,
    ResultCurrent = 3,
    ResultFallback = 4,
    BootState = 5,
}

pub struct ResultSource<const FALLBACK: bool>;

impl<const FALLBACK: bool> mantos_arm_smoke::boot_selection::ResultFileSystemSource
    for ResultSource<FALLBACK>
{
    type Files = RamKernelSetFiles<'static>;

    fn with_files<R>(operation: impl FnOnce(&mut Self::Files) -> R) -> Result<R, SetError> {
        let files = if FALLBACK {
            generated::fallback_filesystem()
        } else {
            generated::filesystem()
        };
        Ok(operation(&mut RamKernelSetFiles(files)))
    }
}

fn check_selection(
    result: Result<(Folder, kernel_sets::SetInfo), SetError>,
    folder: Folder,
    version: &str,
) -> Result<(), Stage> {
    let (actual_folder, info) = result.map_err(|_| Stage::Current)?;
    if actual_folder != folder || info.version() != version || info.modules.entries().len() != 1 {
        return Err(Stage::Current);
    }
    Ok(())
}

#[cfg(target_arch = "arm")]
fn select_pi_files() -> Result<(Folder, kernel_sets::SetInfo), SetError> {
    mantos_arm_smoke::boot_selection::select_pi_result()
}

#[cfg(test)]
fn select_pi_files_for_test(
    files: &mut mantos_core::files::RamFileSystem<'static>,
) -> Result<(Folder, kernel_sets::SetInfo), SetError> {
    let mut files = mantos_core::kernel_sets::FileSystemKernelSetFiles(files);
    kernel_sets::select_set_with(&mut files)
}

#[cfg(target_arch = "arm")]
pub fn verify_current() -> Result<(), Stage> {
    use mantos_arm_smoke::process;

    unsafe { process::mount(generated::filesystem()) };
    check_selection(
        select_pi_files(),
        Folder::Current,
        generated::CURRENT_VERSION,
    )
    .map_err(|_| Stage::Current)
}

#[cfg(target_arch = "arm")]
pub fn verify_fallback() -> Result<(), Stage> {
    use mantos_arm_smoke::process;

    unsafe { process::mount(generated::fallback_filesystem()) };
    let result = select_pi_files();
    let (folder, info) = result.map_err(|_| Stage::Fallback)?;
    if folder != Folder::Fallback
        || info.version() != generated::FALLBACK_VERSION
        || info.modules.entries().len() != 1
    {
        return Err(Stage::Fallback);
    }
    Ok(())
}

pub fn verify_result_current() -> Result<(), Stage> {
    let result = mantos_arm_smoke::boot_selection::select_result::<ResultSource<false>>();
    check_selection(result, Folder::Current, generated::CURRENT_VERSION)
        .map_err(|_| Stage::ResultCurrent)
}

pub fn verify_result_fallback() -> Result<(), Stage> {
    let result = mantos_arm_smoke::boot_selection::select_result::<ResultSource<true>>();
    let (folder, info) = result.map_err(|_| Stage::ResultFallback)?;
    if folder != Folder::Fallback
        || info.version() != generated::FALLBACK_VERSION
        || info.modules.entries().len() != 1
    {
        return Err(Stage::ResultFallback);
    }
    Ok(())
}

pub fn verify_boot_state() -> Result<(), Stage> {
    let mut files = generated::filesystem();
    let mut sector = [0; 512];
    if files.read(kernel_state::PATH, &mut sector) != Some(512) {
        return Err(Stage::BootState);
    }
    if State::decode(&sector) != Some(State::stable(0, 0, 1, 3)) {
        return Err(Stage::BootState);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn complete_ram_fixture_selects_current_and_fallback() {
        verify_result_current().unwrap();
        verify_result_fallback().unwrap();
        let mut current = generated::filesystem();
        let (folder, info) = select_pi_files_for_test(&mut current).unwrap();
        assert_eq!(folder, Folder::Current);
        assert_eq!(info.version(), generated::CURRENT_VERSION);
        let mut fallback = generated::fallback_filesystem();
        let (folder, info) = select_pi_files_for_test(&mut fallback).unwrap();
        assert_eq!(folder, Folder::Fallback);
        assert_eq!(info.version(), generated::FALLBACK_VERSION);
    }

    #[test]
    fn complete_ram_fixture_contains_the_initial_boot_state() {
        verify_boot_state().unwrap();
    }

    #[test]
    fn fallback_view_has_no_current_set() {
        let mut files = generated::fallback_filesystem();
        assert!(!files.is_directory("/MantOS/kernel/current"));
        assert!(files.is_directory("/MantOS/kernel/fallback"));
    }
}
