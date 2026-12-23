# Handoff: kernel text log and shell restart

## Goal

Implement the two requested features in `C:\Projects\MantOS-log` on branch `agent/log`:

1. Retain the last 16 KiB of human-readable kernel text, including text written from interrupts, without allocation. PC serial text from `drivers/serial.rs` and `net::Serial`, Pi text from `console.rs`, and output of programs without a terminal must be included. Early single debug letters are optional. Preserve whole UTF-8 characters and report overwritten text once. The Pi display image must not change.
2. Add `SYS_LOG_READ` (69; coordinator may renumber), SDK support, and `msh` commands `log` and `log -f` (follow until Ctrl+C). Add `SYS_RESTART` (70) and `msh restart`. On PC, flush `BlockDevice::flush`, close network state where immediate, use keyboard-controller reset, then triple fault as fallback. Test `restart` where the old `system_reset` test ran. On Pi, stop watchdog feeding and let the already-armed watchdog perform a full reset; never extend its deadline or weaken a hanging-kernel reset.
3. `build.py --system --seconds 0` explicitly means no time limit until `restart`; it is refused without `--system`. Board scripts retain 60 seconds. Update `msh.md`, `syscalls.md`, driver/implementation documentation, `raspberry-pi.md`, and `SYSCALL_COUNT` in `tools/check_syscall_abi.py`.
4. Required tests were host ring tests (wrap, loss, UTF-8 edges, slow reader, times), PC QEMU `log` over telnet showing web-server text and `restart` returning to the prompt, and Pi `log` plus a passed `restart` result with watchdog reset. The requested final check was `check.sh full` ending in `ALL OK`, with real `log` output from both machines.

Important coordinator corrections, retained literally:

- “`timestamp(line_tick, now)` prints the AGE of a line (now - line_tick), not the time since the start. Expected: the time since the start at which the line was written.”
- “`line_ticks: [u64; 16384]` costs 128 KB for 16 KB of text.” Timestamps must be written as text at each line beginning, not stored as per-byte metadata. The ring is bytes with `start` and `end`; reads are plain copies from a position. A read may cut a UTF-8 character only if output is full; stop before it.
- “Put it into its own file `kernel/shared/src/text_log.rs`; `log.rs` is the format of the records on the SD card and has nothing to do with it. Names without the prefix TEXT_LOG_.”
- “`core::fmt::Write` exists; no own conversion of numbers to digits.”
- “‘MantOS system log ready’ as a line only for the test is not needed.” Use an existing line such as web-server or startup output.
- In the Pi QEMU setup, after watchdog reset use `machine.word` for `SYSTEM_RESULT` and the PM register only; do not call `machine.screen()`, `stop`, or `cont` after reset. Real time (`icount=None`) is needed while keys are typed.
- Remove `qa_*.py` and `qa-restart*` artifacts. The Pi restart design is a flag, no further feeding, and a full reset without a new deadline.

## Rules

- Own worktree: `C:\Projects\MantOS-log`; branch: `agent/log`.
- Do not push. The requested one-time WIP commit is the only commit made here.
- Do not modify other workers’ USB, telnet/fileserver/passwd, runtime/process messaging, PC loader, or disk-cache files.
- Builds and emulators must run through `.github/skills/mantos-checks/dev.sh` or `check.sh`, with working directories on WSL’s own disk, not `/mnt/c`.
- Run only one heavy build/test/emulator at a time. The supplied `dev.sh` is not an implementation change and is excluded locally from Git; do not commit it.

## State

### Finished implementation

