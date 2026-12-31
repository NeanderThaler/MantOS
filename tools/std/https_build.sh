#!/bin/bash
set -eu

# Optional overrides reuse this builder for another std binary:
# MANTOS_HTTPS_CRATE, MANTOS_HTTPS_BIN, MANTOS_HTTPS_OUTPUT, and the ARM
# MANTOS_HTTPS_LINKER override for another large-image layout.
# The default target is the std-based fetch client.
ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
CACHE=${MANTOS_HTTPS_CACHE:-$HOME/.cache/mantos-https-30/cache}
WORK=${MANTOS_HTTPS_WORK:-$HOME/.cache/mantos-https-30/work}
LOCK=${MANTOS_HTTPS_LOCK:-$WORK.lock}
NIGHTLY=nightly-2026-12-01
CARGO=$HOME/.cargo/bin/cargo
RUSTC=$HOME/.cargo/bin/rustc
TARGET=${1:-x86_64-unknown-mantos}
MODE=${2:-build}
CRATE=${MANTOS_HTTPS_CRATE:-$ROOT/programs/fetch}
BIN=${MANTOS_HTTPS_BIN:-fetch}
OUTPUT=${MANTOS_HTTPS_OUTPUT:-}
LINKER=${MANTOS_HTTPS_LINKER:-}
FEATURES=${MANTOS_HTTPS_FEATURES:-}
feature_args=()
if [ -n "$FEATURES" ]; then
    feature_args=(--features "$FEATURES")
fi
SYSROOT=$($RUSTC +$NIGHTLY --print sysroot)
SOURCE=$SYSROOT/lib/rustlib/src/rust/library

if [ ! -d "$SOURCE" ]; then
    echo "rust-src is missing for $NIGHTLY; install it without changing this toolchain" >&2
    exit 1
