# USB recovery handoff

## Goal

Repair the USB thread in `C:\Projects\MantOS-usb` on branch `agent/usb` for a Raspberry Pi 1 B+ (BCM2835/DWC2, LAN9514 hub at address 1, LAN9514 Ethernet on hub port 1, Logitech K280e on hub port 2). The display works, but the network must start first and remain up when a downstream keyboard fails. The old implementation at commit `9e3d139` worked on the board; QEMU does not model the LAN9514 or split transactions.

Required behavior:

- **A:** Start the network first and exactly through the proven old path. Only then scan other ports.
- **B:** A device on ports 2–5 must never stop the network. If the controller is unusable after an operation on such a port, remember that port in `Service`, restart the controller, and do not touch that port again until unplugged. `Service` must survive controller restarts.
- **C:** Scan downstream ports in steps between network rounds; one slow port should cost the network at most about 100 ms where possible.
- **D:** Keep a bounded (at most 4 KiB) readable text event record in memory. Include timestamps in ms, controller start/port speed, port status/change bits, device VID:PID/class/speed/address, failed steps with setup bytes and HCINT/HCTSIZ/HCSPLT/HPRT/error, restarts/reasons, first keyboard report, and NAK/NYET/error counts. Record changes/failures, not every poll. Show records through `console::write` and publish `/tmp/usb.txt` through the Pi memory filesystem, initially about 10 seconds after start and then at most once per second when dirty. With a new `--usb-diagnosis` build option, after 12 seconds without a working network show the latest lines over the 240x240 display using the 8x16 font. `board_build.sh` must pass the option through `check_system.py`.
- **E:** Add host tests with a fake DWC/hub for delayed high-speed control answers, NAK/NYET, a poisoned port 2 with network recovery, the K280e two-interface layout through split transactions with idle NAK, and unplug/replug. Investigate whether the old Unicorn LAN9514/DWC model can run the threaded code; do not claim it if it is not a small-effort fit.

The six suspicions to answer are: (1) non-split transfers must use proven `Host::control`, not `routed_control`/`run_direct`; (2) keyboard-first scanning can poison/restart forever; (3) compare discovery waits/reset/change bits/first descriptor/SET_ADDRESS/configuration delay/hub descriptor length with `9e3d139`; (4) call `Dwc::renew()` between start, scan, and network operations; (5) handle the K280e’s two HID interfaces and the hub’s alternate settings; (6) verify DWC2 HCSPLT/HCCHAR, start/complete split ordering, NYET, three tries, channel halt/re-enable, deadlines, interrupt toggles, idle complete-split NAK, and low-speed EP0=8.

Later corrections: no board access; no pushes; use only this worktree; use `dev.sh` for builds/emulators because `/mnt/c` is slow and can freeze WSL; run only one heavy check at a time; do not start parallel builds; end only processes started by you, by PID, never `wsl --shutdown`. The latest instruction permits one WIP commit with a handoff note, but still no push.

## Rules

- Worktree: `C:\Projects\MantOS-usb`; branch: `agent/usb`.
- Do not touch other MantOS worktrees or use the Raspberry Pi.
- Build/test only through `.github/skills/mantos-checks/dev.sh` or `check.sh`, in a WSL-local copy, with one heavy command at a time.
- Preserve CRLF in the existing Rust worktree files; do not commit temporary logs, probes, lock files, screenshots, or build output.
- No secrets, credentials, board serial numbers, or `.env` content.

## State

### Finished in the working tree

