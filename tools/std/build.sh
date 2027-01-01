#!/bin/bash
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
CACHE=${MANTOS_STD_CACHE:-$HOME/.cache/mantos-qa/std}
# Cargo includes absolute package paths in crate metadata. Keep the workspace at
# one path so two output directories do not produce different binaries. The
# pinned Cargo includes this path in crate disambiguators even with path remapping;
# reproducibility comparisons must therefore use the same WORK value.
WORK=${MANTOS_STD_WORK:-/tmp/mantos-std-build}
LOCK=${MANTOS_STD_LOCK:-$WORK.lock}
NIGHTLY=nightly-2026-12-01
CARGO=$HOME/.cargo/bin/cargo
RUSTC=$HOME/.cargo/bin/rustc
SYSROOT=$($RUSTC +$NIGHTLY --print sysroot)
SOURCE=$SYSROOT/lib/rustlib/src/rust/library

if [ ! -d "$SOURCE" ]; then
    echo "rust-src is missing for $NIGHTLY; install it without changing this toolchain" >&2
    exit 1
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
rm -rf "$WORK/library" "$WORK/target" "$WORK/stdhello" "$WORK/bin"
mkdir -p "$WORK"
cp -a "$SOURCE" "$WORK/library"
cp -a "$ROOT/programs/stdhello" "$WORK/stdhello"
python3 "$ROOT/tools/std/upstream.py" "$SOURCE/std" "$WORK/stdhello/src/upstream.rs"
cp "$ROOT/programs/sdk/linker_large.ld" "$WORK/linker_large.ld"
cp "$ROOT/programs/sdk/linker_arm_large.ld" "$WORK/linker_arm_large.ld"
cp "$ROOT/tools/std/x86_64-unknown-mantos.json" "$WORK/x86_64-unknown-mantos.json"
cp "$ROOT/tools/std/armv6-unknown-mantos.json" "$WORK/armv6-unknown-mantos.json"
mkdir -p "$WORK/library/std/src/sys/alloc/mantos"
cp "$ROOT/programs/sdk/src/heap.rs" "$WORK/library/std/src/sys/alloc/mantos/mantos_heap.rs"
mkdir -p "$WORK/library/std/src/sys/net/connection/mantos"
cp "$ROOT/abi/src/net/dns.rs" "$WORK/library/std/src/sys/net/connection/mantos/mantos_dns_codec.rs"
(
    cd "$WORK/library"
    patch -p1 < "$ROOT/tools/std/mantos.patch"
)
python3 "$ROOT/tools/std/apply_threads.py" "$WORK/library"
python3 "$ROOT/tools/std/apply_unwind.py" "$WORK/library"

rm -rf "$CACHE/library" "$CACHE/target" "$CACHE/stdhello" "$CACHE/bin"
mkdir -p "$CACHE/bin"
export __CARGO_TESTS_ONLY_SRC_ROOT=$WORK/library
build() {
    target=$1
    shift
    if [ "$target" != x86_64-unknown-mantos ]; then
        python3 "$ROOT/tools/std/build_unwind.py" "$target" "$WORK/unwind/$target"
    fi
    old_ifs=$IFS
    IFS=$'\x1f'
    flags=$*
    IFS=$old_ifs
    export CARGO_ENCODED_RUSTFLAGS="$flags"
    (
        cd "$WORK/stdhello"
        $CARGO +$NIGHTLY build --release --locked --bins \
            -Zjson-target-spec -Zbuild-std=std,panic_unwind \
            -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
            --target "$WORK/$target.json" --target-dir "$WORK/target/$target"
    )
    mkdir -p "$CACHE/bin/$target"
    cp "$WORK/target/$target/$target/release/stdhello" "$CACHE/bin/$target/stdhello"
    cp "$WORK/target/$target/$target/release/stdhello-panic" "$CACHE/bin/$target/stdhello-panic"
    cp "$WORK/target/$target/$target/release/stdtest" "$CACHE/bin/$target/stdtest"
    wc -c "$CACHE/bin/$target/stdhello" "$CACHE/bin/$target/stdhello-panic" "$CACHE/bin/$target/stdtest"
}

build x86_64-unknown-mantos \
    "--remap-path-prefix=$WORK=/usr/src/mantos-std" \
    "--remap-path-scope=all" \
    "-Clink-arg=-T$WORK/linker_large.ld" \
    "-Clink-arg=--eh-frame-hdr" \
    "-Clink-arg=--no-pie" \
    "-Clink-arg=-zmax-page-size=4096"
if [ "${MANTOS_STD_SKIP_ARM:-0}" != 1 ]; then
    build armv6-unknown-mantos \
        "--remap-path-prefix=$WORK=/usr/src/mantos-std" \
        "--remap-path-scope=all" \
        "-Lnative=$WORK/unwind/armv6-unknown-mantos" \
        "-Ctarget-cpu=arm1176jzf-s" \
        "-Crelocation-model=static" \
        "-Clink-arg=-T$WORK/linker_arm_large.ld" \
        "-Clink-arg=-zmax-page-size=4096"
fi

# Keep the source snapshot used by the crate build in the output cache.
if [ "${MANTOS_STD_SKIP_ARM:-0}" != 1 ]; then
    mkdir -p "$CACHE/unwind/armv6-unknown-mantos"
    cp "$WORK/unwind/armv6-unknown-mantos/libunwind.a" "$CACHE/unwind/armv6-unknown-mantos/"
fi
cp -a "$WORK/library" "$CACHE/library"
cp -a "$WORK/stdhello" "$CACHE/stdhello"
cp "$WORK/linker_large.ld" "$WORK/linker_arm_large.ld" \
    "$WORK/x86_64-unknown-mantos.json" "$WORK/armv6-unknown-mantos.json" "$CACHE/"
