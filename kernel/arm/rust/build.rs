use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=MANTOS_RUN_SECONDS");
    println!("cargo:rerun-if-env-changed=MANTOS_PROGRAMS");
    if env::var_os("CARGO_FEATURE_HDMI_DESKTOP").is_some() {
        println!("cargo:rustc-env=MANTOS_HDMI_DESKTOP=1");
    }
    if let Some(programs) = env::var_os("MANTOS_PROGRAMS") {
        for name in ["startup.yml", "network.yml"] {
            println!("cargo:rerun-if-changed={}", PathBuf::from(&programs).join(name).display());
        }
    }
    println!("cargo:rustc-check-cfg=cfg(armv7)");
    println!("cargo:rustc-check-cfg=cfg(pi_wifi_trial_image)");
    println!("cargo:rerun-if-env-changed=MANTOS_PI_WIFI_TRIAL_IMAGE");
    if env::var("MANTOS_PI_WIFI_TRIAL_IMAGE").as_deref() == Ok("1") {
        println!("cargo:rustc-cfg=pi_wifi_trial_image");
    }
    println!("cargo:rustc-check-cfg=cfg(rtl8188cus_probe)");
    println!("cargo:rerun-if-env-changed=MANTOS_RTL8188CUS_PROBE_FIRMWARE");
    println!("cargo:rerun-if-env-changed=MANTOS_RTL8188CUS_ACTIVE_PROBE");
    println!("cargo:rerun-if-env-changed=MANTOS_RTL8188CUS_JOIN_SSID_FILE");
    println!("cargo:rustc-check-cfg=cfg(rtl8188cus_active_probe)");
    println!("cargo:rustc-check-cfg=cfg(rtl8188cus_join)");
    println!("cargo:rustc-check-cfg=cfg(rtl8188cus_wpa)");
    println!("cargo:rustc-check-cfg=cfg(rtl8188cus_http)");
    println!("cargo:rerun-if-env-changed=MANTOS_RTL8188CUS_HTTP_TRIAL");
    println!("cargo:rerun-if-env-changed=MANTOS_RTL8188CUS_HTTP_PEER");
    println!("cargo:rerun-if-env-changed=MANTOS_RTL8188CUS_TRIAL_KEY_FILE");
    if env::var_os("CARGO_FEATURE_USB_DIAGNOSIS").is_some()
        && env::var_os("CARGO_FEATURE_TAB").is_none()
    {
        if let Some(path) = env::var_os("MANTOS_RTL8188CUS_PROBE_FIRMWARE") {
            let path = std::fs::canonicalize(path).expect("RTL8188CUS probe firmware path");
            println!("cargo:rerun-if-changed={}", path.display());
            println!("cargo:rustc-env=RTL8188CUS_PROBE_FIRMWARE={}", path.display());
            println!("cargo:rustc-cfg=rtl8188cus_probe");
            if env::var("MANTOS_RTL8188CUS_ACTIVE_PROBE").as_deref() == Ok("1") {
                println!("cargo:rustc-cfg=rtl8188cus_active_probe");
                if let Some(file) = env::var_os("MANTOS_RTL8188CUS_JOIN_SSID_FILE") {
                    let file = std::fs::canonicalize(file).expect("RTL8188CUS SSID file path");
                    let length = std::fs::metadata(&file).expect("RTL8188CUS SSID file").len();
                    assert!((1..=32).contains(&length), "RTL8188CUS SSID must be 1–32 bytes");
                    println!("cargo:rerun-if-changed={}", file.display());
                    println!("cargo:rustc-env=RTL8188CUS_JOIN_SSID={}", file.display());
                    println!("cargo:rustc-cfg=rtl8188cus_join");
                    if let Some(key) = env::var_os("MANTOS_RTL8188CUS_TRIAL_KEY_FILE") {
                        let key = std::fs::canonicalize(key).expect("RTL8188CUS trial key path");
                        assert_eq!(std::fs::metadata(&key).expect("RTL8188CUS trial key").len(), 32);
                        println!("cargo:rerun-if-changed={}", key.display());
                        println!("cargo:rustc-env=RTL8188CUS_TRIAL_KEY={}", key.display());
                        println!("cargo:rustc-cfg=rtl8188cus_wpa");
                        if env::var("MANTOS_RTL8188CUS_HTTP_TRIAL").as_deref() == Ok("1") {
                            println!("cargo:rustc-cfg=rtl8188cus_http");
                            let peer: std::net::Ipv4Addr = env::var("MANTOS_RTL8188CUS_HTTP_PEER")
                                .expect("Wi-Fi HTTP trial needs a wired IPv4 peer")
                                .parse().expect("invalid Wi-Fi HTTP peer IPv4 address");
                            println!("cargo:rustc-env=RTL8188CUS_HTTP_URL=http://{peer}:49184/mantos-wifi");
                        }
                    }
                }
            }
        }
    }
    // The tablet's Wi-Fi: with the folder of its firmware, which is not in the
    // repository, the image contains the files; else it may read them from the card.
    println!("cargo:rustc-check-cfg=cfg(wifi_firmware)");
    println!("cargo:rustc-check-cfg=cfg(wifi_firmware_card)");
    println!("cargo:rerun-if-env-changed=MANTOS_WIFI_FIRMWARE");
    println!("cargo:rerun-if-env-changed=MANTOS_WIFI_FROM_CARD");
    let embedded = env::var_os("MANTOS_WIFI_FIRMWARE").is_some();
    let card = env::var_os("MANTOS_WIFI_FROM_CARD").is_some();
    assert!(!(embedded && card), "Wi-Fi firmware: in the image or from the card, not both");
    if embedded || card {
        println!("cargo:rustc-cfg=wifi_firmware");
    }
    if card {
        println!("cargo:rustc-cfg=wifi_firmware_card");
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
        for bin in ["mantos-arm", "mantos-ethernet", "mantos-native-log", "mantos-display", "mantos-selftest", "mantos-system"] {
            // These hold the whole kernel, which owns the first three MiB (see platform::PI).
            let whole = matches!(bin, "mantos-selftest" | "mantos-system");
            let script = if bin == "mantos-native-log" || whole
                || (bin == "mantos-ethernet" && env::var_os("CARGO_FEATURE_ETHERNET_LOG").is_some())
            {
                &native_log_script
            } else {
                &script
            };
            println!("cargo:rustc-link-arg-bin={bin}={}", object.display());
            // Reading the SD card keeps sector tables on the boot stack.
            if bin == "mantos-system" && env::var_os("CARGO_FEATURE_SD_MODULES").is_some() {
                println!("cargo:rustc-link-arg-bin={bin}=--defsym=STACK_BYTES=0x10000");
            }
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
