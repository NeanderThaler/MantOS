# PC kernel-set boot handoff

## Goal

Implement issue #23 for the PC: boot the 64-bit kernel from `/MantOS/kernel/current/kernel.sys`, verify its `set.yml`, fall back to `fallback`, and retain the old fixed-sector image as a last resort. The pre-kernel must find the first FAT32 partition, handle long and lowercase names, arbitrary cluster sizes and fragmented files, use fixed buffers without allocation, and reject invalid sizes, cluster numbers, loops, truncation, and partition overruns. Each set contains `version` (at most 40 characters), `kernel: kernel.sys`, `size`, and `sha256`. SHA-256 and size are checked before entry. A damaged/missing `current` selects `fallback` with screen and serial messages; if both fail, a valid legacy image is tried, otherwise startup stops clearly. The kernel image may grow beyond 512 KiB, subject to the E820-checked memory layout (at least 4 MiB), and must not overwrite the pre-kernel, stack, memory map, or video memory. The selected set is handed to and reported by the 64-bit kernel. `make copystuff` promotes a valid old `current` to `fallback` before installing the new set. Host and QEMU tests must cover the reader, SHA-256, damage, missing folders, legacy loading, and a kernel over 600 KiB; user disk images must never be modified by tests. Modules, `next`, and the Pi are not part of this task.

Later corrections that remain binding: WSL had frozen; builds and emulators must not run with a working directory in `/mnt/c`; use `.github/skills/mantos-checks/dev.sh` or `check.sh`, one heavy check at a time, and stop only one's own processes by PID. The final instruction allowed one WIP commit despite the earlier no-commit rule, but still forbids pushing.

## Rules

- Worktree: `C:\Projects\MantOS-pcboot`; branch: `agent/pcboot`.
- Do not push. Do not touch other workers' USB, telnet/fileserver/passwd, messages, kernel-log, or disk-cache files.
- Build/test through `dev.sh` or `check.sh`; keep one heavy build/check/emulator at a time.
- Tests use copies of disk images. Do not commit secrets, `.env`, passwords, tokens, logs, screenshots, or build output.
- The coordinator supplied `.github/skills/mantos-checks/dev.sh`; it is not part of this change and is not committed.

## State

Finished in the worktree:

- `boot/kernelCpp/Fat32.cpp/.h`: allocation-free FAT32 mount, path lookup, short/long-name matching, directory and file cluster walking, bounds/loop checks, and sector cache.
- `boot/kernelCpp/Sha256.cpp/.h`: freestanding SHA-256.
- `boot/kernelCpp/KernelSet.cpp/.h`: `set.yml` parsing and `kernel_set_paths()`; the latter fixes the previous missing `/MantOS/kernel/` prefix in `kernel_path`.
- `boot/kernelCpp/Kernel.cpp`: tries `current`, `fallback`, then legacy LBA 1; stages at `0x2000000`, copies to `0x100000`, checks E820, and writes the selection word at `0x9004` (`current=1`, `fallback=2`, `legacy=0`).
- `boot/kernelCpp/drivers/Disk.h`: exposes the ATA sector count.
- `boot/stage2/boot_stage2.asm` and new `boot/stage2/root_loader.asm`: entry jump, E820 preservation, bounded LBA28 root-file loading with a low bounce sector and segment-window copies. The old CHS/16-bit loader path is bypassed.
- `kernel/x64/linker.ld`, `entry.asm`, `boot.rs`, `main.rs`, `process/physical.rs`: image-end checking, BSS clearing, selected-set reporting, boot stack at `0x900000`, and BSS limit `0x800000`.
- `Makefile`: removes the 512 KiB image gate/padding, uses `kernel_set.py` in `copystuff`, enables section GC, and tracks the stage-2 include.
- `tools/kernel_set.py`: mtools-based install/check/write; promotes a valid old `current` to `fallback`; temporary files stay under `target/`.
- `tools/conformance.py` and `tools/conformance_test.py`: copied-disk preparation installs stage 1, stage 2, `KERNEL.SYS`, and the kernel set; fixed-size kernel-slot handling is removed.
- `tools/dns_qemu_test.py`, `fetch_qemu_test.py`, `ping_qemu_test.py`, `tcp_connect_qemu_test.py`: use the same boot-stage preparation on their copies.
- `tools/pc_boot_test.cpp/.py`: host SHA/FAT/parser tests, including fragmented files, long and short names, 1/8 sectors per cluster, loops, truncation, wrong sizes/checksums, and production path construction.
- `tools/pc_boot_qemu_test.py`: disposable-copy QEMU scenarios for `current`, damaged `current`, missing sets plus legacy, and a 700000-byte kernel. It stops each VM by PID.
- `tools/run_tests.sh`: includes the C++ host test.
- Documentation updated: `README.md`, `#documentation/architecture.md`, `boot.md`, `kernel.md`, `pre-kernel.md`, `runtime-module-updates.md`, and `settings.md`.

Half done / not finished:

- The final required `check.sh ... pc` has not ended in `ALL OK`. A complete run passed `PC in QEMU` but failed the following HTTP test before the network-test setup fix. The HTTP test was subsequently run successfully on its own. The last final-check attempt was stopped for the PC restart; no result is claimed for it.
- The last focused four-case QEMU run predates the final stage-2 cluster-bound edit; the later full-check `PC in QEMU` stage passed after that edit, but the standalone four-case script was not rerun afterward.
- No physical PC test, Pi test, module/`next` implementation, or final full `tools/run_tests.sh` run was completed.

## Design decisions and why

