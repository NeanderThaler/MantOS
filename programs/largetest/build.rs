//! Makes 3 MiB of numbers without a pattern, so that a page in the wrong place is noticed.

use std::{env, fs, path::Path};

fn main() {
    let (mut state, mut sum) = (1u32, 0x811c_9dc5u32);
    let table: Vec<u8> = (0..3 << 20)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect();
    for byte in &table {
        sum = (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    }
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("table.bin"), table).unwrap();
    println!("cargo:rustc-env=TABLE_SUM={sum}");
    println!("cargo:rerun-if-changed=build.rs");
}
