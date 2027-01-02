//! The Wi-Fi chip's firmware and settings on the microSD card, for a build which
//! does not contain them (`tablet_build.py --wifi-from-card`). The layout
//! follows the other firmware, `MantOS/firmware/CHIP/`; the names are the ones
//! of LineageOS.

use core::fmt::Write;

use mantos_core::files::{read_set, FileSystem, SetFile};

/// The folders on the card, the current files first.
pub const FOLDERS: [&str; 2] = [
    "MantOS/firmware/bcm4354",
    "MantOS/firmware/bcm4354/fallback",
];
pub const FIRMWARE: &str = "bcmdhd_sta.bin";
pub const NVRAM: &str = "nvram_net.txt_4354_a1";
/// The chip has 768 KiB of memory for both.
pub const FIRMWARE_ROOM: usize = 768 * 1024;
pub const NVRAM_ROOM: usize = 16 * 1024;

/// Reads both files from `files`, whose root is the card. Returns the lengths
/// of the firmware and of the settings, or `None` after saying why not.
pub fn load(
    log: &mut impl Write,
    files: &mut dyn FileSystem,
    firmware: &mut [u8],
    nvram: &mut [u8],
    beat: &mut dyn FnMut(),
) -> Option<(usize, usize)> {
    let mut set = [
        SetFile { name: FIRMWARE, buffer: firmware, length: 0 },
        SetFile { name: NVRAM, buffer: nvram, length: 0 },
    ];
    let folder = read_set(files, &FOLDERS, &mut set, beat, &mut |folder, name, error| {
        let _ = match error {
            Some(error) => writeln!(log, "Wi-Fi: cannot read /sd/{folder}/{name}: {error:?}"),
            None => writeln!(log, "Wi-Fi: /sd/{folder}/{name} is empty"),
        };
    })?;
    let _ = writeln!(log, "Wi-Fi: firmware read from /sd/{}", FOLDERS[folder]);
    Some((set[0].length, set[1].length))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::String;

    use mantos_core::files::{RamEntry, RamFileSystem};

    use super::*;

    /// Runs [`load`] on a card with `files` in the chip's folder.
    fn run(files: &[RamEntry]) -> (Option<(usize, usize)>, String) {
        let chip = [RamEntry::directory("bcm4354", files)];
        let firmware = [RamEntry::directory("firmware", &chip)];
        let root = [RamEntry::directory("MantOS", &firmware)];
        let mut log = String::new();
        let lengths = load(
            &mut log,
            &mut RamFileSystem::new(&root),
            &mut [0; 8],
            &mut [0; 4],
            &mut || {},
        );
        (lengths, log)
    }

    #[test]
    fn reads_both_files() {
        let (lengths, _) = run(&[RamEntry::file(FIRMWARE, b"code"), RamEntry::file(NVRAM, b"a=1")]);
        assert_eq!(lengths, Some((4, 3)));
    }

    #[test]
    fn bad_files_are_refused_with_the_reason() {
        for (nvram, reason) in [
            (None, "NotFound"),
            (Some(&b""[..]), "is empty"),
            (Some(&b"too long"[..]), "BufferTooSmall"),
        ] {
            let mut files = std::vec![RamEntry::file(FIRMWARE, b"code")];
            files.extend(nvram.map(|data| RamEntry::file(NVRAM, data)));
            let (lengths, log) = run(&files);
            assert_eq!(lengths, None);
            assert!(log.contains(reason) && log.contains(NVRAM), "{log}");
        }
    }

    #[test]
    fn the_fallback_folder_is_used() {
        let old = [RamEntry::file(FIRMWARE, b"old"), RamEntry::file(NVRAM, b"b=2")];
        let (lengths, log) = run(&[RamEntry::directory("fallback", &old)]);
        assert_eq!(lengths, Some((3, 3)));
        assert!(log.contains("read from /sd/MantOS/firmware/bcm4354/fallback"), "{log}");
    }
}
