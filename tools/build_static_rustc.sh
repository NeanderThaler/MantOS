#!/usr/bin/env bash
# Source: Rust compiler, https://github.com/rust-lang/rust, commit 79424056b.
# License: MIT OR Apache-2.0; adapted from bjorn3/rust, same license.
# Build script for the MantOS rustc study; it does not modify MantOS sources.
set -euo pipefail

COMMIT=79424056b05eaa9563d16dfab9b9a0c8f033f220
TOOLCHAIN=nightly-2024-04-13
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
OUT=${STATIC_OUT:-$HOME/rustc-study/static}
WORK=${1:-$PWD/rustc-static-work}
MANTOS_REPO=${MANTOS_REPO:-}
if [[ -z "$MANTOS_REPO" && -f "$HERE/../programs/sdk/Cargo.toml" ]]; then
    MANTOS_REPO=$(cd "$HERE/.." && pwd)
fi
if [[ -z "$MANTOS_REPO" || ! -f "$MANTOS_REPO/programs/sdk/Cargo.toml" ]]; then
    echo "Set MANTOS_REPO to the MantOS repository" >&2
    exit 1
fi
if [[ -f "$HERE/static-rustc.patch" ]]; then
    PATCH=$HERE/static-rustc.patch
else
    PATCH=$HERE/rustc-static.patch
fi

fail() { echo "error: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "missing $1"; }
need git; need curl; need rustup; need cargo; need python3; need strip
# The folder is removed at the end, so it must be a new one.
[[ ! -e "$WORK" ]] || fail "$WORK exists already"
mkdir -p "$OUT" "$WORK"
cleanup() {
    status=$?
    if [[ $status -eq 0 ]]; then rm -rf "$WORK"; fi
}
trap cleanup EXIT

setup_musl() {
    if command -v musl-gcc >/dev/null 2>&1; then
        MUSL_GCC=$(command -v musl-gcc)
        return
    fi
    need dpkg-deb
    local root=$WORK/musl-root local=$WORK/musl-local
    mkdir -p "$root" "$local/bin" "$local/lib" "$local/include" "$WORK/musl-packages"
    local pkg
    for pkg in musl musl-dev musl-tools; do
        curl -fsSL "https://archive.ubuntu.com/ubuntu/pool/universe/m/musl/${pkg}_1.2.5-3build1_amd64.deb" \
            -o "$WORK/musl-packages/$pkg.deb"
        dpkg-deb -x "$WORK/musl-packages/$pkg.deb" "$root"
    done
    cp -a "$root/usr/include/x86_64-linux-musl/." "$local/include/"
    cp -a "$root/usr/lib/x86_64-linux-musl/." "$local/lib/"
    cp -a "$root/usr/lib/ld-musl-x86_64.so.1" "$local/lib/"
    local gcc src
    gcc=$(command -v x86_64-linux-gnu-gcc)
    for src in libgcc.a libgcc_eh.a; do
        src=$($gcc -print-file-name=$src)
        [[ -f "$src" ]] && cp -a "$src" "$local/lib/"
    done
    cat > "$local/musl-gcc.specs" <<EOF
%rename cpp_options old_cpp_options

*cpp_options:
-nostdinc -isystem $local/include -isystem include%s %(old_cpp_options)

*cc1:
%(cc1_cpu) -nostdinc -isystem $local/include -isystem include%s

*link_libgcc:
-L$local/lib -L .%s

*libgcc:
libgcc.a%s %:if-exists(libgcc_eh.a%s)

*startfile:
%{shared:;static-pie:$local/lib/rcrt1.o; :$local/lib/Scrt1.o} $local/lib/crti.o crtbeginS.o%s

*endfile:
crtendS.o%s $local/lib/crtn.o

*link:
-dynamic-linker $local/lib/ld-musl-x86_64.so.1 -nostdlib %{shared:-shared} %{static:-static} %{static-pie:-static -pie --no-dynamic-linker} %{rdynamic:-export-dynamic}
EOF
    cat > "$local/bin/musl-gcc" <<EOF
#!/bin/sh
exec x86_64-linux-gnu-gcc "\$@" -specs "$local/musl-gcc.specs"
EOF
    cat > "$local/bin/musl-g++" <<EOF
#!/bin/sh
exec x86_64-linux-gnu-g++ "\$@" -specs "$local/musl-gcc.specs"
EOF
    printf '#!/bin/sh\nexec x86_64-linux-gnu-ar "$@"\n' > "$local/bin/musl-ar"
    printf '#!/bin/sh\nexec x86_64-linux-gnu-ranlib "$@"\n' > "$local/bin/musl-ranlib"
    chmod +x "$local/bin/"*
    MUSL_GCC=$local/bin/musl-gcc
}

setup_musl
SRC=$WORK/src
mkdir -p "$SRC"
git -C "$SRC" init -q
git -C "$SRC" remote add origin https://github.com/rust-lang/rust.git
git -C "$SRC" fetch --depth=1 origin "$COMMIT"
git -C "$SRC" checkout -q FETCH_HEAD
git -C "$SRC" submodule update --init --depth=1 library/stdarch
git -C "$SRC" apply --check "$PATCH"
git -C "$SRC" apply "$PATCH"

rustup toolchain install "$TOOLCHAIN" --profile minimal
rustup target add x86_64-unknown-linux-musl x86_64-unknown-none --toolchain "$TOOLCHAIN"
SYSROOT=$(rustc +"$TOOLCHAIN" --print sysroot)

export RUSTC_BOOTSTRAP=1
export CFG_VERSION='1.79.0-nightly (79424056b 2024-04-12)'
export CFG_RELEASE='1.79.0-nightly'
export CFG_VER_HASH=$COMMIT
export CFG_VER_DATE='2024-04-12'
export CFG_RELEASE_CHANNEL='nightly'
export CFG_COMPILER_BUILD_TRIPLE='x86_64-unknown-linux-gnu'
export CFG_COMPILER_HOST_TRIPLE='x86_64-unknown-linux-musl'
export CFG_DEFAULT_CODEGEN_BACKEND='cranelift'
export CFG_DEFAULT_LINKER=$MUSL_GCC
export CFG_LIBDIR_RELATIVE='lib'
export RUSTC_INSTALL_BINDIR='bin'
export CARGO_TARGET_DIR=$WORK/target
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=$MUSL_GCC
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=+crt-static -C link-arg=-static'

cd "$SRC"
nice -n 19 ionice -c3 cargo +"$TOOLCHAIN" build --manifest-path compiler/rustc/Cargo.toml \
    --release --target x86_64-unknown-linux-musl --features cranelift -j4 \
    > "$WORK/cargo-build.log" 2>&1 || { tail -20 "$WORK/cargo-build.log"; exit 1; }
nice -n 19 ionice -c3 cargo +"$TOOLCHAIN" rustc --manifest-path compiler/rustc/Cargo.toml \
    --release --target x86_64-unknown-linux-musl --features cranelift -j4 \
    -- -C relocation-model=static -C link-arg=-no-pie \
    > "$WORK/cargo-link.log" 2>&1 || { tail -20 "$WORK/cargo-link.log"; exit 1; }
cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/rustc-main" "$OUT/rustc-static"
strip --strip-all "$OUT/rustc-static"

file "$OUT/rustc-static"
ldd "$OUT/rustc-static" > "$WORK/ldd.log" 2>&1 || true
grep -Eq 'not a dynamic executable|statically linked' "$WORK/ldd.log" || {
    cat "$WORK/ldd.log"; fail "rustc has runtime libraries";
}
"$OUT/rustc-static" --version | tee "$WORK/version.log"
grep -q 79424056b "$WORK/version.log" || fail "wrong compiler version"

mkdir -p "$WORK/programs" "$WORK/kernel/shared/src"
cp -a "$MANTOS_REPO/programs/sdk" "$WORK/programs/sdk"
for f in yaml.rs message_abi.rs sha256.rs; do
    cp "$MANTOS_REPO/kernel/shared/src/$f" "$WORK/kernel/shared/src/$f"
done
python3 - "$WORK" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1])
p = root / 'programs/sdk/src/heap.rs'
s = p.read_text()
s = s.replace('user.checked_add(size).is_none_or(|end| end > base + length)',
              'user.checked_add(size).map_or(true, |end| end > base + length)')
