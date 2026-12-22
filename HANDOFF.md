# Native Raspberry Pi logging handoff

## Main goal

Run native MantOS diagnostics on the Raspberry Pi 1 Model B+ (BCM2835, ARMv6), save MLGR records to `/MANTOS.LOG` on the existing FAT32 `p3` partition, then read them from Linux.

**Achieved on 2026-12-22:** native MantOS appended one record on the Pi, and Linux read it back. The same log then showed why Ethernet failed. After the fix, **the PC received all six native UDP events and a verified reply.** Each result rests on one successful run.

## Constraint: the SD card cannot be replaced

The operator can power-cycle the Pi but cannot remove or repair its SD card. That card also boots Linux. If a trial damages it, the Pi is lost. QEMU therefore replaces the disposable-media step.

## Current state

Two images build from [native_log_entry.rs](./kernel/arm/rust/src/native_log_entry.rs):

- **Probe (default):** finds the log and checks its marker. It contains no SD write code.
- **Write (`WRITE=1`):** does the same, then appends one record. The SD driver refuses every sector except the next free log slot.

Both passed all scenarios in QEMU, on a generated card and on copies of this Pi's partition table, p3 contents and live device tree. The checks compare the whole 8 GiB card after each boot.

**The probe passed on the Pi on 2026-12-22.** Linux started 77.3 seconds after the board went offline, against 13.6 for an ordinary reboot. The extra 63.7 seconds match the 60 coded for a pass plus a second firmware load; a crash adds about 12 and the nearest failure 90. Nobody reported the LED. An earlier probe the same day (SHA-256 `127278ab…`) gave no usable result. After both trials the boot files, partition table and first 8 MiB of p3 were unchanged.

On 2026-12-22 `/MANTOS.LOG` was created on p3 from Linux: 64 slots at card sector 13258896, marker run ID 1892303835. p3 is unmounted. Its MBR type is still `0x83`; the native images accept that and the partition table was not changed. No boot file was changed.

[pi_launch.py](./tools/pi_launch.py) pins the probe for this card with `--probe` (46,785 bytes, SHA-256 `1e9880f4bb0290e403ee03e39915ffabfae63b4da6093257c0b1031f53515795`). Its `config.txt` baseline now includes the ST7789 display settings added on 2026-12-21.

**Do not use the earlier image `50c4f0b8…`.** It selected SD pins through a register that does not exist, and timed out during card discovery.

Build commands, LED codes and test instructions are in the [ARM README](./kernel/arm/rust/README.md#separate-native-sd-logging-images). See also the [roadmap](./%23documentation/immediate-next-steps.md) and the [Pi recovery record](./%23documentation/raspberry-pi-plan.md).

## Write trial result

The write image (52,001 bytes, SHA-256 `55693848aa57f7aa45dd1fdd00fe967f93f3f4fb2d5dba56e7b9878ec5fada5c`) ran once. Slot 1 of the log now holds run ID 1932657331, stage 10, payload `native-log append`, 0.96 seconds after the trial started. Only card sector 13258897 changed in the first 8 MiB of p3. Boot files and partition table were unchanged. The launcher no longer accepts this image for a new trial.

## Ethernet result

The first logged trial stopped at the USB power request. That request takes 0.528 seconds and the limit was 0.5. With separate requests and a three-second limit, the second trial passed every stage. The [trial record](./%23documentation/raspberry-pi-plan.md#native-ethernet-trial-2026-12-22-passed) has the log and hashes. Slots 0 to 11 of 64 are used.

## One kernel, new folders

The goal is one MantOS for the PC and the Pi, not two kernels. Code lives in `kernel/shared`, `kernel/x64` and `kernel/arm`; these were `shared`, `kernel64` and `kernelarm`. New logic that does not touch hardware belongs in `kernel/shared`.

The scheduler, processes, drawing, the network, terminals, the console, file calls, keyboard layouts and the check of program files are shared since 2026-12-22. Both kernels run on them. So are the [allocator for memory](./kernel/shared/src/blocks.rs) and the rules for [extra memory](./kernel/shared/src/extra_memory.rs). Any number of programs runs at once, as long as there is memory: the tables of [threads](./kernel/shared/src/sched.rs) and [processes](./kernel/shared/src/process.rs) grow, and each process gets its kernel stack and page tables when it starts. The desktop is merged; see [its handoff](./handoff-desktop.md).

The USB keyboard and mouse code is merged too. System calls 2 and 21 read its queues on the Pi, but only the separate test image `mantos-hid` fills them so far, and it has not run on the board. Next: let the network thread, which owns the USB controller, find and poll the devices.

**Threads and the PC's `hello`, `parent` and `worker` run in protected memory on the board since 2026-12-22.** See the [trial record](./%23documentation/raspberry-pi-plan.md#kernel-self-test-2026-12-22-passed).

**MantOS runs on the board with a [status display](./%23documentation/programs/status.md) since 2026-12-22,** for five minutes at a time. The operator watched it live. See the [trial record](./%23documentation/raspberry-pi-plan.md#status-display-on-the-board-2026-12-22-passed).

**The Pi serves a web page from its own kernel since 2026-12-22,** with the PC's `webserver` and the network code that both share. See the [trial record](./%23documentation/raspberry-pi-plan.md#web-server-on-the-board-2026-12-22-passed).

**`msh` runs on the Pi over telnet since 2026-12-22,** without a password. See the [trial record](./%23documentation/raspberry-pi-plan.md#shell-over-telnet-on-the-board-2026-12-22-passed).

**Programs on the Pi share about 440 MiB since 2026-12-22,** in pages of 4 KiB. See the [trial record](./%23documentation/raspberry-pi-plan.md#all-memory-on-the-board-2026-12-22-passed).

**The ST7789 display works.** Every visible pixel was read back correctly. Linux can show and read the last picture with [pi_panel.py](./tools/pi_panel.py). GPIO18 of this board is defective and no longer used. See the [display plan](./%23documentation/mantos-display-driver-plan.md#native-display-trials-2026-12-22).

## Next steps

1. **One FAT32 driver** in `kernel/shared`. The PC and the Pi still have their own.
2. **Bring the SD log into the kernel that keeps running,** as a thread. Keep the location, marker and write-range checks. Kernel messages and faults should also appear on the display.
3. **Test failure behavior on the board:** unplug the cable while the system runs, then plug it in again.
4. **Ask the router for an address (DHCP),** on both machines.

The operator allows further trials on this Pi without asking each time, within the same limits: writes only to the log, the exact pinned image, and boot files restored and checked afterwards. Only power-cycle if Linux has not returned after about 10 minutes.

## Unproven risks

- A write interrupted on the real card, and a full log on the real card.
- Older cards that reject CMD8.
- Linux has reported low voltage during some startups. The write trial ran after a startup without it.
- A card can fail internally during any write. Software checks cannot remove that risk.

This handoff does not authorize pushes. The workspace contains unrelated concurrent changes; review the actual diff before any commit.
