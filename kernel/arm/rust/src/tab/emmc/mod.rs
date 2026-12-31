//! Read-only internal FAT32 boot on the SM-T805.

pub mod bootstrap;
#[cfg(all(target_arch = "arm", feature = "emmc-bootstrap-loader"))]
mod lba0;
#[cfg(all(test, unix))]
mod bootstrap_tests;