- `kernel/arm/rust/src/usb_thread.rs`: `initialize` uses the old `enumerate::ethernet_and_hub` path for a high-speed root hub, generic enumeration for other root devices, and `connect_network` returns errors to the restart loop. `Service` now survives `run` restarts. `show_diagnosis` is called both from the round loop and the restart path so initialization failures can still produce the 12-second overlay. Diagnostic publication state is passed across restarts.
- `kernel/arm/rust/src/enumerate.rs`: retains the proven LAN9514 sequence in `ethernet_with_descriptor`: hub configuration, hub descriptor, port power, 100 ms minimum power wait, ten stable polls, reset/change-bit checks, reset recovery, then NIC configuration. `configure` retains the 5 ms SET_ADDRESS recovery delay. Added device logging behind `usb-diagnosis` and `ethernet_and_hub` for startup.
- `kernel/arm/rust/src/discovery.rs`: generic descriptor enumeration and a resumable `PortDiscovery` state machine for downstream ports. Power/stable/reset/address/configuration waits are split into steps. The post-SET_ADDRESS delay is 5 ms. Full-speed root hubs use direct downstream routes; high-speed roots use hub split routes. Added device/port logging and parser tests.
- `kernel/arm/rust/src/usb_service.rs`: `round` serves the network before scanning. `Service` owns persistent quarantine state for ports 2–5, `controller_restart` clears per-controller state without clearing quarantine, and `scan_step` processes at most one port per invocation. HID setup is deferred to `InputDevice::poll`/`initialize_step`, rather than doing both class requests in discovery. Network adapter failures propagate to controller restart. Added poisoned-port recovery coverage.
- `kernel/arm/rust/src/dwc.rs`, `dwc/engine.rs`, `dwc/split.rs`, `dwc/split_adapter.rs`: direct control retains the proven `Host::control` path with PING and 400 ms packet deadlines. `renew`/`controller_failed` hooks were added. Split retries are three; EC/MC is bits 20–21; periodic split channels use type 3 and odd-frame handling; start-split ACK is followed by a 125 us delay; complete-split NYET retries the complete split. Direct high-speed OUT uses PING after NYET. Added failure/counter logging behind `usb-diagnosis`.
- `kernel/arm/rust/src/hid.rs` and `kernel/shared/src/hid.rs`: stepped HID initialization and first-report logging; parser coverage for a boot keyboard plus a consumer-control interface.
- `kernel/arm/rust/src/usb_descriptors.rs`: hub alternate-setting and NIC endpoint parsing/tests.
- `kernel/arm/rust/src/usb.rs`: host capability methods `root_route`, `controller_failed`, and `renew` with defaults for existing hosts.
- `kernel/arm/rust/src/usb_diagnosis.rs`: new bounded 4 KiB text recorder, counters, console output, and `/tmp/usb.txt` publication through `Pi::files`/`WithMemoryFiles`.
- `kernel/arm/rust/src/screen.rs`: optional `usb_diagnosis` overlay using `spleen-8x16.dat`; retained the required `screen_present` export.
- `kernel/arm/rust/src/lib.rs`, `ethernet.rs`, `Cargo.toml`: feature/module wiring. Standalone Ethernet omits the full diagnostic logger to stay within its 64 KiB image budget.
- `kernel/arm/rust/build.py`, `kernel/arm/check_system.py`, `.github/skills/raspberry-pi/board_build.sh`: `--usb-diagnosis` build/check option and board-script pass-through. The diagnostic scenario uses real time. The normal status image is preserved before the extra diagnostic build so the scenarios do not share an overwritten `mantos-system.bin`.

### Half done / not finished

- The final optional `check_system.py --usb-diagnosis` run was made after preserving the normal image, but its result was not read before the stop request. The previous optional run compiled and passed the overlay scenario, but failed `the system works without a network adapter` with `IndexError: list index out of range` because the diagnostic build had overwritten the normal image. The image-preservation edit is intended to fix that; it has not been validated.
- The final small edits after the last `ALL OK` full run were: high-speed root dispatch without an extra descriptor read, 5 ms generic SET_ADDRESS delay, publication-rate state across restarts, removal of two unused imports, and the `check_system.py` normal-image preservation. The full suite has not been rerun after those edits.
- No physical-board test was performed. The real K280e/split timing and LAN9514 behavior remain unverified on hardware.
- The Unicorn Ethernet model was inspected but not adapted to the threaded USB service. It is a synchronous single-image Ethernet trial without split transactions, so it is not a small-effort host for `discovery`, `prepare`, `check_link`, `receive`, and `transmit`.

### Not started

- No fake hardware model beyond the existing Rust host fakes was added for every requested NAK/NYET/unplug scenario; existing tests cover several of these paths.
- No board run, no physical keyboard validation, and no final post-edit full-suite result.

## Design decisions and why

- `Service`, not `Dwc`, owns quarantine because it survives `Dwc::init` restarts. Quarantine is cleared only after a port connection change.
- The LAN9514 network path is kept separate from generic downstream discovery. High-speed root hardware uses the old `Host::control` sequence; generic enumeration is for QEMU/direct devices and is not used to re-address the board’s hub.
- Network adapter failures return to the existing restart loop. A failed adapter must not be retried by assigning addresses again on an already configured hub.
- Downstream discovery is resumable and bounded. HID class requests happen during polling so a slow keyboard cannot monopolize a network round.
- Split NAK restarts start-split, matching Linux `dwc2_hc_nak_intr`. Complete-split NYET retries complete-split; it is not treated as acceptance of a high-speed OUT. Linux `dwc2_hc_nyet_intr` confirms this distinction.
- The full diagnostic logger is feature-gated out of the standalone Ethernet image. Including it caused `Early kernel and stack exceed the 64 KiB trial budget`.
- The diagnostic overlay must be shown from the restart path too; putting it only inside the successful run loop meant a missing root device produced no overlay.