- `kernel/shared/src/text_log.rs` (new): allocation-free 16 KiB byte ring, write-time timestamps, atomic UTF-8 character insertion, resumable `LogCursor`, loss reporting, and four host tests. `kernel/shared/src/log.rs` remains the unrelated SD-record implementation.
- `kernel/shared/src/lib.rs`, `kernel/shared/src/syscall.rs`: export the ring and implement syscall 69 with a 16-byte aligned cursor and at most 4096 bytes per read. Syscall 70 is dispatched by target code.
- `programs/sdk/src/abi.rs`, `programs/sdk/src/lib.rs`: `LogCursor`, `read_log`, and `restart` wrappers.
- `programs/msh/src/main.rs`: `log`, `log -f`, `restart`, help text, and a terminal-aware log-output path. Local shells use the existing screen-only `SYS_WRITE_VGA` path so printing the log cannot recursively append it to the ring; telnet shells retain terminal output.
- `kernel/x64/src/drivers/serial.rs`: records serial text in the ring using the scheduler interrupt guard. Ring recording and UART output have separate short critical sections; the old `nomem` IDT guard was not retained.
- `kernel/x64/src/arch/x86_64/syscall.rs`, `kernel/x64/src/process/mod.rs`: restart dispatch, ATA flush, immediate network-state abort, keyboard-controller reset, and triple-fault fallback.
- `kernel/shared/src/net/stack.rs`: `Stack::abort_all` for immediate restart cleanup.
- `kernel/arm/rust/src/console.rs`: Pi serial-text capture; screen-only output excludes the ring.
- `kernel/arm/rust/src/native_card.rs`: restart flag suppresses future watchdog feeds; reset helper writes the existing full-reset request without writing a new watchdog deadline.
- `kernel/arm/rust/src/process.rs`, `kernel/arm/rust/src/system.rs`: syscall 70, unlimited-run handling, passed result, and watchdog reset request.
- `kernel/arm/rust/build.py`, `build.rs`, `README.md`: explicit `--seconds 0` support and Cargo tracking for `MANTOS_RUN_SECONDS` and startup/network files.
- `kernel/arm/check_system.py`: Pi log/restart scenarios, preserved networked image, complete-frame display handling, and post-reset register-only checks.
- `tools/qemu_regression.py`: PC log/restart coverage and robust handling of fragmented serial output and transient serial-file reads.
- Documentation and `tools/check_syscall_abi.py`: syscall count 71 and the new contracts.

### Half done / not finished

- The final `dev.sh`-wrapped `check.sh full` was stopped by the user while `arm-system-check` was running. It did not reach `ALL OK`.
- Actual telnet `log` response text was asserted by tests but was not preserved for the requested final report.
- No physical PC ATA/reset or Raspberry Pi watchdog/hardware validation was performed.

### Not started

- No further feature work is needed for the requested ring/restart design. Physical-hardware validation and a final complete `ALL OK` run remain.

## Design decisions and why

- Timestamps such as `[   12.34] ` are stored at line beginnings when text is written, using `core::fmt::Write`; they are not ages computed by readers. Both targets use 100 ticks/second.
- `LogCursor` is `#[repr(C, align(8))]` with `position: u64`, `lost: u32`, and `reserved: u32` (16 bytes). `position` is a raw stored-byte position, so reads remain plain copies. Overwrite loss is clamped to the retained start and reported once.
- Each UTF-8 character is inserted atomically. A full output buffer stops before an incomplete character instead of returning a split character.
- PC ring recording uses `sched::interrupt_save`/`interrupt_restore`, whose assembly does not use the problematic `nomem` option. UART output remains independently guarded.
- Pi restart sets `RESTART_REQUESTED`, suppresses later `native_log_feed_watchdog` calls, returns from the system run loop with `RESULT_PASSED`, and calls `native_log_reset_watchdog`. The existing watchdog countdown is not rewritten, so a hung kernel still resets at its existing deadline.
- The networked Pi image is copied to `mantos-network` before the unlimited image is built; otherwise the later build overwrites the image used by `check_status`.

## Findings

### Proven

- Shared host tests passed: 265 unit tests plus integration tests in an earlier run; the final `dev.sh` check reported 340 shared tests and 73 PC tests.
- Final `dev.sh` build stages passed for the PC kernel, all three Pi kernel variants, Pi host tests (241), all programs, syscall ABI, and documentation. PC QEMU and HTTP QEMU passed in that run.
- The isolated Pi `python3 kernel/arm/check_system.py` run passed 6/6 scenarios after the display/image fixes, including `log` and `restart result=passed, watchdog reset observed`.
- An isolated Pi diagnostic observed `SYSTEM_RESULT = 0x600d0000`, restart flag set, and PM full-reset bit `0x20` set. This is emulator evidence, not hardware evidence.
- The PC regression passed with `PASS: the shell reads timestamped kernel log text over telnet`, `PASS: the restart command boots the kernel again`, and the following startup-list check.
- Ring capacity is 16 KiB; one syscall returns at most 4096 bytes; cursor size is 16 bytes with alignment 8.

