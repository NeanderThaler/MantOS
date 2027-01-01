#!/usr/bin/env bash
# Check the pinned compiler for the MantOS host. Use clif to link the static Cranelift backend.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
nightly=nightly-2026-12-01
revision=75a3786afbc93bbddf2c0259033b63957b45ace1
cache=${MANTOS_STD_CACHE:-$HOME/.cache/mantos-qa/std}
[[ -f "$cache/library/std/src/sys/mantos.rs" ]] || { echo 'Run tools/std/build.sh first' >&2; exit 1; }
rustc +"$nightly" -Vv | grep -Fx "commit-hash: $revision"
mkdir -p "$root/target"
exec 9>"$root/target/rustc-build.lock"
flock 9
work="$root/target/rustc-source"
mkdir "$work"
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -fsSL "https://codeload.github.com/rust-lang/rust/tar.gz/$revision" | tar -xz --strip-components=1
python3 "$root/tools/rustc/rustc_mantos_target.py" "$work"
# The MantOS loader accepts static images. Use the existing buffered file path
# rather than memmap2's unsupported non-Unix backend.
sed -i 's/^crate-type = \["dylib"\]$/crate-type = ["rlib"]/' compiler/rustc_driver/Cargo.toml
sed -i 's/target_arch = "wasm32"/any(target_arch = "wasm32", target_os = "mantos")/g' \
    compiler/rustc_data_structures/{Cargo.toml,src/memmap.rs}
# MantOS does not support runtime x86 feature detection; use scalar fallbacks.
sed -i -E 's/^(sha[12]) = ("[^"]+")$/\1 = { version = \2, features = ["force-soft"] }/' compiler/rustc_span/Cargo.toml
sed -i 's/any(target_arch = "x86", target_arch = "x86_64") =>/all(not(target_os = "mantos"), any(target_arch = "x86", target_arch = "x86_64")) =>/' \
    compiler/rustc_span/src/analyze_source_file.rs
# The driver is part of the executable, not a dynamically loaded library.
cat >> compiler/rustc_session/src/filesearch.rs <<'RS'
#[cfg(target_os = "mantos")]
pub unsafe fn dll_path(_: *mut std::ffi::c_void) -> Result<PathBuf, String> {
    // MantOS supplies a program name, not a canonical path, in argv[0].
    Ok(PathBuf::from("/bin/rustc"))
}
RS
# No POSIX signal handler on MantOS. Interrupt polling is separate work.
sed -i 's/not(target_family = "wasm")/not(any(target_family = "wasm", target_os = "mantos"))/' \
    compiler/rustc_driver_impl/Cargo.toml
sed -i '/^pub fn install_ctrlc_handler()/,/^}/s/not(target_family = "wasm")/not(any(target_family = "wasm", target_os = "mantos"))/' \
    compiler/rustc_driver_impl/src/lib.rs
# Reject external plugins through the driver's normal diagnostic path.
metadata=compiler/rustc_metadata/src/host_dylib.rs
sed -i -E '/^(fn (attempt_load_dylib|load_dylib)|pub unsafe fn load_symbol_from_dylib)/i #[cfg(not(target_os = "mantos"))]' "$metadata"
cat >> "$metadata" <<'RS'
#[cfg(target_os = "mantos")]
pub unsafe fn load_symbol_from_dylib<T: Copy>(path: &Path, _: &str) -> Result<T, DylibError> {
    Err(DylibError::DlOpen(path.display().to_string(), "MantOS supports static linking only".into()))
}
RS
export RUSTC_BOOTSTRAP=1 __CARGO_TESTS_ONLY_SRC_ROOT="$cache/library"
export CFG_RELEASE=1.102.0-nightly CFG_RELEASE_CHANNEL=nightly CFG_VER_HASH="$revision"
export CFG_COMPILER_HOST_TRIPLE=x86_64-unknown-mantos CFG_COMPILER_BUILD_TRIPLE=x86_64-unknown-linux-gnu
export CFG_VERSION="$(rustc +"$nightly" -V | cut -d' ' -f2-)" CFG_PREFIX=/ CFG_LIBDIR_RELATIVE=lib RUSTC_INSTALL_BINDIR=bin
export CFG_DEFAULT_CODEGEN_BACKEND=cranelift
# Use getrandom's x86 hardware backend only for the target, not build scripts.
export CARGO_TARGET_X86_64_UNKNOWN_MANTOS_RUSTFLAGS='--cfg getrandom_backend="rdrand"'
case ${1:-check} in
    check) action=(check) ;;
    build|clif)
        if [[ $1 == clif ]]; then
            python3 "$root/tools/rustc/rustc_clif_host.py" "$work"
            python3 "$root/tools/rustc/rustc_clif.py"
            cargo +"$nightly" metadata --format-version 1 --filter-platform x86_64-unknown-linux-gnu >/dev/null
        fi
        # Keep metadata unoptimized to avoid a crash in the pinned LLVM build.
        action=(build --release --config profile.release.package.rustc_metadata.opt-level=0)
        export CARGO_PROFILE_RELEASE_STRIP=symbols CARGO_PROFILE_RELEASE_OPT_LEVEL=1
        export CARGO_TARGET_X86_64_UNKNOWN_MANTOS_RUSTFLAGS+=" -Clink-arg=-T$root/programs/sdk/linker_large.ld -Clink-arg=--eh-frame-hdr -Clink-arg=--no-pie -Clink-arg=-zmax-page-size=4096"
        ;;
    *) echo 'expected check, build or clif' >&2; exit 2 ;;
esac
cargo +"$nightly" "${action[@]}" --locked -p rustc-main -Zjson-target-spec \
    --target "$root/tools/std/$CFG_COMPILER_HOST_TRIPLE.json" --target-dir "$root/target/rustc-check" \
    -Zbuild-std=std,panic_unwind -Zbuild-std-features=compiler-builtins-mem,panic-unwind
