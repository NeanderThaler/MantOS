use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../#documentation");
    println!("cargo:rerun-if-changed=pack.py");
    println!("cargo:rerun-if-changed=../sdk/linker_large.ld");
    let python = if cfg!(windows) { "py" } else { "python3" };
    let status = Command::new(python)
        .args(["-B", "pack.py"])
        .status()
        .expect("Python 3 is required to package the documentation");
    assert!(status.success(), "documentation packaging failed");
}
