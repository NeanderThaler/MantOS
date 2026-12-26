use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=MANTOS_RUN_SECONDS");
    println!("cargo:rerun-if-env-changed=MANTOS_PROGRAMS");
    if let Some(programs) = env::var_os("MANTOS_PROGRAMS") {
        for name in ["startup.yml", "network.yml"] {
            println!("cargo:rerun-if-changed={}", PathBuf::from(&programs).join(name).display());
        }
    }
    println!("cargo:rustc-check-cfg=cfg(armv7)");
    // The folder of the tablet's Wi-Fi firmware, which is not in the repository.
    println!("cargo:rustc-check-cfg=cfg(wifi_firmware)");
    println!("cargo:rerun-if-env-changed=MANTOS_WIFI_FIRMWARE");
    if env::var_os("MANTOS_WIFI_FIRMWARE").is_some() {
        println!("cargo:rustc-cfg=wifi_firmware");
    }
    // The processor, for `src/cpu.rs`. The board is the feature `tab`.
    if env::var("TARGET").unwrap().starts_with("armv7") {
        println!("cargo:rustc-cfg=armv7");
    }
    if env::var_os("CARGO_FEATURE_TAB").is_some() {
        link_for_the_tablet();
    } else if env::var("CARGO_CFG_TARGET_OS").unwrap() == "none" {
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
        for bin in ["mantos-arm", "mantos-ethernet", "mantos-native-log", "mantos-display", "mantos-hid", "mantos-selftest", "mantos-system"] {
            // These hold the whole kernel, which owns the first three MiB (see platform::PI).
            let whole = matches!(bin, "mantos-selftest" | "mantos-system");
            let script = if matches!(bin, "mantos-native-log" | "mantos-hid") || whole
                || (bin == "mantos-ethernet" && env::var_os("CARGO_FEATURE_ETHERNET_LOG").is_some())
            {
                &native_log_script
            } else {
                &script
            };
            println!("cargo:rustc-link-arg-bin={bin}={}", object.display());
            let limit = if whole { "0x300000" } else { "0x40000" };
            println!("cargo:rustc-link-arg-bin={bin}=--defsym=IMAGE_LIMIT={limit}");
            println!("cargo:rustc-link-arg-bin={bin}=-T{}", script.display());
        }
    }
}

/// The tablet's images are the self-test and the system. Their `_start`, in the
/// section `.text.entry`, comes from the object that `MANTOS_TAB_ENTRY` names, or
/// from `src/tab`.
fn link_for_the_tablet() {
    println!("cargo:rerun-if-env-changed=MANTOS_TAB_ENTRY");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "none" {
        return;
    }
    let script = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../native-log.ld");
    println!("cargo:rerun-if-changed={}", script.display());
    let entry = env::var("MANTOS_TAB_ENTRY").ok();
    if let Some(entry) = &entry {
        println!("cargo:rerun-if-changed={entry}");
    }
    for name in ["mantos-selftest", "mantos-tablet"] {
        let bin = format!("cargo:rustc-link-arg-bin={name}");
        if let Some(entry) = &entry {
            println!("{bin}={entry}");
        }
        // Where the bootloader puts the kernel, and the end of its first four MiB.
        println!("{bin}=--defsym=LOAD_ADDRESS=0x20008000");
        println!("{bin}=--defsym=IMAGE_LIMIT=0x20400000");
        // Mounting the card keeps large tables on the boot stack: more than
        // 30 KiB at once. With too little, it overwrites the kernel's data.
        println!("{bin}=--defsym=STACK_BYTES=0x10000");
        println!("{bin}=-T{}", script.display());
    }
}