s = s.replace('format_args!("{}", info.message())', 'format_args!("{:?}", info.message())')
p.write_text(s)
PY

SDK_FLAGS='-Zcrate-attr=feature(byte_slice_trim_ascii,panic_info_message)'
RUSTC_BOOTSTRAP=1 RUSTFLAGS="$SDK_FLAGS" cargo +"$TOOLCHAIN" build --release \
    --target x86_64-unknown-none --manifest-path "$WORK/programs/sdk/Cargo.toml" \
    --target-dir "$WORK/sdk-target" -j4 > "$WORK/sdk.log" 2>&1
RUSTC_BOOTSTRAP=1 RUSTFLAGS="$SDK_FLAGS" cargo +"$TOOLCHAIN" build --release \
    --target x86_64-unknown-none --features alloc --manifest-path "$WORK/programs/sdk/Cargo.toml" \
    --target-dir "$WORK/sdk-alloc-target" -j4 > "$WORK/sdk-alloc.log" 2>&1
mkdir -p "$WORK/alloc/src"
cat > "$WORK/alloc/Cargo.toml" <<'EOF'
[package]
name = "mantos-alloc-test"
version = "0.1.0"
edition = "2021"
[dependencies]
mantos-sdk = { path = "../sdk", features = ["alloc"] }
EOF
cat > "$WORK/alloc/src/main.rs" <<'EOF'
#![no_std]
#![no_main]
use mantos_sdk as sdk;
extern crate alloc;
use alloc::{string::String, vec::Vec};
#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut values = Vec::new();
    for n in 0..128 { values.push(n); }
    let mut text = String::from("alloc");
    text.push_str(": ok");
    sdk::write_str(&text);
    0
}
EOF

compile_case() {
    local name=$1 src=$2 sdk=$3 deps=$4 output=$5
    "$OUT/rustc-static" "$src" --crate-name "$name" --crate-type bin --edition=2021 \
        --sysroot "$SYSROOT" --target x86_64-unknown-none -C panic=abort \
        -Zthreads=1 -Ccodegen-units=1 --emit=obj="$output" \
        -L "dependency=$deps" --extern "mantos_sdk=$sdk"
    test -s "$output"
}
compile_case hello "$MANTOS_REPO/programs/hello/src/main.rs" \
    "$WORK/sdk-target/x86_64-unknown-none/release/libmantos_sdk.rlib" \
    "$WORK/sdk-target/x86_64-unknown-none/release/deps" "$WORK/hello.o"
compile_case alloc "$WORK/alloc/src/main.rs" \
    "$WORK/sdk-alloc-target/x86_64-unknown-none/release/libmantos_sdk.rlib" \
    "$WORK/sdk-alloc-target/x86_64-unknown-none/release/deps" "$WORK/alloc.o"

if [[ "$PATCH" != "$OUT/static-rustc.patch" ]]; then cp "$PATCH" "$OUT/static-rustc.patch"; fi
if [[ "$HERE" != "$OUT" ]]; then cp "$HERE/build_static_rustc.sh" "$OUT/build.sh"; fi
sha256sum "$OUT/rustc-static" > "$OUT/rustc-static.sha256"
echo "static rustc and hello/alloc checks passed"
