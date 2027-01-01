//! Current/fallback policy for the opt-in tablet disk-program fixture.
//!
//! ELF parsing, streaming reads, and allocation cleanup stay in the shared
//! loader. This module only decides when a failed current image may be retried
//! through the separate fallback path.

use mantos_core::loader::DetailedLoadError;
use mantos_core::runtime::{
    DetailedStartError, ERROR_FULL, ERROR_INVALID, ERROR_NO_MEMORY, ERROR_NOT_FOUND,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgramError {
    Missing,
    Invalid,
    Io,
    NoMemory,
    Failed(i32),
}

impl ProgramError {
    pub fn from_runtime(error: i32) -> Self {
        match error {
            ERROR_NOT_FOUND => Self::Missing,
            ERROR_INVALID => Self::Invalid,
            ERROR_NO_MEMORY | ERROR_FULL => Self::NoMemory,
            _ => Self::Failed(error),
        }
    }

    pub fn from_load(error: DetailedLoadError) -> Self {
        match error {
            DetailedLoadError::NotFound => Self::Missing,
            DetailedLoadError::Invalid => Self::Invalid,
            DetailedLoadError::Io => Self::Io,
            DetailedLoadError::NoMemory => Self::NoMemory,
            DetailedLoadError::Code(code) => Self::Failed(code),
        }
    }

    pub fn from_start(error: DetailedStartError) -> Self {
        match error {
            DetailedStartError::Load(error) => Self::from_load(error),
            DetailedStartError::Code(error) => Self::from_runtime(error),
        }
    }

    pub fn can_fallback(self) -> bool {
        matches!(self, Self::Missing | Self::Invalid)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Started {
    pub id: u32,
    pub fallback_reason: Option<ProgramError>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartError {
    Current(ProgramError),
    Fallback {
        reason: ProgramError,
        error: ProgramError,
    },
}

/// Starts `current`, trying `fallback` only for a missing or malformed image.
/// I/O and allocation failures remain visible and do not trigger a fallback.
pub fn start_with_fallback(
    current: impl FnOnce() -> Result<u32, ProgramError>,
    fallback: impl FnOnce() -> Result<u32, ProgramError>,
) -> Result<Started, StartError> {
    match current() {
        Ok(id) => Ok(Started {
            id,
            fallback_reason: None,
        }),
        Err(reason) if reason.can_fallback() => match fallback() {
            Ok(id) => Ok(Started {
                id,
                fallback_reason: Some(reason),
            }),
            Err(error) => Err(StartError::Fallback { reason, error }),
        },
        Err(error) => Err(StartError::Current(error)),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn disk_hit_does_not_call_fallback() {
        let mut called = false;
        let started = start_with_fallback(
            || Ok(7),
            || {
                called = true;
                Ok(8)
            },
        )
        .unwrap();
        assert_eq!(started.id, 7);
        assert_eq!(started.fallback_reason, None);
        assert!(!called);
    }

    #[test]
    fn missing_and_corrupt_current_images_use_fallback() {
        for reason in [ProgramError::Missing, ProgramError::Invalid] {
            let started = start_with_fallback(|| Err(reason), || Ok(9)).unwrap();
            assert_eq!(started.id, 9);
            assert_eq!(started.fallback_reason, Some(reason));
        }
    }

    #[test]
    fn io_and_allocation_failures_do_not_use_fallback() {
        for reason in [ProgramError::Io, ProgramError::NoMemory] {
            let result = start_with_fallback(
                || Err(reason),
                || panic!("fallback must not run"),
            );
            assert_eq!(result, Err(StartError::Current(reason)));
        }
    }

    #[test]
    fn preserved_load_codes_do_not_use_fallback() {
        let error = ProgramError::from_start(DetailedStartError::Load(
            DetailedLoadError::Code(12_345),
        ));
        assert_eq!(error, ProgramError::Failed(12_345));
        let result = start_with_fallback(
            || Err(error),
            || panic!("fallback must not run"),
        );
        assert_eq!(result, Err(StartError::Current(error)));
    }

    #[test]
    fn fallback_failure_keeps_the_current_reason() {
        let result = start_with_fallback(
            || Err(ProgramError::Invalid),
            || Err(ProgramError::Io),
        );
        assert_eq!(
            result,
            Err(StartError::Fallback {
                reason: ProgramError::Invalid,
                error: ProgramError::Io,
            })
        );
    }

    #[test]
    fn detailed_load_and_start_errors_remain_distinct() {
        for (load, expected) in [
            (DetailedLoadError::NotFound, ProgramError::Missing),
            (DetailedLoadError::Invalid, ProgramError::Invalid),
            (DetailedLoadError::Io, ProgramError::Io),
            (DetailedLoadError::NoMemory, ProgramError::NoMemory),
        ] {
            assert_eq!(ProgramError::from_load(load), expected);
            assert_eq!(
                ProgramError::from_start(DetailedStartError::Load(load)),
                expected
            );
        }
        assert_eq!(
            ProgramError::from_start(DetailedStartError::Code(ERROR_NOT_FOUND)),
            ProgramError::Missing
        );
        assert_eq!(
            ProgramError::from_start(DetailedStartError::Code(ERROR_NO_MEMORY)),
            ProgramError::NoMemory
        );
        assert_eq!(
            ProgramError::from_start(DetailedStartError::Code(ERROR_INVALID)),
            ProgramError::Invalid
        );
    }
}
