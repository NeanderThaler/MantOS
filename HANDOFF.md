# Storage I/O handoff

## Goal

Make PC FAT32 file reading and writing much faster without weakening power-loss behavior. The work includes multi-sector ATA transfers, bounded neighbouring-cluster runs, a single in-memory FAT sector, measured folder/program/file workloads, cache-versus-no-cache measurements, randomized model and power-loss tests, filesystem checks, documentation, and a final `check.sh pc` result of `ALL OK`.

Important corrections and requirements from the review:

- Start the FAT32 redesign from `HEAD`; do not keep the first implementation with two allocators, two cleanup paths, two file-write paths, or run searches in several places.
- `Fat32` owns one `FatSector { index, bytes, dirty }`. All FAT entry reads use it. `set_fat_entry` changes only that buffer and marks it dirty. Dirty sectors go to all FAT copies on a sector switch and in `flush()` before the device flush.
- Every directory-sector write must be preceded by a flush when FAT entries changed, including `grow_directory` and `delete_file`.
- Failed buffered writes must be visible to the caller. Reload the device sector, avoid stale dirty data, and preserve rollback behavior and existing failure tests. Write-count-sensitive tests may be adapted, not their promises.
- Allocate clusters ascending: mark the new cluster end-of-chain, then link its predecessor.
- Remove `allocate_write_chain`, `allocate_chain_high`, `find_free_run`, `update_fat_entries`, `free_cluster_range`, `free_contiguous_chain`, `free_existing_chain_small`, and `FAT_BATCH_CLUSTERS`.
- Use one run finder for `read_file`, `read_file_range`, and file writing. It returns first LBA, neighbouring sector count, and the position after the run. Maximum run length is 256 sectors; partial sectors use a sector buffer.
- `stage_file_data` should share the write loop where practical. The current implementation uses one loop with buffered old-data sectors and run writes for aligned new data.
- `fat32.rs` must be at most 100 lines longer than `HEAD`, preferably shorter.
- Measure the cache with and without the simplified FAT32 code. If it improves folders and program startup by less than about 20%, remove `block_cache.rs`, its tests, and `cached-tests` completely. If retained, pages must not be freed and reallocated while the cache is in use.
- Add randomized write/append/delete/create-folder model tests over several seeds and about a hundred steps, with power loss at a random point and FAT checks for duplicate ownership and free clusters referenced by files.
- Finish with `check.sh pc` ending `ALL OK`. Report before/first-version/new-version measurements, line counts, kernel sizes, interrupt-disabled time, and why power loss is no more dangerous.

## Rules

- Work only in `C:\Projects\MantOS-cache`, branch `agent/cache`. Do not touch other agents' files. No push.
- Builds, tests, Python build scripts, and emulators must run through `.github/skills/mantos-checks/dev.sh` or `check.sh`, with commands executed in WSL's own disk copy, never with a build/emulator working directory under `/mnt/c`.
- Run one build or heavy check at a time. Use the existing shared emulator lock and do not kill other agents' processes.
- The supplied untracked `.github/skills/mantos-checks/dev.sh` is coordinator-provided, not my change. It is locally excluded from this commit.
- Do not commit secrets, `.env`, passwords, tokens, logs, lock files, screenshots, QA files, or build output.

## State

Finished in the shared code:

- `kernel/shared/src/block.rs`: checked multi-sector validation and default `read_sectors`/`write_sectors` methods. Runs may leave a prefix after a later-sector error; single-sector behavior is unchanged.
- `kernel/shared/src/fat32.rs`: rebuilt from `HEAD` with one FAT-sector buffer, ascending allocation, one `file_run`, one read loop, one staging write loop, and one `free_chain`. The current diff is 368 insertions and 327 deletions (net +41 lines), including formatting.
- `kernel/shared/src/block_cache.rs`: new write-through LRU cache. It is a `BlockDevice`, delegates `flush`, invalidates touched run sectors, and keeps allocated pages until `Drop` rather than freeing/reallocating them during eviction.
- `kernel/shared/src/lib.rs` and `kernel/shared/Cargo.toml`: export the cache and its `cached-tests` feature.
- `kernel/shared/tests/block.rs`: multi-sector validation/order tests.
- `kernel/shared/tests/fat32.rs`: cached test wrapper, run/ranged-read/power-loss tests, and the randomized model/power-loss/FAT-integrity test. There are 36 tests in the last run.
- `kernel/shared/tests/block_cache.rs`: three randomized model, failure, memory-full, and LRU tests.
- `kernel/x64/src/drivers/ata.rs`: multi-sector LBA28/LBA48 read/write commands, capped at 256 sectors for LBA48 and 255 for LBA28.

