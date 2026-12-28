#!/bin/bash
set -eu

ROOT=$(cd "$(dirname "$0")/../../.." && pwd -P)
CACHE=${MANTOS_STD_CACHE:-$HOME/.cache/mantos-qa/std}
# Use the same WORK as build.sh for reproducible crate metadata.
WORK=${MANTOS_STD_WORK:-/tmp/mantos-std-build}
LOCK=${MANTOS_STD_LOCK:-$WORK.lock}
NIGHTLY=nightly-2026-12-01
CARGO=$HOME/.cargo/bin/cargo

if [ ! -f "$CACHE/unwind/armv6-unknown-mantos/libunwind.a" ] ||
   [ ! -f "$CACHE/library/std/src/sys/mantos.rs" ] || [ ! -f "$CACHE/x86_64-unknown-mantos.json" ]; then
    bash "$ROOT/tools/std/build.sh"
fi
case "$CACHE" in
    /*) ;;
    *) echo "MANTOS_STD_CACHE must be an absolute path" >&2; exit 2 ;;
esac
case "$WORK" in
    /*) ;;
    *) echo "MANTOS_STD_WORK must be an absolute path" >&2; exit 2 ;;
esac
case "$LOCK" in
    /*) ;;
    *) echo "MANTOS_STD_LOCK must be an absolute path" >&2; exit 2 ;;
esac
CACHE=$(realpath -m "$CACHE")
WORK=$(realpath -m "$WORK")
LOCK=$(realpath -m "$LOCK")
case "$CACHE" in
    ""|"/"|"$ROOT"|"$ROOT"/*)
        echo "MANTOS_STD_CACHE must be a non-root directory outside the repository" >&2
        exit 2
        ;;
esac
case "$WORK" in
    ""|"/"|"$ROOT"|"$ROOT"/*)
        echo "MANTOS_STD_WORK must be a non-root directory outside the repository" >&2
        exit 2
        ;;
esac
if [ "$CACHE" = "$WORK" ]; then
    echo "MANTOS_STD_CACHE and MANTOS_STD_WORK must be different" >&2
    exit 2
fi

mkdir -p "$CACHE" "$(dirname "$WORK")" "$(dirname "$LOCK")"
exec 9>"$LOCK"
flock 9
rm -rf "$WORK/library" "$WORK/crate-examples" "$WORK/crate-target" "$WORK/crates-bin"
mkdir -p "$WORK/crate-examples" "$CACHE/crates-bin"
mkdir -p "$WORK/unwind/armv6-unknown-mantos"
cp "$CACHE/unwind/armv6-unknown-mantos/libunwind.a" "$WORK/unwind/armv6-unknown-mantos/"
cp -a "$CACHE/library" "$WORK/library"
cp -a "$ROOT/tools/std/crates/." "$WORK/crate-examples/"
cp "$ROOT/tools/std/crates/Cargo.lock" "$WORK/crate-examples/Cargo.lock"
cp "$CACHE/linker_large.ld" "$CACHE/linker_arm_large.ld" \
    "$CACHE/x86_64-unknown-mantos.json" "$CACHE/armv6-unknown-mantos.json" "$WORK/"
export __CARGO_TESTS_ONLY_SRC_ROOT=$WORK/library
rm -rf "$CACHE/crate-examples" "$CACHE/crate-target"

build() {
    target=$1
    shift
    old_ifs=$IFS
    IFS=$'\x1f'
    flags=$*
    IFS=$old_ifs
    export CARGO_ENCODED_RUSTFLAGS="$flags"
    (
        cd "$WORK/crate-examples"
        $CARGO +$NIGHTLY build --release --locked --bins \
            -Zjson-target-spec -Zbuild-std=std,panic_unwind \
            -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
            --target "$WORK/$target.json" --target-dir "$WORK/crate-target"
    )
    mkdir -p "$CACHE/crates-bin/$target"
    cp "$WORK/crate-target/$target/release/lexopt_memchr" "$CACHE/crates-bin/$target/"
    cp "$WORK/crate-target/$target/release/serde_json_example" "$CACHE/crates-bin/$target/"
    cp "$WORK/crate-target/$target/release/scoped_io" "$CACHE/crates-bin/$target/"
    cp "$WORK/crate-target/$target/release/regex_example" "$CACHE/crates-bin/$target/"
    cp "$WORK/crate-target/$target/release/pico_args_example" "$CACHE/crates-bin/$target/"
}

build x86_64-unknown-mantos \
    "--remap-path-prefix=$WORK=/usr/src/mantos-std" \
    "--remap-path-scope=all" \
    "-Clink-arg=-T$WORK/linker_large.ld" \
    "-Clink-arg=--eh-frame-hdr" \
    "-Clink-arg=--no-pie" \
    "-Clink-arg=-zmax-page-size=4096"
build armv6-unknown-mantos \
    "--remap-path-prefix=$WORK=/usr/src/mantos-std" \
    "--remap-path-scope=all" \
    "-Lnative=$WORK/unwind/armv6-unknown-mantos" \
    "-Ctarget-cpu=arm1176jzf-s" \
    "-Crelocation-model=static" \
    "-Clink-arg=-T$WORK/linker_arm_large.ld" \
    "-Clink-arg=-zmax-page-size=4096"

cp -a "$WORK/crate-examples" "$CACHE/crate-examples"