fi
case "$CACHE" in
    /*) ;;
    *) echo "MANTOS_HTTPS_CACHE must be an absolute path" >&2; exit 2 ;;
esac
case "$WORK" in
    /*) ;;
    *) echo "MANTOS_HTTPS_WORK must be an absolute path" >&2; exit 2 ;;
esac
case "$LOCK" in
    /*) ;;
    *) echo "MANTOS_HTTPS_LOCK must be an absolute path" >&2; exit 2 ;;
esac
CACHE=$(realpath -m "$CACHE")
WORK=$(realpath -m "$WORK")
LOCK=$(realpath -m "$LOCK")
case "$CACHE" in
    ""|"/"|"$ROOT"|"$ROOT"/*)
        echo "MANTOS_HTTPS_CACHE must be a non-root directory outside the repository" >&2
        exit 2
        ;;
esac
case "$WORK" in
    ""|"/"|"$ROOT"|"$ROOT"/*)
        echo "MANTOS_HTTPS_WORK must be a non-root directory outside the repository" >&2
        exit 2
        ;;
esac
if [ "$CACHE" = "$WORK" ]; then
    echo "MANTOS_HTTPS_CACHE and MANTOS_HTTPS_WORK must be different" >&2
    exit 2
fi
case "$CRATE" in
    /*) ;;
    *) echo "MANTOS_HTTPS_CRATE must be an absolute path" >&2; exit 2 ;;
esac
case "$BIN" in
    *[!A-Za-z0-9_-]*|"") echo "MANTOS_HTTPS_BIN must be a simple binary name" >&2; exit 2 ;;
esac
case "$OUTPUT" in
    ""|/*) ;;
    *) echo "MANTOS_HTTPS_OUTPUT must be an absolute path" >&2; exit 2 ;;
esac
case "$LINKER" in
    ""|/*) ;;
    *) echo "MANTOS_HTTPS_LINKER must be an absolute path" >&2; exit 2 ;;
esac
case "$TARGET" in
    x86_64-unknown-mantos|armv6-unknown-mantos) ;;
    *) echo "usage: $0 [x86_64-unknown-mantos|armv6-unknown-mantos] [build|check]" >&2; exit 2 ;;
esac
case "$MODE" in
    build|check) ;;
    *) echo "usage: $0 [x86_64-unknown-mantos|armv6-unknown-mantos] [build|check]" >&2; exit 2 ;;
esac

mkdir -p "$CACHE" "$(dirname "$WORK")" "$(dirname "$LOCK")"
exec 9>"$LOCK"
flock 9
rm -rf "$WORK/library" "$WORK/target" "$WORK/bin"
mkdir -p "$WORK" "$CACHE/bin/$TARGET"
cp -a "$SOURCE" "$WORK/library"
mkdir -p "$WORK/library/std/src/sys/alloc/mantos"
cp "$ROOT/programs/sdk/src/heap.rs" "$WORK/library/std/src/sys/alloc/mantos/mantos_heap.rs"
mkdir -p "$WORK/library/std/src/sys/net/connection/mantos"
cp "$ROOT/kernel/shared/src/net/dns.rs" "$WORK/library/std/src/sys/net/connection/mantos/mantos_dns_codec.rs"
(
    cd "$WORK/library"
    patch -p1 < "$ROOT/tools/std/mantos.patch"
)
python3 "$ROOT/tools/std/apply_threads.py" "$WORK/library"
python3 "$ROOT/tools/std/apply_unwind.py" "$WORK/library"
cp "$ROOT/programs/sdk/linker_large.ld" "$WORK/"
if [ -n "$LINKER" ]; then
    cp "$LINKER" "$WORK/linker_arm_large.ld"
else
    cp "$ROOT/programs/sdk/linker_arm_large.ld" "$WORK/"
fi
cp "$ROOT/tools/std/x86_64-unknown-mantos.json" "$ROOT/tools/std/armv6-unknown-mantos.json" "$WORK/"

if [ "$TARGET" = armv6-unknown-mantos ]; then
    python3 "$ROOT/tools/std/build_unwind.py" "$TARGET" "$WORK/unwind/$TARGET"
fi

export __CARGO_TESTS_ONLY_SRC_ROOT=$WORK/library
old_ifs=$IFS
IFS=$'\x1f'
flags="--remap-path-prefix=$WORK=/usr/src/mantos-std"
flags="$flags"$'\x1f'"--remap-path-scope=all"
flags="$flags"$'\x1f'"-Clink-arg=-T$WORK/$(if [ "$TARGET" = armv6-unknown-mantos ]; then echo linker_arm_large.ld; else echo linker_large.ld; fi)"
flags="$flags"$'\x1f'"-Clink-arg=--no-pie"
flags="$flags"$'\x1f'"-Clink-arg=-zmax-page-size=4096"
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"getrandom_backend=\"custom\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"curve25519_dalek_backend=\"serial\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"poly1305_backend=\"soft\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"polyval_backend=\"soft\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"aes_backend=\"soft\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"sha2_backend=\"soft\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"sha2_256_backend=\"soft\""
flags="$flags"$'\x1f'"--cfg"
flags="$flags"$'\x1f'"sha2_512_backend=\"soft\""
if [ "$TARGET" = x86_64-unknown-mantos ]; then
    flags="$flags"$'\x1f'"-Clink-arg=--eh-frame-hdr"
else
    flags="$flags"$'\x1f'"-Lnative=$WORK/unwind/$TARGET"
    flags="$flags"$'\x1f'"-Ctarget-cpu=arm1176jzf-s"
    flags="$flags"$'\x1f'"-Crelocation-model=static"
fi
IFS=$old_ifs
export CARGO_ENCODED_RUSTFLAGS="$flags"

if [ "$MODE" = check ]; then
    (
        cd "$CRATE"
        $CARGO +$NIGHTLY check --release --locked --bin "$BIN" \
            "${feature_args[@]}" \
            -Zjson-target-spec -Zbuild-std=std,panic_unwind \
            -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
            --target "$WORK/$TARGET.json" --target-dir "$WORK/target"
    )
    exit 0
fi

(
    cd "$CRATE"
    $CARGO +$NIGHTLY build --release --locked --bin "$BIN" \
        "${feature_args[@]}" \
        -Zjson-target-spec -Zbuild-std=std,panic_unwind \
        -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
        --target "$WORK/$TARGET.json" --target-dir "$WORK/target"
)
cp "$WORK/target/$TARGET/release/$BIN" "$CACHE/bin/$TARGET/$BIN"
if [ -n "$OUTPUT" ]; then
    mkdir -p "$(dirname "$OUTPUT")"
    cp "$CACHE/bin/$TARGET/$BIN" "$OUTPUT"
fi
wc -c "$CACHE/bin/$TARGET/$BIN"