Half done:

- `kernel/x64/src/fs/mod.rs` is deliberately in a temporary UNCACHED state: `PcDevice = AtaDrive`, the `Cached` import is removed, and `Cached::new` is removed from `mount`. This was done for the uncached measurement. The cached version is saved at `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\fs-mod-cached.rs`.
- The uncached QEMU measurement was stopped before producing numbers. No cache keep/remove decision has been proven yet.
- `#documentation/kernel.md` still contains the earlier complex-version measurements and cache description. It has not been updated for the simplified design.

Not started or not completed on this exact state:

- Final uncached QEMU numbers and cache decision.
- Current `fsck.fat` check on a copy of the final image.
- Current final `check.sh pc`; the earlier `ALL OK` was for the rejected complex implementation.
- Current interrupt-disabled-time measurement.
- Final documentation update and final Pi/PC size report after the cache decision.

## Design decisions and why

- The first complex FAT32 implementation was rejected because it added about 582 diff lines and duplicated allocation, cleanup, staging, and run-search logic. It was restored from `HEAD` and replaced with the smaller design above.
- FAT changes are buffered in one sector. This makes allocation/freeing of many clusters in one FAT sector require one write per FAT copy instead of one write per entry.
- The buffered sector is written directly to every FAT copy. Reading every copy before every write caused the scaling test to fail (6 reads for 100 clusters versus 78 for 800); removing those redundant reads made the scaling test pass.
- Full aligned file runs use the caller's input/output slices. This avoids a 128 KiB run buffer on the 16 KiB kernel stack. Old append data and partial sectors use one 512-byte buffer.
- The cache is write-through. A write reaches the device before returning, and `flush` is delegated. Large runs bypass the cache and invalidate cached copies.
- The existing PC filesystem guard still disables interrupts for a whole filesystem operation. That old locking issue was not redesigned or fixed.

## Findings

Proven measurements from QEMU block statistics (time / bytes / operations / flushes):

| Workload | HEAD baseline | First complex version | Simplified + cache |
| --- | --- | --- | --- |
| List 40 files | 0.017 s / 6,656 B / 13 reads | 0.007 s / 2,048 B / 4 reads | 0.007 s / 2,560 B / 5 reads |
| Start `/bin/desktop` | 0.801 s / 524,800 B / 1,025 reads | 0.492 s / 166,912 B / 326 reads | 0.380 s / 126,464 B / 247 reads |
| Read 1 MiB | 10.585 s / 6,986,752 B / 13,646 reads | 1.087 s / 1,108,480 B / 2,165 reads | 1.151 s / 1,108,480 B / 2,165 reads |
| Write 1 MiB | 14.826 s / 3,146,240 B / 6,145 writes / 2 | 1.467 s / 1,081,856 B / 2,113 writes / 2 | 0.564 s / 1,102,336 B / 2,153 writes / 2 |
| Write 40 x 100-byte files | 3.506 s / 89,600 B / 175 writes / 86 | 0.447 s / 89,600 B / 175 writes / 86 | 0.405 s / 89,600 B / 175 writes / 89 |

The simplified cached run printed `verify-ok` for both the 1 MiB input and output. The uncached run has no measurements.

Kernel sizes measured from builds:

- PC `kernel64.bin`: 141,872 bytes at `HEAD`; 147,904 bytes in the simplified cached build.
- Pi `mantos-system.bin`: 644,860 bytes at `HEAD`; 642,852 bytes in the simplified build. The Pi does not use the PC cache integration.

