//! Injected PC mount/guard interface for settings storage.
//!
//! A concrete PC mount adapter is deliberately not tied to target code here.
//! Implementations acquire their filesystem guard for each callback and release
//! it when the callback returns, including when the callback returns an error.

use mantos_core::files::FileSystem;

use super::PcStorage;

/// Failure to acquire a mounted filesystem or its guard.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountError {
    Failed,
}

/// A source of a mounted filesystem.
///
/// `Ok(None)` means that no filesystem is mounted. `Err` means that acquiring
/// the mount or guard failed. The implementation must keep the filesystem alive
/// for the callback and release its guard afterwards.
pub trait Mount {
    type Files: FileSystem;

    fn with_files<R>(
        &mut self,
        operation: impl FnOnce(&mut Self::Files) -> R,
    ) -> Result<Option<R>, MountError>;
}

/// Scoped access to an injected mount.
///
/// The callback receives the unchanged [`PcStorage`] adapter. A missing mount
/// returns `Ok(None)` without calling the callback. Mount acquisition failures
/// remain `Err`; an operation error remains inside `Ok(Some(...))`.
pub struct MountGuard<'a, M: Mount> {
    mount: &'a mut M,
}

impl<'a, M: Mount> MountGuard<'a, M> {
    pub const fn new(mount: &'a mut M) -> Self {
        Self { mount }
    }

    pub fn with_storage<R>(
        &mut self,
        operation: impl FnOnce(&mut PcStorage<'_>) -> R,
    ) -> Result<Option<R>, MountError> {
        self.mount.with_files(|files| {
            let mut storage = PcStorage::new(files);
            operation(&mut storage)
        })
    }
}
