# HDMI console work in progress

## Goal

Mirror all kernel console text from the Raspberry Pi 1 B+ (BCM2835, ARM1176, 512 MB) to a 1920x1200 HDMI monitor, initially to diagnose a fault and later for the desktop. The SPI ST7789 display must keep working independently. Programs drawing on HDMI, the desktop, and keyboard input are not part of this task.

The original design required:

- Before the MMU is enabled and after the other firmware questions, ask the firmware for a framebuffer. Query display size with tag `0x00040003`; use half size when both dimensions are even and the half is from 640x400 through 1280x800, otherwise 1024x768. The intended 1920x1200 case is 960x600, scaled exactly by two. Request RGB565 depth 16, pixel order, zero virtual offset, a 4096-aligned allocation, and pitch.
- Check response bits, dimensions, depth, order, offsets, pitch, allocation size, alignment, the bus address masked with `0x3fffffff`, ARM-memory overlap from the device tree, and the `0x20000000` limit. A missing monitor (`0x0`) or any bad answer must continue without HDMI and without an unbounded wait; use the existing `property` timeout.
- Map framebuffer pages kernel-only, normal non-cacheable memory (TEX=001 C=0 B=0, or write-combining if available), never executable, and never for programs.
- Provide 120 columns by 37 rows with the 8x16 Spleen font, light grey on black. `hdmi::write(&[u8])` only adds bytes to an 8 KiB ring with interrupts blocked briefly and is callable everywhere, including interrupts and panic. A low-demand kernel thread handles newline, carriage return, tab, backspace, UTF-8 split between writes, missing glyphs as `?`, wrapping, and cheap scrolling. A line should take less than 5 ms on a 700 MHz ARM1176; estimate from halfword writes. The thread sleeps when idle.
- Draw directly before threads start and on `fail` and panic, without locks or waiting, so the last message remains visible.
- Mirror everything passing through `console::write` to HDMI. Keep a fixed header with `MantOS <version or short commit>, <memory size>, <time since start>`, updated once per second. Do not change system run timing, the watchdog, or its deadlines. Self-test, Ethernet, SD-log, HID, and display images must not use HDMI.
- Add host tests for wrapping, scrolling, UTF-8 split across writes, ring-full oldest-text loss with an explicit message, and wrong firmware answers. Add a QEMU `raspi1` scenario using QMP `screendump` PPM output and the Spleen font to find the header and web-server line, plus a refused-firmware-answer run. All existing scenarios must pass and the screenshot must be inspected.
- Update `#documentation/raspberry-pi.md` and `kernel/arm/rust/README.md`; run the full check and report the screenshot path outside the repository, image sizes before/after, line-time estimate, and QEMU versus real-firmware differences.

Corrections and operating rules received during the work:

- WSL froze from about 08:37 to 08:47; commands hung or failed during that interval say nothing about the code. Heavy work must be serialized. The coordinator requested `flock /tmp/mantos-heavy.lock COMMAND` for QEMU runs and `check.sh`.
- New rule: do not run cargo, make, Python build scripts, or emulators with a working directory in `/mnt/c`. Use `.github/skills/mantos-checks/dev.sh WORKTREE COMMAND`, which copies the worktree to WSL's own disk under `~/.cache/mantos-qa/dev/NAME`. `check.sh` also works in a copy. Start only one build at a time and end unneeded background commands.
- The final instruction permitted one WIP commit on this branch, but still prohibited pushing.

## Rules

- Worktree: `C:\Projects\MantOS-hdmi`; branch: `agent/hdmi`.
- Do not access the Raspberry Pi, start other agents, push, or commit credentials, `.env`, passwords, or tokens.
- Builds and emulators go through `dev.sh` or `check.sh`, in WSL's own disk copy, with one heavy check at a time.
- The supplied untracked `.github/skills/mantos-checks/dev.sh` is tooling, not part of this change; it is locally excluded from the commit.

## State

Finished in the working tree:

- `kernel/arm/rust/src/hdmi.rs`: new ARM mailbox negotiation, framebuffer metadata, RGB565 renderer, shown-cell cache, ring consumer, header, direct flush, and dedicated low-demand thread. It is 396 lines, larger than the requested roughly 300-line target.
- `kernel/shared/src/hdmi_text.rs`: hardware-independent 8 KiB ring, 120x37 cell grid, control characters, UTF-8 decoder, wrapping/scrolling, overflow marker, and host tests.
- `kernel/shared/src/hdmi_config.rs`: pure framebuffer response types, display-size choice, response validation, RAM-overlap checks, and wrong-answer tests.
- `kernel/arm/rust/src/board.rs`: generalized `property_buffer`, retained the old two-word `property` wrapper, records the successful VideoCore alias in `power_and_mac`, and adds `mailbox_bus` for the serial-network QEMU configuration.
- `kernel/arm/rust/src/memory.rs`: maps validated framebuffer sections with `framebuffer_section`, kernel-only, NX, and `SECTION_UNCACHED`.
- `kernel/arm/rust/src/console.rs`: feature-gated mirror call to `hdmi::write`.
- `kernel/arm/rust/src/system.rs`: initializes HDMI after firmware questions, flushes after memory initialization and on `fail`/panic, and spawns `hdmi::thread` only when ready.
- `kernel/arm/rust/src/lib.rs`, `kernel/arm/rust/Cargo.toml`, and `kernel/arm/rust/build.py`: feature-gated HDMI module and system-image-only `hdmi` feature; serial-network and HDMI features can be combined.
- `kernel/shared/src/sched.rs`: `KERNEL_THREADS` is 3 so first, HDMI, and USB threads all have slots. Scheduler tests use `FIRST_PROCESS_THREAD` and `KERNEL_THREADS` rather than assuming two kernel threads.
- `kernel/arm/check_system.py`: QMP PPM screenshot decoder and scenarios for visible HDMI text and a patched `hdmi_initialize` refusal.
- `#documentation/raspberry-pi.md` and `kernel/arm/rust/README.md`: short HDMI behavior and validation documentation.
- `HANDOFF.md`: this note.

Half done:

- The last edit removed a release call from the multi-tag response-length error path in `hdmi::configure`. Before allocation, word 32 contains the requested alignment (`4096`), not a handle, so releasing it would be wrong. This one-line edit has not been compiled or tested. Release remains only after a valid allocation or a completed allocation response.
- The final full check was stopped before completion. The screenshot was captured before that last one-line edit.

Not started:

- No physical-board run, real-firmware validation, real 1920x1200 screenshot, hardware timing measurement, desktop, HDMI program drawing, or HDMI keyboard support.

## Design decisions and why

- A single multi-tag property buffer carries physical/virtual size, depth, order, offset, pitch, and allocation. This reduces firmware round trips while preserving per-tag response-length checks.
- The text grid lives in shared code; only pixel I/O and mailbox access are ARM-specific. A shown-cell cache avoids rewriting identical glyphs. Scrolling copies the text pixel area and the shown-cell cache, leaving the header fixed.
- Normal drawing is batched to 512 bytes and at most four scroll/full-redraw changes per wake. Ring writes are split into 32-byte interrupt-disabled chunks. Panic/failure flushing disables interrupts, drains the finite ring, redraws, and performs no scheduler or lock operation.
- HDMI is a feature of `mantos-system` only. The dedicated HDMI thread required a third kernel-thread slot; polling the existing system thread was tried and reverted because it did not meet the requested design.
- Framebuffer validation uses every RAM range in the parsed device tree, not just an assumed 512 MB size.

Tried and not kept:

- A separate HDMI thread without increasing `KERNEL_THREADS` starved the USB thread. Network and USB-keyboard scenarios timed out; increasing the capacity fixed them.
- Polling HDMI from the existing system thread avoided that failure but was reverted to retain the dedicated-thread requirement.
- Rewriting every pixel and draining after every byte made QEMU system scenarios time out. Changed-bit drawing, a shown-cell cache, batched drains, and bounded work fixed the regression.
- Running cargo/builds directly in `/mnt/c` froze or stalled WSL. The `dev.sh` copy workflow is required now.
- The first copy-based full check lacked a sibling disk image. It was rerun with `MANTOS_DISK=/mnt/c/Projects/MantOS/mantoshdd.img`.

## Findings

Proven by emulation, before the final one-line error-path edit:

- QEMU starts at 640x480 and changes to 1024x768 after negotiation. The saved screenshot decodes to `MantOS 0.1.0  461328384 bytes  9 s` and `webserver: listening on 192.168.178.36:80`.
- The checked system image was 720,940 bytes, SHA-256 `c53ec174b9c69ea9c662d87f39ff692fab530692313067efca35381403ef86d2`. An archived `HEAD` baseline was 696,196 bytes, SHA-256 `13b98e61e52b4412d46b2595ccd0790d23116422e2d1413db3ef7248f4c4cf0f`. The final one-line edit may change the final hash/size slightly.
- A scroll copies 560 rows of 960 halfwords: 537,600 halfwords. At an assumed two cycles per halfword on a 700 MHz ARM1176, that is about 1.54 ms. A full 120-cell glyph row has at most 15,360 halfword positions, about 0.044 ms at the same assumption. This is an estimate, not a hardware measurement; the <5 ms requirement is not proven on hardware.
- The earlier complete `check.sh full` run ended in `ALL OK`; `arm-system-check` was 7/7, native-log 12/12, and Ethernet-log 14/14. That result predates the last one-line edit.

Only suspected or not proven:

- Real firmware may return a different pitch or depth, bus aliases `0x4...`, `0x8...`, or `0xc...`, overscan, or a different memory split. The board has `gpu_mem=64 MB`, so ARM memory ends at 448 MB; QEMU's test tree also describes 448 MB but does not prove real cache/DMA behavior.
- If a negotiated framebuffer is shorter than 592 pixels, the 37-row text is clipped. The allowed half-size range can produce such a height; this needs a design decision.
- The 396-line ARM file exceeds the approximate size target.

## Tests

Against the state including the final one-line edit, through `dev.sh`:

- `wsl.exe bash -l /mnt/c/Projects/MantOS-hdmi/.github/skills/mantos-checks/dev.sh /mnt/c/Projects/MantOS-hdmi bash -c 'cd kernel/shared && cargo test'`: passed; 273 library tests plus integration tests.
- `wsl.exe bash -l /mnt/c/Projects/MantOS-hdmi/.github/skills/mantos-checks/dev.sh /mnt/c/Projects/MantOS-hdmi bash -c 'cd kernel/arm/rust && cargo test --lib'`: passed; 89 tests.
- `wsl.exe bash -l .../dev.sh /mnt/c/Projects/MantOS-hdmi bash -c 'MANTOS_DISK=/mnt/c/Projects/MantOS/mantoshdd.img bash .github/skills/mantos-checks/check.sh /home/martin/.cache/mantos-qa/dev/MantOS-hdmi full'`: stopped by the final instruction while running; no final result. Earlier stages through `arm-selftest-check` passed.

Before the final one-line edit:

- The same full check through `/mnt/c` ended `ALL OK`; `arm-system-check` passed 7/7, including HDMI and refusal.
- `python3 '#documentation/validate_docs.py'` passed: 42 Markdown documents, local links, and viewer.
- `rustfmt --check` passed for the new modules.
- No physical hardware test was run.

## Known faults and open questions

- The final release-path edit is unbuilt and untested; do not treat the previous `ALL OK` as proof of the exact current tree.
- Real pitch/depth/address/overscan/memory behavior and actual line latency remain unverified.
- Short-framebuffer clipping and the ARM file's size need review.
- The supplied `dev.sh` is intentionally not part of the commit.

## Next steps

1. Inspect `git show --stat HEAD` and the final `hdmi::configure` error paths. Build the exact committed tree once through `dev.sh`; then run one full `check.sh` with `MANTOS_DISK=/mnt/c/Projects/MantOS/mantoshdd.img` and require `ALL OK`.
2. Build the exact final system image through `dev.sh`, capture a new QMP PPM screenshot, decode it with `kernel/arm/check_system.py` helpers, inspect the image, and save it outside the repository.
3. Review the short-height clipping and 396-line size. Then request an approved board run at 1920x1200 and measure real firmware pitch/depth, bus alias, overscan, ARM memory end, line time, and watchdog behavior. Do not access the board from this worktree task.

## Useful files outside the worktree

- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\hdmi-final.ppm`
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\hdmi-final.png`
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\final-probe.log`
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\full-check-3.log` (`ALL OK`, before the last edit)
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\full-check-dev-2.log` (stopped final run)
- `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\baseline-build.log`
- `/home/martin/.cache/mantos-qa/dev/MantOS-hdmi` (WSL copy used by `dev.sh`)
