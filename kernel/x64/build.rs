//! Cargo does not see the object which .cargo/config.toml hands to the linker.

fn main() {
    println!("cargo:rerun-if-changed=src/arch/x86_64/entry.o");
}
