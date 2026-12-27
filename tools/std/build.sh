#!/bin/bash
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
CACHE=${MANTOS_STD_CACHE:-$HOME/.cache/mantos-qa/std}
NIGHTLY=nightly-2026-12-01
CARGO=$HOME/.cargo/bin/cargo
RUSTC=$HOME/.cargo/bin/rustc
SYSROOT=$($RUSTC +$NIGHTLY --print sysroot)
SOURCE=$SYSROOT/lib/rustlib/src/rust/library

if [ ! -d "$SOURCE" ]; then
    echo "rust-src is missing for $NIGHTLY; install it without changing this toolchain" >&2
    exit 1
fi

rm -rf "$CACHE/library" "$CACHE/target" "$CACHE/stdhello" "$CACHE/bin"
mkdir -p "$CACHE/bin"
cp -a "$SOURCE" "$CACHE/library"
cp -a "$ROOT/programs/stdhello" "$CACHE/stdhello"
cp "$ROOT/programs/sdk/linker_large.ld" "$CACHE/linker_large.ld"
cp "$ROOT/programs/sdk/linker_arm_large.ld" "$CACHE/linker_arm_large.ld"
cp "$ROOT/tools/std/x86_64-unknown-mantos.json" "$CACHE/x86_64-unknown-mantos.json"
cp "$ROOT/tools/std/armv6-unknown-mantos.json" "$CACHE/armv6-unknown-mantos.json"
mkdir -p "$CACHE/library/std/src/sys/alloc/mantos"
cp "$ROOT/programs/sdk/src/heap.rs" "$CACHE/library/std/src/sys/alloc/mantos/mantos_heap.rs"
mkdir -p "$CACHE/library/std/src/sys/net/connection/mantos"
cp "$ROOT/kernel/shared/src/net/dns.rs" "$CACHE/library/std/src/sys/net/connection/mantos/mantos_dns_codec.rs"
(
    cd "$CACHE/library"
    patch -p1 < "$ROOT/tools/std/mantos.patch"
)
python3 "$ROOT/tools/std/apply_threads.py" "$CACHE/library"
python3 "$ROOT/tools/std/apply_unwind.py" "$CACHE/library"

export __CARGO_TESTS_ONLY_SRC_ROOT=$CACHE/library
build() {
    target=$1
    shift
    if [ "$target" != x86_64-unknown-mantos ]; then
        python3 "$ROOT/tools/std/build_unwind.py" "$target" "$CACHE/unwind/$target"
    fi
    old_ifs=$IFS
    IFS=$'\x1f'
    flags=$*
    IFS=$old_ifs
    export CARGO_ENCODED_RUSTFLAGS="$flags"
    (
        cd "$CACHE/stdhello"
        $CARGO +$NIGHTLY build --release --locked --bins \
            -Zjson-target-spec -Zbuild-std=std,panic_unwind \
            -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
            --target "$CACHE/$target.json" --target-dir "$CACHE/target/$target"
    )
    mkdir -p "$CACHE/bin/$target"
    cp "$CACHE/target/$target/$target/release/stdhello" "$CACHE/bin/$target/stdhello"
    cp "$CACHE/target/$target/$target/release/stdhello-panic" "$CACHE/bin/$target/stdhello-panic"
    cp "$CACHE/target/$target/$target/release/stdtest" "$CACHE/bin/$target/stdtest"
    wc -c "$CACHE/bin/$target/stdhello" "$CACHE/bin/$target/stdhello-panic" "$CACHE/bin/$target/stdtest"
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
