//! Cargo does not see the object which .cargo/config.toml hands to the linker.
//!
//! `MANTOS_QCA_FIRMWARE` names a folder with `firmware.bin` and `board.bin` for
//! the QCA9377 Wi-Fi stick. Fetch them locally with `tools/build/qca9377_firmware.py`;
//! see `#documentation/qca9377-firmware.md`. Without them, the kernel cannot
//! upload the QCA firmware.

use std::{env, fs, path::PathBuf};

#[path = "../../drivers/qca9377/pack.rs"]
mod pack;

fn main() {
    println!("cargo:rerun-if-changed=src/arch/x86_64/entry.o");
    println!("cargo:rerun-if-env-changed=MANTOS_QCA_FIRMWARE");
    println!("cargo:rustc-check-cfg=cfg(qca_firmware)");
    let Ok(folder) = env::var("MANTOS_QCA_FIRMWARE") else { return };
    if folder.is_empty() {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    println!("cargo:rerun-if-changed=../../drivers/qca9377/pack.rs");
    for name in ["firmware.bin", "board.bin"] {
        let source = PathBuf::from(&folder).join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        let mut data = fs::read(&source).unwrap_or_else(|error| {
            panic!("cannot read {}: {error}", source.display())
        });
        if name == "board.bin" {
            data = pack::pack(&data);
        }
        fs::write(out.join(name), data).unwrap_or_else(|error| {
            panic!("cannot write {name}: {error}")
        });
    }
    println!("cargo:rustc-cfg=qca_firmware");
}