- Stage 1 remains unchanged. Its old CHS/fixed-24-sector loader is retained for compatibility, but test disk preparation installs the current stage 1 because the supplied base image contained an older MBR.
- Stage 2 needs only the root `KERNEL.SYS`; the C++ pre-kernel implements the full nested FAT32 reader. This avoids putting a large second FAT implementation in 16-bit assembly.
- The real-mode loader uses LBA28 DAP reads and copies each sector through an ES:DI window. This avoids 16-bit offset wrap above `0xFFFF`.
- The 64-bit image is staged at `0x2000000` and copied to `0x100000` only after size/hash validation. Its nominal capacity is `0x700000`; BSS ends by `0x800000`; the Rust boot stack is `0x900000..0x910000`.
- Legacy recovery remains exactly 512 KiB at LBA 1 and requires the existing image-end magic. The pre-kernel loaded by stage 2 is capped at `0xF5000` bytes from `0xB000`.
- The old fixed-sector 512 KiB limit was removed from the Makefile and test preparation. Remaining limits are memory-layout and format limits, not the old file-slot limit.

Tried and rejected:

- Editing the legacy CHS/segment FAT loader in place: repeated diagnostics showed 16-bit wrap and cluster/FAT errors; those edits were reverted.
- A draft `boot/stage2/fat32_loader.asm`: deleted; it was not integrated or validated.
- Relocating the pre-kernel to 1 MiB: reverted because it was unnecessary and would collide with the 64-bit image window.
- Running builds/emulators directly in `/mnt/c`: abandoned after WSL freezes; use `dev.sh` instead.

## Findings

Proven measurements and causes:

- Last measured artifacts: `kernel.sys` 26424 bytes, `kernel/x64/kernel64.bin` 140336 bytes, `boot/stage2/boot_stage2.bin` 1815 bytes.
- The large-kernel QEMU case used a 700000-byte padded image and selected `current`.
- A stage-2 memory dump showed the file data variables before `init`; adding `jmp init` fixed execution reaching the data instead of code.
- Source/disassembly review proved that `kernel_path` omitted the `/MantOS/kernel/` prefix. `kernel_set_paths()` now constructs both paths through one bounded helper, and the host regression covers it.
- The supplied base disk's MBR differed from the current stage-1 binary; copied-disk preparation now installs the current stage 1 without changing the partition table.
- Focused serial output proved `current`, damaged-`current` to `fallback`, missing sets to `legacy`, and the large image all reached `K6` and the kernel shell.

Suspected or not proven:

- Physical PC behavior and real ATA hardware are untested.
- The final combined PC/HTTP check result is unknown after the last setup fix; the standalone HTTP pass is not a substitute for `ALL OK`.
- The old stage-1 fixed 24-sector/CHS limitations remain and are not claimed solved by this task.

## Tests

- `python3 tools/pc_boot_test.py`: passed after the production path-helper and short/long-name fixture changes; C++ reader was unchanged by later network-test edits.
- `python3 -m unittest tools.conformance_test`: 22 tests passed after fixture/metadata changes. The final prekernel-copy addition to `_install_stage2` was mocked in those tests and was not followed by another full unittest run.
- `python3 '#documentation/validate_docs.py'`: passed after the final documentation edits.
- `dev.sh ... bash -c 'make bootkernel kernel64_image fetch_image worker_image hello_image && python3 tools/fetch_qemu_test.py ...'`: compiled successfully and printed `ALL LOCAL FETCH QEMU CASES PASSED` and `ALL FETCH QEMU CASES PASSED` after the network setup fix.
- `python3 tools/pc_boot_qemu_test.py --disk ... --kernel ...`: all four focused cases passed before the final stage-2 bounds edit; see the state caveat above.
- `check.sh /mnt/c/Projects/MantOS-pcboot pc`: host/build stages and `PC in QEMU` passed in one run; `HTTP in QEMU` failed with `RuntimeError: timeout waiting for the network address: b''` before the fix. The final rerun was stopped and did not produce `ALL OK`.

## Known faults and open questions

- Required final `ALL OK` is still missing.
- `tools/pc_boot_qemu_test.py` depends on mtools `mdel`/`mrd` for the missing-folder fixture; it passed once, but should be rerun with the final tree.
- Stage 1 still has legacy CHS and fixed-size limitations. Stage 2 has a pre-kernel size cap; the 64-bit set has the reserved memory-window cap; legacy recovery remains 512 KiB.
- Runtime module loading, `next`, watchdog fallback, and Pi behavior are intentionally not implemented here.

## Next steps

1. Use the coordinator's `dev.sh`/`check.sh` flow, with one heavy check at a time, and rerun `check.sh /mnt/c/Projects/MantOS-pcboot pc` on the final tree. Require `ALL OK`; inspect the HTTP serial log if it fails again.
2. Rerun `tools/pc_boot_qemu_test.py` for `current`, `damaged`, `missing`, and `large` on the final tree and retain the serial output for each case.
3. Rerun the host C++/conformance/documentation tests through `dev.sh`, review the final diff for unintended files or secrets, and leave the result for coordinator review. Do not push.

## Useful files outside the worktree

- `/home/martin/.cache/mantos-qa/dev/MantOS-pcboot`: fast WSL-disk build copy used by `dev.sh`.
- `/home/martin/.cache/mantos-qa/checks/MantOS-pcboot`: copied `check.sh` tree and its logs.
- `/home/martin/.cache/mantos-qa/checks/MantOS-pcboot/target/disk.img`: base disk used by checks; tests copy it.
- `/home/martin/.cache/mantos-qa/root/usr/bin`: mtools and QEMU helpers.
- `/mnt/c/Projects/MantOS/mantoshdd.img`: original user disk image; never modify it in tests.