## Findings

### Proven by source comparison/tests

- The old `9e3d139` NIC path uses `Host::control`, `Dwc::init`, `host.renew()`, `enumerate::ethernet`, and `smsc95xx::init`; the new startup now uses that path for the board hub.
- The old path waits 5 ms after SET_ADDRESS, uses 100 ms minimum port-power delay and ten 10 ms stability polls, checks change bits during reset, reads the first 8 descriptor bytes in generic discovery, and uses the hub descriptor’s advertised port count/power timing.
- QEMU’s `usb-kbd` is behind a full-speed root hub (`0409:55aa`, full speed), not a directly attached keyboard. The initial failure to discover it was caused by attaching it as a direct device and not scanning the root hub. Stepped hub scanning made the QEMU keyboard report appear.
- Linux DWC2 source confirms HCCHAR EC/MC bits 20–21, split NAK restarting SSPLIT, and complete-split NYET retrying CSPLIT.
- The required full check ended with `ALL OK` at one point: Pi host tests 252 passed; ARM system 5/5; ARM Ethernet 387 passed; native log 12/12; Ethernet log 14/14. This was before the final small edits listed above.
- The optional diagnostic overlay scenario passed in real time. The display text needs the normal 8-pixel margin used by `read_line`.

### Suspected, not hardware-proven

- The LAN9514’s exact NAK/NYET timing and the K280e’s real split interrupt behavior may differ from the host model.
- The final image-preservation fix is expected to resolve the optional scenario’s artifact collision, but this is not yet proven.
- No conclusion is made that the board will now work; only the coordinator’s board run can establish that.

## Tests

- `wsl.exe bash -l /mnt/c/Projects/MantOS-usb/.github/skills/mantos-checks/check.sh /mnt/c/Projects/MantOS-usb full` — final completed run before the last small edits: `ALL OK` (252 Pi host tests, 5/5 ARM system, 387 ARM Ethernet, 12/12 native log, 14/14 Ethernet log).
- `make arm-system-check` through the same serialized check flow — `5/5 emulated scenarios passed`, including `the shell on the display works with a USB keyboard`, before the final small edits.
- `make arm-ethernet-check` — passed after removing the diagnostic logger from the standalone Ethernet image (387 tests in the full run).
- `make arm-ethernet-log-check` — `14/14 emulated scenarios passed` in the full run.
- `python3 kernel/arm/check_system.py --usb-diagnosis` — overlay passed; another scenario failed with `IndexError` due to the normal/diagnostic image collision. The final image-preservation edit has not been rerun.
- A final `dev.sh ... python3 kernel/arm/check_system.py --usb-diagnosis` was started in the WSL-local copy and returned nonzero; its log was read only as the previous collision result before cleanup. No result from a post-fix run is available.
- No physical hardware test and no post-final-edit full check were run.

## Known faults and open questions

- The optional diagnostic scenario still needs a clean post-fix run; the previous `IndexError` was an image-artifact collision, not a proven USB fault.
- Real LAN9514 split transactions, low/full-speed K280e polling, idle complete-split NAK, channel halt/re-enable timing, and hot unplug/replug remain unverified on the board.
- The generic discovery state machine still needs review of multiple simultaneous port-change bits and exact maximum network-round latency on hardware.
- The Unicorn model was not adapted; register-level validation of the threaded path is still missing.

## Next steps

1. Run the optional diagnostic check through `dev.sh` in the WSL-local copy and confirm all six scenarios pass with the preserved normal image.
2. Run the required full `check.sh ... full` through `dev.sh`/its WSL-local copy and require final `ALL OK` after the last edits.
3. Have the coordinator perform the single board run with `--usb-diagnosis`; read `/tmp/usb.txt` and the display overlay. Check first for `controller start`, `device ... 0424:9514`, `device ... 0424:ec00`, `network up`, then `port 2`/keyboard report and NAK/NYET counts. A restart naming port 2 followed by network recovery is the expected quarantine behavior; repeated restarts before `network up` indicate a remaining controller/split problem.

## Useful files outside the worktree

- Session lock used for serialized heavy commands: `C:\Users\Martin\.copilot\session-state\d7c4e60c-6d5e-42cd-a22a-47d4e88cb492\files\mantos-heavy.lock`.
- Proven old implementation: `git -C C:\Projects\MantOS-usb --no-pager show 9e3d139:kernel/arm/rust/src/network.rs` and the corresponding `enumerate.rs`/`dwc.rs`.
- Linux reference used for split behavior: `drivers/usb/dwc2/hcd.c` and `drivers/usb/dwc2/hcd_intr.c` in the Torvalds Linux tree.
