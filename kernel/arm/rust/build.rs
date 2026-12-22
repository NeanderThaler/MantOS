use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "none" {
        let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let entry = root.join("../start.S");
        let script = root.join("../kernel.ld");
        let native_log_script = root.join("../native-log.ld");
        let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("entry.o");
        println!("cargo:rerun-if-changed={}", entry.display());
        println!("cargo:rerun-if-changed={}", script.display());
        println!("cargo:rerun-if-changed={}", native_log_script.display());
        let status = Command::new("arm-linux-gnueabihf-as")
            .args(["-march=armv6", "--defsym", "MANTOS_RUST=1", "-o"])
            .arg(&object)
            .arg(&entry)
            .status()
            .expect("ARM assembler required for the firmware entry");
        assert!(status.success(), "ARM entry assembly failed: {status}");
        for bin in ["mantos-arm", "mantos-ethernet", "mantos-native-log", "mantos-display", "mantos-hid", "mantos-selftest"] {
            let script = if bin == "mantos-native-log" || bin == "mantos-selftest" || bin == "mantos-hid"
                || (bin == "mantos-ethernet" && env::var_os("CARGO_FEATURE_ETHERNET_LOG").is_some())
            {
                &native_log_script
            } else {
                &script
            };
            println!("cargo:rustc-link-arg-bin={bin}={}", object.display());
            // The self-test holds the whole kernel, which owns the first MiB.
            let limit = if bin == "mantos-selftest" { "0x100000" } else { "0x40000" };
            println!("cargo:rustc-link-arg-bin={bin}=--defsym=IMAGE_LIMIT={limit}");
            println!("cargo:rustc-link-arg-bin={bin}=-T{}", script.display());
        }
    }
}
