# RustPython embedding probe for MantOS PC

This is a PC-only compatibility probe for issue #339. It embeds
`rustpython-vm` directly; it does not use the RustPython CLI, PyO3, CPython,
pip, or the Python standard library.

The smallest example evaluates the Python expression `6 * 7` and checks the
returned integer against 42. The crate uses `rustpython-vm =0.6.0` with default
features disabled and only the `compiler` feature. Its lockfile pins the
RustPython Ruff crates to 0.16.5; regenerating the lockfile can select an
incompatible newer AST.

## Host result

Tested with `nightly-2026-12-01` (`rustc 1.100.1`) in WSL on
`x86_64-unknown-linux-gnu`. The locked Ruff crates require Rust 1.96 or newer:

```bash
cd programs/rustpython
cargo +nightly-2026-12-01 test --locked --target x86_64-unknown-linux-gnu
cargo +nightly-2026-12-01 run --locked --target x86_64-unknown-linux-gnu
```

Both tests passed. The program printed:

```text
RustPython evaluated 6 * 7 = 42
```

The tests evaluate Python on a thread with a 16 MiB stack. Rust's default test-thread stack is too
small for RustPython initialization; the probe's main thread does not have this problem.

An initial lockfile with Ruff 0.16.10 failed in `rustpython-codegen` because its
AST types no longer match. Pinning the Ruff family to 0.16.5 fixed that host
build failure.

## Dependency adaptations

- A direct `wide = "=1.5.0"` requirement matches RustPython 0.6.0's published
  lockfile. This avoids the x86 SIMD errors in `wide 1.8.0` and adds `safe_arch`
  to the lockfile.
- `[patch.crates-io]` uses the included `vendor/gethostname` copy of Apache-2.0
  licensed `gethostname 1.1.0`; its license is included. The patch restricts
  `rustix` to Unix/Windows and returns the fixed hostname `mantos` only for
  `target_os = "mantos"`. The normal host Unix implementation is unchanged.
  Cargo's `check-cfg` registration keeps the crate's `deny(warnings)` intact.

The lockfile records the path-patched `gethostname` and the exact `wide` version.

## MantOS cross-build result

The locked crate was built for the custom `x86_64-unknown-mantos` target with
MantOS's patched standard library in `$HOME/.cache/mantos-qa/std`. The build
command was equivalent to:

```bash
cd programs/rustpython
STD="$HOME/.cache/mantos-qa/std"
export __CARGO_TESTS_ONLY_SRC_ROOT="$STD/library"
printf -v SEP '\037'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=/tmp/mantos-std-build=/usr/src/mantos-std${SEP}--remap-path-scope=all${SEP}-Clink-arg=-T$STD/linker_large.ld${SEP}-Clink-arg=--eh-frame-hdr${SEP}-Clink-arg=--no-pie${SEP}-Clink-arg=-zmax-page-size=4096"
cargo +nightly-2026-12-01 build --release --locked \
  -Zjson-target-spec -Zbuild-std=std,panic_unwind \
  -Zbuild-std-features=compiler-builtins-mem,panic-unwind \
  --target "$STD/x86_64-unknown-mantos.json" \
  --target-dir target/mantos
```

The original `errno`/`rustix` and `wide` errors are cleared. Target dependency
inspection selects neither `errno` nor `rustix`; `wide 1.5.0` and the local
`gethostname` both compile for MantOS.

The current build **still fails before producing a MantOS ELF** at three later
dependencies:

- `getrandom 0.4.4`, through `rustpython-common` and `rustpython-host_env`, has
  no MantOS backend and emits its unsupported-target `compile_error!`.
- `stacker 0.1.25`, through `rustpython-ruff_python_parser`, expects POSIX
  `mmap`, `mprotect`, `munmap`, `sysconf`, and related `libc` APIs that MantOS
  does not provide.
- `home 0.5.12`, through `rustyline -> rustpython-host_env`, cannot find
  `home_dir_inner`: the crate implements it only for Windows and Unix, not the
  current MantOS target cfg set.
- `socket2 0.6.7`, directly through `rustpython-host_env`, has no MantOS
  `sys` backend and also reports standard-library networking type mismatches.
- `mac_address 1.2.2`, directly through `rustpython-host_env`, cannot find its
  platform `internal` and `os` modules.

The `getrandom`, `stacker`, and `home` versions also appear in RustPython 0.6.0's
published lockfile, so another version downgrade is not the indicated fix for
those three. RustPython's lock instead selects `socket2 0.6.4` and
`mac_address 1.1.8`; aligning those versions is a separate, untested option.

No ABI or linker result is claimed: compilation stopped before the final link.
No MantOS PC QEMU run, physical-board run, commit, push, or pull request was
performed.

## Next bounded step

First align other dependency versions with RustPython's published lockfile where
that avoids unsupported code, then provide a MantOS `getrandom` backend and
choose the smallest MantOS adaptation for `stacker` and the unused `rustyline` and
other host APIs. Rerun the cross-build and inspect actual undefined symbols and
the final ELF. Only after a MantOS ELF links should a PC disk/QEMU arithmetic
test be added.