### Suspected or diagnosed, not hardware-proven

- Serial output is fragmented across separate kernel writes. This caused test parsers for DHCP addresses and PIDs to fail; it was not evidence that the ring lost text.
- A short-lived telnet shell can tear down a spawned server, and closing the restart connection immediately can race command execution. Keeping the relevant connection open fixed the regression.
- Incomplete display frames caused false assertions; the test now waits for a complete frame. A genuinely stuck display still times out.
- Reusing the serial image path caused stale startup images; preserving the networked image fixed the Pi scenario interference.

## Tests

Commands and results are listed against the code state at the time they ran:

- `cargo test --target x86_64-unknown-linux-gnu` in `kernel/shared`: passed (265 unit tests plus integration tests before the final test-only edits; final `dev.sh` run: 340 passed).
- `cargo test --target x86_64-unknown-linux-gnu` in `kernel/x64`: passed (65 unit tests plus integration tests earlier; final `dev.sh` run: 73 passed).
- `make kernel64_image`: passed after the serial/ring changes.
- `python3 tools/check_syscall_abi.py` and `python3 '#documentation/validate_docs.py'`: passed; 71 dispatcher calls and 71 documented rows.
- `python3 kernel/arm/check_system.py`: final isolated result after the last Pi test fixes: `6/6 emulated scenarios passed; not hardware evidence`.
- `python3 tools/qemu_regression.py` through the preserved diagnostic and final `dev.sh` check: PC regression passed, including log, restart, and startup-list checks.
- Final command, stopped by user before completion:
  `wsl.exe bash -l /mnt/c/Projects/MantOS-log/.github/skills/mantos-checks/dev.sh /mnt/c/Projects/MantOS-log bash -c 'export MANTOS_DISK=/mnt/c/Projects/MantOS/mantoshdd.img; flock /mnt/c/Users/Martin/.copilot/session-state/d7c4e60c-6d5e-42cd-a22a-47d4e88cb492/files/mantos-heavy.lock bash /home/martin/.cache/mantos-qa/dev/MantOS-log/.github/skills/mantos-checks/check.sh /home/martin/.cache/mantos-qa/dev/MantOS-log full'`
  It passed PC/HTTP/ARM self-test stages but was stopped during `arm-system-check`; no `ALL OK` result exists.
- Earlier full `check.sh full` runs did not all pass. The last completed one reported `SOME CHECKS FAILED` because `arm-system-check` was 5/6 before the display/image test fixes. Do not cite it as a final pass.
- Not run: physical PC/Pi hardware tests, physical watchdog/ATA validation, and preservation of real telnet log output for a final report.

## Known faults and open questions

- The final full-suite result is unknown because the run was stopped.
- The local-shell `log` recursion avoidance is implemented but the dedicated QEMU assertions use telnet shells; local display output still needs a focused check if desired.
- Serial fragmentation makes byte-oriented serial log parsers unreliable; use telnet prompt framing for functional output and serial only for boot/reset evidence.
- The supplied `.github/skills/mantos-checks/dev.sh` is intentionally not part of the commit; it is hidden by a local `.git/info/exclude` entry.

## Next steps

1. From the worktree, run one `dev.sh`-wrapped full check with `MANTOS_DISK=/mnt/c/Projects/MantOS/mantoshdd.img`; wait for `ALL OK` and inspect any failure without starting parallel builds.
2. Capture and paste the actual PC and Pi telnet `log` responses into the final report, including timestamps and web-server/process lines.
3. Run the requested physical PC/Pi validation when hardware is available, especially ATA flush/reset and the Pi watchdog’s existing-deadline behavior; do not claim it from QEMU alone.

## Useful files outside the worktree

- Base disk: `C:\Projects\MantOS\mantoshdd.img` (WSL: `/mnt/c/Projects/MantOS/mantoshdd.img`).
- `dev.sh` build copy: `/home/martin/.cache/mantos-qa/dev/MantOS-log`.
- `check.sh` copy and logs: `/home/martin/.cache/mantos-qa/checks/MantOS-log` and `/home/martin/.cache/mantos-qa/checks/MantOS-log.failed.log`.
- Shared heavy-job lock: `/mnt/c/Users/Martin/.copilot/session-state/d7c4e60c-6d5e-42cd-a22a-47d4e88cb492/files/mantos-heavy.lock`.
