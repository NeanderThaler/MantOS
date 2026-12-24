# std trial

`build.sh` uses the fixed `nightly-2026-12-01` toolchain and its `rust-src` component. It copies the library to `$HOME/.cache/mantos-qa/std/library`, applies `mantos.patch`, and builds the ordinary `stdhello` and `stdhello-panic` programs for both JSON targets. It does not edit the rustup toolchain or the normal MantOS build.

Run from WSL:

```sh
bash tools/std/build.sh
```

Outputs and all Cargo target directories stay in `$HOME/.cache/mantos-qa/std`. Set `MANTOS_STD_CACHE` to use another cache. The patch is 483 lines. `check.py` runs the PC binaries in a disposable QEMU disk and checks arguments, output, and panic failure; it needs the PC kernel and `telnetd` build artifacts.