A previous calibrated interrupt-disabled filesystem-guard measurement was about 14.38 s before and 2.11 s for the first complex version. It has not been remeasured for this version. The whole-operation guard remains an open old fault.

Suspected but not proven:

- Directly writing the active buffered FAT sector to every copy preserves the active entry bytes but does not independently preserve different reserved high nibbles in other copies. Review this against the damaged-FAT requirements before finalizing.
- Cache retention is not decided because the uncached measurement is missing.

## Tests

Commands use the full path `C:\Projects\MantOS-cache\.github\skills\mantos-checks\dev.sh` and worktree `C:\Projects\MantOS-cache` through WSL.

- `dev.sh ... bash -c 'cd kernel/shared && cargo test --test fat32 --test pc_fat32'`: last result 36 FAT32 tests and 21 PC FAT32 tests passed. This was run in the WSL-native dev copy with the current shared FAT32 code, before the temporary PC-only uncached edit.
- `dev.sh ... bash -c 'cd kernel/shared && cargo test --features cached-tests --test fat32 --test block_cache'`: last result 36 FAT32 tests and 3 cache tests passed, including the randomized power-loss test. This was before the temporary PC-only uncached edit; shared code was unchanged afterward.
- `dev.sh ... make kernel64_image`: both the cached build and the subsequent temporary uncached build compiled successfully. Generated binaries were deleted during cleanup.
- `dev.sh ... bash -c 'flock ... python3 .../storage_measure.py simple-cached'`: completed with checksum verification and the numbers above.
- The same command with `simple-uncached` was stopped at the PC restart request; no result.
- `py C:\Projects\MantOS-cache\#documentation\validate_docs.py`: validated 41 documents before the pending documentation update.
- Earlier `check.sh ... pc` ended `ALL OK` for the rejected complex implementation, not for this state. Earlier `fsck.fat` checks found only the same pre-existing unused-cluster/FSInfo issues, not a current final-image result.

## Known faults and open questions

- The uncached measurement and cache decision are missing.
- The PC filesystem configuration is temporarily uncached and must be restored or finalized deliberately.
- Final power-loss failure-injection coverage after any cache decision must be rerun.
- Reserved FAT high-nibble handling in mirrored copies needs review.
- The whole-operation interrupt-disabled guard remains; do not claim per-sector interrupt latency was fixed.
- Physical ATA hardware was not tested; QEMU only.

## Next steps

1. Decide the cache from a real uncached measurement. If retaining it, restore `kernel/x64/src/fs/mod.rs` from `files/fs-mod-cached.rs`; if rejecting it, permanently use `AtaDrive` and remove `block_cache.rs`, `tests/block_cache.rs`, the `cached-tests` feature, and the cache export/wrapper tests.
2. Run the cached and uncached QEMU measurements serially through `dev.sh` and the shared lock, then update `#documentation/kernel.md` with baseline, first-version, and final numbers and the cache decision.
3. Run both shared test configurations, PC and Pi builds, a current `fsck.fat` check on a copy, and finally `check.sh pc` until it ends `ALL OK`.
4. Review the mirrored-FAT high-nibble behavior and rerun failure/power-loss tests after any final FAT change. Measure the interrupt-disabled interval if it is required in the final report.

## Useful files outside the worktree

- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\fs-mod-cached.rs`: saved cached PC filesystem configuration.
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\storage_measure.py`: QEMU harness, now using the WSL-native dev copy and image directory.
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\fat32-head.rs` and `fat32-tests-head.rs`: `HEAD` references.
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\fat32-complex.rs`: rejected first implementation, kept only for comparison.
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\baseline-storage`: isolated `HEAD` source used for size builds.
- `/home/martin/.cache/mantos-qa/dev/storage-measure`: simplified cached QEMU images and serial logs.
- `/home/martin/.cache/mantos-qa/dev/MantOS-cache`: WSL-native development copy; `dev.sh` refreshes it from the worktree.
