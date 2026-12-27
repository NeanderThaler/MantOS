#!/bin/bash
set -eu

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
CACHE=${MANTOS_STD_CACHE:-$HOME/.cache/mantos-qa/std}
NIGHTLY=nightly-2026-12-01
CARGO=$HOME/.cargo/bin/cargo

if [ ! -f "$CACHE/library/std/src/sys/mantos.rs" ] || [ ! -f "$CACHE/x86_64-unknown-mantos.json" ]; then
    bash "$ROOT/tools/std/build.sh"
fi

rm -rf "$CACHE/crate-examples" "$CACHE/crate-target" "$CACHE/crates-bin"
mkdir -p "$CACHE/crate-examples" "$CACHE/crates-bin"
cp -a "$ROOT/tools/std/crates/." "$CACHE/crate-examples/"
cp "$ROOT/tools/std/crates/Cargo.lock" "$CACHE/crate-examples/Cargo.lock"
export __CARGO_TESTS_ONLY_SRC_ROOT=$CACHE/library

build() {
    target=$1
    shift
    old_ifs=$IFS
    IFS=$'\x1f'
    flags=$*
    IFS=$old_ifs
    export CARGO_ENCODED_RUSTFLAGS="$flags"
    (
        cd "$CACHE/crate-examples"
        $CARGO +$NIGHTLY build --release --locked --bins \
            -Zjson-target-spec -Zbuild-std=std,panic_unwind \
            -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
            --target "$CACHE/$target.json" --target-dir "$CACHE/crate-target"
    )
    mkdir -p "$CACHE/crates-bin/$target"
    cp "$CACHE/crate-target/$target/release/lexopt_memchr" "$CACHE/crates-bin/$target/"
    cp "$CACHE/crate-target/$target/release/serde_json_example" "$CACHE/crates-bin/$target/"
    cp "$CACHE/crate-target/$target/release/regex_example" "$CACHE/crates-bin/$target/"
    cp "$CACHE/crate-target/$target/release/pico_args_example" "$CACHE/crates-bin/$target/"
}

build x86_64-unknown-mantos \
    "-Clink-arg=-T$CACHE/linker_large.ld" \
    "-Clink-arg=--eh-frame-hdr" \
    "-Clink-arg=--no-pie" \
    "-Clink-arg=-zmax-page-size=4096"
build armv6-unknown-mantos \
    "-Lnative=$CACHE/unwind/armv6-unknown-mantos" \
    "-Ctarget-cpu=arm1176jzf-s" \
    "-Crelocation-model=static" \
    "-Clink-arg=-T$CACHE/linker_arm_large.ld" \
    "-Clink-arg=-zmax-page-size=4096"
