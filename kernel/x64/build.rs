//! Cargo does not see the object which .cargo/config.toml hands to the linker.
//!
//! `MANTOS_QCA_FIRMWARE` names a folder with `firmware.bin` and `board.bin` for
//! the QCA9377 Wi-Fi stick. They are files of Qualcomm and not in this repository;
//! a kernel built without them leaves the stick in its bootloader.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=src/arch/x86_64/entry.o");
    println!("cargo:rerun-if-env-changed=MANTOS_QCA_FIRMWARE");
    println!("cargo:rustc-check-cfg=cfg(qca_firmware)");
    let Ok(folder) = env::var("MANTOS_QCA_FIRMWARE") else { return };
    if folder.is_empty() {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    for name in ["firmware.bin", "board.bin"] {
        let source = PathBuf::from(&folder).join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        fs::copy(&source, out.join(name)).unwrap_or_else(|error| {
            panic!("cannot copy {}: {error}", source.display())
        });
    }
    println!("cargo:rustc-cfg=qca_firmware");
}
