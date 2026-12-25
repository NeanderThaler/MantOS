use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=fixture.ld");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "none" {
        return;
    }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let entry = root.join("../start.S");
    let script = root.join("fixture.ld");
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("entry.o");
    println!("cargo:rerun-if-changed={}", entry.display());
    let status = Command::new("arm-linux-gnueabihf-as")
        .args(["-march=armv6", "--defsym", "MANTOS_RUST=1", "-o"])
        .arg(&object)
        .arg(&entry)
        .status()
        .expect("ARM assembler required for the fixture entry");
    assert!(
        status.success(),
        "ARM fixture entry assembly failed: {status}"
    );
    let bin = "mantos-pi-kernel-fixture";
    println!("cargo:rustc-link-arg-bin={bin}={}", object.display());
    println!("cargo:rustc-link-arg-bin={bin}=--defsym=IMAGE_LIMIT=0x40000");
    println!("cargo:rustc-link-arg-bin={bin}=-T{}", script.display());
}
