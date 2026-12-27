# std trial

See [the standard library guide](<../../#documentation/std.md>) for building, tested behavior, sizes, and remaining work.

## Refresh `mantos.patch`

The patch uses `nightly-2026-12-01` and its `rust-src`. Reproducible comparisons must use the same `MANTOS_STD_WORK`; different workspaces change Cargo crate metadata even with path remapping. Check the patch without changing it with:

```sh
python3 tools/std/refresh_patch.py --check
python3 tools/std/test_refresh_patch.py
```

For a new upstream source tree, first create a patched source copy outside the repository. Apply the old patch there, resolve upstream conflicts manually, and copy `programs/sdk/src/heap.rs` and `kernel/shared/src/net/dns.rs` to the same support locations used by `build.sh`. Then generate the new patch from the upstream and patched trees:

```sh
python3 tools/std/refresh_patch.py \
  --source /path/to/new/rust/library \
  --patched-source /path/to/patched/library \
  --output tools/std/mantos.patch
bash tools/std/build.sh
bash tools/std/crates/build.sh
```

The support files are copied by the build and deliberately excluded from the diff. If the old patch does not apply cleanly to new upstream sources, resolve that conflict before generating a replacement; the script refuses to hide a partial patch application. `--output` without `--patched-source` only regenerates the patch for the selected pinned source tree.
