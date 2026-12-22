# Raspberry Pi plan

This is the board-specific bring-up and recovery record for the [unified MantOS work packages](immediate-next-steps.md). Its phase numbers describe hardware readiness, not a separate kernel roadmap. Shared services are implemented once for both required targets. Offline development can proceed before a physical gate passes; board promotion cannot.

## Current status and objective

**2026-12-22: native MantOS sent and received UDP on the real B+.** The PC received all six diagnostic events and verified a challenge reply. Six matching checkpoints were saved to the SD log. See the [successful trial](#native-ethernet-trial-2026-12-22-passed). Two trials on 2026-12-21 delivered nothing. Their cause was probably a USB power timeout that was slightly too short. Both boot configurations are Linux-only. Every trial still uses an exact pinned image and the recovery procedure below.

With explicit operator approval after read-only inspection found no recognizable filesystem, `/dev/mmcblk0p3` was formatted as FAT32 (label `MANTOS`) and mounted at `/mnt/mantos-p3`. The directory contains the current minimal ARM diagnostic images, an offline test `network.bin`, and an empty `logs/` directory. A Linux write/read check passed. A later read-only inspection confirmed that p3 starts at sector 13254656, contains 2097152 512-byte sectors (1 GiB), is FAT32 labeled `MANTOS`, and is currently unmounted. Linux binds the controller at `0x20202000` to `sdhost-bcm2835`; this is evidence of the Linux driver, not of MantOS MMIO ownership or controller setup. Since 2026-12-22 `p3` also holds `/MANTOS.LOG`, which native MantOS can append to. It never changes FAT or directory data. `p3` is not the firmware boot source. The earlier raw backup was deleted at the operator's request. Do not infer that the partition is a safe or approved boot medium; any later boot or write trial still requires the complete preflight, exact-image authorization, independent observation, and recovery procedure below.

The first useful debugging milestone is **one identifiable UDP packet from MantOS to the development PC, followed by automatic recovery to Linux**. There is no serial console. Keep the physical recovery test short, observable and independent of USB, DHCP and the network.

| Phase | State | Exit condition |
| --- | --- | --- |
| 1. Backup | Verified | Boot files recoverable from two locations |
| 2. Linux baseline | Restored; kexec retired | Vendor modules, IPv6, nginx and SSH healthy |
| 3A. Firmware selection | Passed on Pi | Marked Linux once, then ordinary Linux |
| 3B. Bare-metal recovery | Passed on Pi | Identifiable ACT signal and unattended Linux return |
| 4. ARM Rust toolchain | Passed offline | Reproducible soft-float ARMv6 smoke object and emulated Rust calls |
| 5. Deployment workflow | Staging, status and restoration passed on Pi | Reject unsafe trials; preserve and restore Linux |
| 6. Minimal Rust kernel | Passed on Pi: entry, timer and watchdog return, proven by the SD log | Rust entry, timer and fault recovery verified |
| 7. USB host and hub | Passed on Pi | Enumerate onboard hub and Ethernet function |
| 8. Ethernet | Passed on Pi | PC captures a frame emitted by this build |
| 9. Shared IPv4 and UDP | Passed on Pi | PC receives a valid, identified UDP beacon from native MantOS |
| 10. Network diagnostics | Passed on Pi in one trial; unplugged cable and longer runs untested | Physical MantOS logs, then checked two-way diagnostics |
| 11. Memory and scheduling | After network diagnostics | Bounded allocation and task progress under faults |
| 12. Filesystem | After 11 | RAM files first; separate storage only by approval |
| 13. User programs | After 11 and 12 | Isolated ARM process runs and exits |
| 14. Graphics and remaining drivers | Deferred | Display and input failures leave recovery intact |

## Hardware reference

The inspected device is a Raspberry Pi Model B Plus Rev 1.2 with a BCM2835 ARMv6 CPU, 32-bit Raspberry Pi OS, and approximately 512 MB of RAM. The current MantOS source instead describes a hobby x86 operating system with BIOS bootloader stages, a 32-bit C++ [pre-kernel/intermediary](pre-kernel.md) (`boot/kernelCpp`), and a 64-bit Rust kernel. See [README.md](../README.md), [Makefile](../Makefile), and [boot.md](boot.md).

This means that adding a second firmware boot entry is not sufficient. The Raspberry Pi firmware cannot directly boot the current x86 MantOS image, and the Pi CPU cannot execute x86 or x86-64 machine code natively.

| Item | Evidence and constraints |
| --- | --- |
| CPU and memory | ARM1176JZF-S, 32-bit little endian. Firmware reported 448 MiB ARM RAM in Linux. Parse the actual handed-off device tree and reservations; do not assume all 512 MiB are usable. |
| BCM2835 registers | CPU physical bases: timer `0x20003000` (1 MHz), power management `0x20100000`, GPIO `0x20200000`, USB `0x20980000`. The boot SD device is `20202000.mmc`, using the BCM2835 SD-host controller at `0x20202000` (SDIO/SD mode, not SPI). The register map was checked against the [Raspberry Pi Linux SD-host driver](https://github.com/raspberrypi/linux/blob/rpi-5.15.y/drivers/mmc/host/bcm2835.c); controller initialization still requires a separately reviewed implementation. ACT is active-high GPIO47, not a header pin. |
| Wired Ethernet | BCM2835 USB OTG host -> LAN9514 hub `0424:9514` -> SMSC Ethernet `0424:ec00`. Confirm descriptors on the device. No PCI E1000. |
| DMA | The archived B+ tree maps bus `0x80000000` to CPU RAM `0x00000000` over `0x20000000` bytes. Check actual `dma-ranges`, bounds, alignment, ownership and cache visibility before DMA. This window is not a free-memory map. |
| Recovery | Linux uses `/dev/mmcblk0p1` (VFAT, `/boot/firmware`) and `/dev/mmcblk0p2` (ext4 root). The third partition was separately formatted for MantOS with operator approval; do not use it as a boot medium without the full preflight below. Power cycling is possible; SD-card access and serial are not. |

## Boot architecture

Use the Raspberry Pi firmware's **file-based `tryboot`** feature. The restored vendor kernel has the reboot notifier and does not need kexec. Read `/proc/device-tree/chosen/bootloader/tryboot` as a big-endian integer.

1. Raspberry Pi firmware boots the normal Linux kernel.
2. Only an explicit, approved request may temporarily select a separate ARMv6 image in `tryboot.txt`. The ordinary configuration and Linux kernel are never replaced.
3. Linux requests an orderly reboot with the one-shot `0 tryboot` argument. Firmware consumes the flag and reads `tryboot.txt` instead of `config.txt` for this boot only.
4. The next normal reset uses the unchanged Linux configuration. Restore the Linux-only alternate after each trial: consuming the flag does not restore the file.

```mermaid
flowchart LR
    P[Power on or reset] --> F[Raspberry Pi firmware]
    F -->|Default config.txt| L[Linux]
    L -->|Manual one-shot reboot| T[Firmware reads tryboot.txt]
    T -->|First test| V[Marked Linux]
    V -->|Normal reboot| F
    T -->|Later test| M[MantOS ARMv6]
    M -->|Watchdog or physical reset| F
```

**Fallback is not a reset.** Firmware cannot reboot a hung image by itself. A failure before watchdog arming can still require physical intervention. A power cycle cannot repair a damaged boot filesystem. Do not run a trial whose recovery depends on SSH, remote cleanup, a second successful trial, swapping the card or restoring a backup. If safe fallback is uncertain, stop at offline validation.

## Recovery rules for every phase

- Never use kexec, force a reboot, change Linux defaults, repartition, or write the SD card from MantOS. Do not take the watchdog away from systemd. Never run a hardware trial as part of a build, test suite or startup service.
- Arm the watchdog in assembly before optional initialization. Use a wrap-safe monotonic timer, bounded retries and absolute deadlines. Never feed from an unconditional loop, interrupt, packet arrival or idle tick.
- **Probe:** do not refresh. The reference timeout is 12 seconds. Its nine-second LED demonstration is not a USB time budget; keep the reference separate.
- **Development:** refresh only on verified milestone progress, never past an independent overall trial deadline. Budget for the last watchdog interval in the maximum return time. On a fault or expired deadline stop refreshing even if individual tasks still progress.
- **Interactive (later):** require evidence of scheduler and kernel health, not just network traffic. A lost debug connection must not make the kernel unrecoverable. Test freezes, timer wrap, stuck USB and unplugged Ethernet before extending the runtime.
- Keep a distinctive ACT signal for each checkpoint. A RAM log is volatile: flush it once Ethernet works; do not expect to read it after a reset. Health checks and physical evidence are required for each new milestone.

## Development environment and validation

Build on the development PC in WSL. Keep ARM outputs separate from the [x86 build](../Makefile) and keep [the original reset probe](../kernel/arm/Makefile) independently buildable. Pin the Rust nightly and `rust-src` together, use `armv6-none-eabi` with ARM1176 soft-float code, and build `core` from source. The initial stable Rust 1.100.1 recognized the target but a `no_std` compile failed with E0463 (missing `core`). Recognizing a target is not proof of a working build.

| Layer | Tests | Cannot prove |
| --- | --- | --- |
| Host | Configuration checks, frame codecs, checksums, log decoding and timeout state machines | Physical I/O |
| Unicorn ARM1176 | Raw entry, register writes, DT pointer, stack, timer wrap, stalls and reset requests | Hardware reset or USB behavior |
| QEMU ARM (optional) | Check available machines first; `raspi0` or `raspi1ap` are BCM2835 approximations for entry, timer and exceptions | Exact B+ firmware, hub or Ethernet behavior |
| Model B+ | Explicitly approved single trials with host evidence and verified return | Untested builds or later milestones |

The existing x86 QEMU workflow remains a regression target on the PC. Running x86-64 inside Linux on this ARMv6 Pi is not the native milestone. Do not assume a source-built emulator supports that combination.

## Work packages and coordination

Each package has a single owner. The coordinator owns this plan, shared build entry points, integration, review and evidence. Agents work offline in disjoint files, report changed paths, commands, outputs and blockers, and stop at their boundary. No agent accesses the Pi, changes boot files, commits or pushes. Independent implementation can start before hardware prerequisites; passing host tests never promotes a hardware milestone.

| Package | Owner and boundary | Input, output and completion test |
| --- | --- | --- |
| A: ARM build (4) | Toolchain agent, [Rust smoke crate](../kernel/arm/rust/README.md) | Integrated. Pinned `no_std` crate produces a soft-float ARMv6 object, not a bootable image. |
| B: Trial preflight (5) | Deployment agent, [preflight](../tools/pi_preflight.py) and [tests](../tools/pi_preflight_test.py) | Integrated. Read-only fixture validation passed, including a reconstructed local snapshot of the seven recorded files with the Phase 3B probe. No SSH, writes or reboot. |
| C: Diagnostic receiver (10, host half) | Diagnostics agent, [receiver](../tools/pi_diagnostics.py) and [tests](../tools/pi_diagnostics_test.py) | Integrated. Loopback tests passed on Windows and WSL. Native MTCH0001/MTACK001 handling is implemented and simulated; physical delivery remains unverified. |
| D1: Trial transaction (5) | Deployment agent, [staging](../tools/pi_trial.py) and [tests](../tools/pi_trial_test.py) | Verified interrupted operations and drift refusal offline; alternate-only staging and recovery verified on the Pi. |
| D2: Rust entry (6A) | Kernel agent, [Rust entry](../kernel/arm/rust/src/kernel.rs) | Kernel saves the firmware pointer and emits a two-pulse ACT signal without refreshing the watchdog. |
| D3: Integration (5-6) | Coordinator, [launcher](../tools/pi_launch.py), [gates](../tools/pi_launch_test.py), build, startup and emulation | Integrated both packages; verified image reproducibility, emulated Rust behavior and Linux snapshot hashes. One approved trial consumed; obtain distinct physical evidence before promoting 6A. |
| E1: USB host (7) | Controller agent, [DWC host](../kernel/arm/rust/src/dwc.rs) | Polled BCM2835 transfers through the [USB contract](../kernel/arm/rust/src/usb.rs); watchdog independent of channel state. |
| E2: Hub (7) | Enumeration agent, [enumerator](../kernel/arm/rust/src/enumerate.rs) | Configure only the high-speed hub and its internal port. Reject other devices and malformed descriptors. |
| E3: Ethernet function (8) | NIC agent, [SMSC95xx driver](../kernel/arm/rust/src/smsc95xx.rs) | Bounded PHY setup, MAC programming, bulk framing and receive validation. |
| F: Packet path (9-10) | Coordinator, [Ethernet trial](../kernel/arm/rust/src/ethernet.rs) and [shared frames](../kernel/shared/src/net/frame.rs) | Connect E and C. Require x86 regressions, simulated USB traffic and a separately confirmed Pi beacon. |
| F1: ARM checkpoints | Encoder agent, [boot trace](../kernel/arm/rust/src/boot_trace.rs) | Implemented a bounded RAM log before network readiness. No disk writes. |
| F2: Snapshot reader | Reader agent, [decoder](../tools/pi_boot_trace.py) and [tests](../tools/pi_boot_trace_test.py) | Validates local snapshots, rejects corruption and stale runs, identifies the last recorded stage. |
| F3: Trace integration | Coordinator, [firmware](../kernel/arm/rust/src/ethernet.rs) and [emulator](../kernel/arm/check_ethernet.py) | Decoded all 11 simulated runs. No physical trace was recovered from the earlier builds. |
| G: Shared OS (11-14) | [WP07 and WP09–WP16](immediate-next-steps.md) | Integrate the same filesystem, runtime, SDK, programs and desktop as x86-64. Promote on hardware only after F passes. No changes to Linux media. |

### Phase 4: reproducible build

Follow the [WSL prerequisites](../kernel/arm/rust/README.md) and run `make arm-build` or `make arm-check` at the repository root. The [driver](../kernel/arm/rust/build.py) uses `nightly-2026-12-01` with `rust-src`, checks ELF32 little-endian ARM1176 attributes and software arithmetic calls, then verifies the soft-float ABI on a linked test ELF. The relocatable object need not carry the executable's float ABI flag. Neither output is a firmware image.

The integrated check compares the reference probe to the hardware-tested SHA-256, exercises two Rust C ABI functions in Unicorn and runs the host preflight and receiver suites. These tests do not touch the board. Keep the Phase 3B reference separate: never update its expected hash just to pass a test.

Integration record (2026-12-21): the clean WSL build and project output produced identical smoke objects (`e053c4181e4e8263bfa1bb4052b59cebd467b88ed592a263add8bca0dcd9dc1f`). The linked ELF reported EABI5 soft-float and both call tests passed. `make arm-check` passed the reference hash and all 29 host tests in WSL. Windows ran 27 with two symlink cases skipped; both ran in WSL. This build used user-local cross-binutils, a host linker and Unicorn as described in the build prerequisites. No hardware run was needed.

### Phase 5: safe deployment before device work

The implemented **offline** check is `python3 tools/pi_preflight.py --help`. Supply a local firmware snapshot directory, a separate candidate outside it, one `--hash NAME=SHA256` per recorded file, `--candidate-size`, `--candidate-sha256`, `--model`, `--tryboot` and `--kexec-pending`. Use `unavailable` only for a confirmed absent vendor interface, not a failed read. Never derive expected digests from the same files being checked. The check validates supplied observations, not their freshness, live mount, board health or candidate behavior. A passing result cannot authorize boot.

`arm-build` and `arm-check` remain strictly local. The [manual launcher](../tools/pi_launch.py) exposes `status`, `stage`, `test` and `restore` directly on the Pi instead of putting remote writes or restarts in Make. It is root-only, dry-run by default and never automatically enabled. Use a private root-owned bundle of the launcher, `pi_preflight.py`, `pi_trial.py` and `mantos-arm.bin`, verifying all four hashes before executing any of it. Run with `/usr/bin/python3 -EsB` in the bundle. A change requires `--apply --boot-id` followed by the current boot ID. `status` cannot apply changes. `stage` pins the reviewed digest and size. `test` never installs anything; it accepts only a verified staged set and requests one orderly firmware reboot. `restore` can run even if application services are down. Use the new boot ID after recovery.

The [transaction](../tools/pi_trial.py) exclusively creates `mt3b.bak`, `mt3b.img`, `mt3b.new`, syncs and verifies them, then renames only the alternate configuration. On return it restores Linux before removing verified leftovers. `partial` means an interrupted but recognized state; use `restore`, not another boot. Unknown bytes, conflicting paths or mismatched backups require manual review. FAT is not a journaled filesystem: never interrupt staging or restoration. The default Linux files remain outside the write set.

1. Before a trial, verify board, mount, Linux build and services, boot ID, cleared flag and no pending kexec image (the vendor kernel may omit that interface). Verify the four Linux defaults plus the three Linux-only alternate files against independently trusted hashes. Stop on drift; legitimate OS updates require a freshly verified baseline.
2. The coordinator, not a worker, checks the operator's authorization and the power-cycle constraint. Confirm exact image hash, any alternate-file overwrite and cleanup, and physical recovery arrangements with the operator. Use unique temporary names; refuse existing staging paths or symlinks. Save the Linux alternate off-board and on the boot volume. Check image size, memory layout and digest; forbid the retired image. Sync and verify before switching only the alternate. Never select an image outside the firmware-readable volume. Do not interrupt power during staging.
3. Request the orderly one-shot reboot. Record time, ACT or packet evidence and any intervention. Allow at least the observed 3-5 minutes for Linux and SSH. If unreachable, stop and coordinate physical recovery; no automatic retry or unapproved reboot.
4. On return verify a changed boot ID, vendor Linux, flag 0, normal command line/root and service health. Restore the Linux-only alternate only if the staged config and backup still match. Verify readback before deleting only known temporary files. Confirm all seven hashes and record failures as well as successes. Manual power cycling is recovery, not a pass.

**Recorded healthy baseline (2026-12-21).** These digests identify the verified files on this particular card. Treat a mismatch as a stop, not a reason to overwrite the files or silently accept a new baseline. The first four files are defaults and the last three implement the Linux-only rehearsal.

| Firmware file | SHA-256 |
| --- | --- |
| `kernel.img` | `018d3637cf9ee1650aa1353b558dbda519c97c4638ad01003b3178420f119c65` |
| `initramfs` | `70c8f1c089fbc973c5b1f3a4c8ca58748e9a7156d8b1fd75a2ed31a90420fc64` |
| `config.txt` | `b12db8ca4846197499b83377d1cc9bcd127f4c2b19c9fdf8b251a0bd7eecac6b` |
| `cmdline.txt` | `96d9a79f7b99afcc0d50d4db3b46578a05a3cbdb868a6a45c1a42b7c330b2050` |
| `kernelpi.img` | `018d3637cf9ee1650aa1353b558dbda519c97c4638ad01003b3178420f119c65` |
| `cmdprobe.txt` | `6439fed64b4e96d5876122247821787660e062668b6f054b37a706664dab1be9` |
| `tryboot.txt` | `664ae5050d676c2d35bf03bcbc254496331df934957ee2f76bae01b6ed96804e` |

### Phase 6: Rust entry and minimum hardware support

**6A offline evidence:** two builds produced the same 368-byte raw `mantos-arm.bin` (SHA-256 `a8a5f742fc79cf705c517559c2798641f6dba2e2334f686cc6fef8d30054ad63`). The [startup](../kernel/arm/start.S) arms the reference watchdog sequence first. The [Rust linker script](../kernel/arm/kernel.ld) fixes entry at `0x8000`, with no remaining relocations, zeroed BSS and a 16 KiB aligned stack. Rust saves the DT pointer without reading it. Two ACT flashes (1 second off, 2.5 seconds on, twice) precede a deliberate stall; the watchdog is never fed. No disk, DMA, USB or network access is required.

`make arm-check` passed in WSL, including the unchanged reference hash, Rust calls and firmware emulation, plus 44 host tests. Windows passed 41 with three symlink cases skipped. Deliberate mutations of the timeout, BSS clear and flash timing failed the emulator checks. Staging and restoring the new binary against a reconstructed Linux snapshot preserved all seven hashes. These checks do not establish physical execution.

Preserve the proven assembly-only image. For the Rust build, explicitly choose a verified firmware load/link address or prove relocation of all code and data. Preserve `r2`, align the stack for the ABI, clear BSS before Rust, handle panic and faults without disabling recovery. Validate the DT header, size, RAM and reserved ranges before using them. Reserve the image, stacks, DT and aligned USB buffers. Start with fixed storage and polling, not a heap or scheduler.

The LED-only trial has no machine-readable indicator after reset. Do not repeat it without an observer or recording of the **Rust-generated** two-long-flash pattern. A future approved Ethernet trial can provide its own independent Rust-entry evidence via a fresh, matching boot packet; it does not retroactively prove the LED runs. Require automatic recovery in either case. Test exception reporting with interrupts masked until vectors and interrupt-controller handling are ready. Record stage, time and errors in a bounded RAM log.

### Phases 7-8: polled USB and Ethernet

The Ethernet build is separate from the 368-byte LED image and cannot pass its launcher pin. The launcher's explicit `--ethernet` profile requires the independently reviewed `mantos-ethernet.bin` size and hash and restricts staging and execution to the approved Linux boot ID. Status and restoration remain available after that ID changes. Never rename an image to bypass the profile. The [board layer](../kernel/arm/rust/src/board.rs) checks that the MMU and data cache are off, checks the firmware-patched B+ memory and peripheral mappings before USB, requests USB power and the board MAC via a property mailbox, and has no storage path. The Ethernet image retains the same assembly watchdog; no device operation extends the trial. Do not use a USB device or filesystem as a recovery dependency.

The Ethernet ACT signal shows the failure stage: 1 = device tree or CPU state, 2 = mailbox power/MAC, 3 = controller or root port, 4 = hub/NIC enumeration, 5 = NIC or PHY setup, 6 = frame I/O. Count the 250 ms flashes between long pauses. The pattern repeats until watchdog expiry. Steady green means the driver completed locally, **not** proof of reception. Only the receiver's independent run evidence establishes delivery.

```mermaid
flowchart LR
    A[ARM1176 + watchdog] --> B[Device tree and mailbox]
    B --> C[Polled DWC channel 0]
    C --> D[LAN9514 hub port 1]
    D --> E[SMSC95xx bulk endpoints]
    E --> F[Ethernet and IPv4/UDP]
    F --> G[PC diagnostic receiver]
```

The current [controller](../kernel/arm/rust/src/dwc.rs) uses one 512-byte DMA bounce buffer, one packet per channel enable and high-speed transfers only. It has a 100 ms packet deadline, frozen-clock detection and a nine-second controller lifetime. The [hub code](../kernel/arm/rust/src/enumerate.rs) validates VID/PID and discovers endpoints rather than assuming endpoint numbers. The [NIC driver](../kernel/arm/rust/src/smsc95xx.rs) waits for link negotiation, supplies the TX command words and checks RX lengths and status before stripping FCS. It does not write the EEPROM. No external devices, low/full-speed splits or interrupt-driven USB classes are supported.

1. Verify host power, controller identity, reset and port status with deadlines. Isolate CPU/MMIO/bus address conversion. Test buffer ownership, alignment, cache maintenance and barriers before any DMA.
2. Implement endpoint-zero control transfers, descriptor length checks, addressing and configuration. Enumerate the LAN9514 hub, power/reset the correct downstream port and identify `0424:ec00`. Bound retries for NAK, stall, disconnect and missing devices. No unrelated USB classes.
3. Discover bulk endpoints, initialize the SMSC95XX MAC/PHY, verify link, and transmit one identifiable Ethernet frame. Require a packet capture on the development PC, not just a completed USB transfer. Then verify receive and malformed-frame handling. Repeat recovery with no cable.

### Phases 9-10: first packet and remote visibility

The [shared wire format](../kernel/shared/src/net/frame.rs) writes Ethernet II, IPv4, UDP and ARP into caller-owned buffers, using the existing [checksums](../kernel/shared/src/net/checksum.rs). The [network of programs](../kernel/shared/src/net/stack.rs) is shared as well; this trial image does not use it. The Pi trial uses USB Ethernet and a configured peer instead. Its receive path is deliberately limited to ARP, not UDP commands. The [UDP parser](../kernel/shared/src/net/udp.rs) provides an independent round-trip test of the shared encoder.

Use an isolated test LAN, a reserved non-conflicting source IPv4 and a configured PC destination. Do not blindly reuse the Linux SSH address. Start with a known peer MAC for transmit-only testing if necessary, then ARP and a checked receive path. DHCP, routing beyond the local subnet and TCP come later.

**Diagnostic v1 contract:** one UDP datagram per event, maximum 512 bytes including a 20-byte header. Network byte order: magic `MANT` (4 bytes), version `1` (u8), kind (u8: 1 boot, 2 log, 3 heartbeat, 4 panic), payload length (u16), run ID (u32), sequence (u32), elapsed milliseconds (u32), then exactly that many UTF-8 payload bytes. Boot payload identifies the build. Assign a new run ID per trial, start sequence at zero, allow wrap, and track gaps by sender and run. Reject malformed or oversized data; never interpret it as commands.

Run `py tools\pi_diagnostics_test.py` on Windows or `python3 tools/pi_diagnostics_test.py` in WSL. `py tools\pi_diagnostics.py` listens passively on `127.0.0.1:5000` until interrupted. For a physical trial explicitly choose the PC's isolated test interface with `--bind` and the agreed `--port`. By default the receiver does not reply. With `--require-ack`, it first requires all six events, then sends one peer-only `MTCH0001` challenge containing the big-endian run ID and a random 20-byte token and requires the matching `MTACK001`; this opt-in requires port 5000 and a specific unicast bind on the same private `/24` or loopback. It tracks up to 128 sender-IP/run pairs, reports forward gaps after the first observed event and does not rewind on late packets. Missing packets before the first observed sequence cannot be inferred by the receiver; require the boot event separately.

**Bounded trial verification:** use the PC's local IPv4 for `--bind`, the reserved MantOS source IPv4 for `--expect-sender`, and the build's fresh decimal `--expect-run`. The example uses documentation addresses only:

```powershell
py .\tools\pi_diagnostics.py --bind 192.0.2.2 --expect-sender 192.0.2.1 --expect-run 16909060 --timeout 120 --log trial-16909060.log
```

Start just before a separately approved reboot. Save stdout and stderr with the build digest. This mode requires source port 5001 and all six expected sequence/kind/payload combinations with nondecreasing device times below 12 seconds. It tolerates reordering and identical duplicates, ignores unrelated senders and runs, and reports missing sequences on timeout. The deadline (1-600 seconds) does not restart on traffic. Only a complete event set returns success. The deadline covers packet arrival, not Linux startup. Verify Linux recovery independently even after a receiver failure. IDs correlate events but do not authenticate packets; keep the trial network isolated.

Start the receiver before boot. Require a captured boot event matching the trial, then buffered early logs, heartbeat and a controlled fault report where possible. Confirm recovery with the receiver absent. The native trial's bounded receive phase starts after the six events: it accepts only the configured peer's UDP challenge and returns an ACK, with no shell, reset or other command channel. A local simulator or loopback success is not physical ACK proof; physical two-way status still requires independent observation and the reviewed recovery policy.

### Log collection without risking the boot card

`--log` mirrors receiver output into a new UTF-8 file on the PC, with UTC timestamps and immediate flushing. Use a unique filename per run. The verifier records missing sequences even if no packet arrives. Keep the associated image digest, boot IDs and Linux restoration results with the capture. An empty receive window is not a device-side trace.

Linux already mounts `bootfs` (`/dev/mmcblk0p1`, FAT32, 512 MiB) read/write at `/boot/firmware`. Do not mount it twice or use it for trial logs. The Linux root is `/dev/mmcblk0p2` (ext4); Linux can archive results under the user's home directory after recovery. The operator-approved MantOS data partition is `/dev/mmcblk0p3` (FAT32, label `MANTOS`, 1 GiB); it is currently unmounted and must not be mounted or written without a separate approved plan. Linux is not running during bare-metal execution. The current ARM image has no real SD or FAT writer, and a watchdog reset during a write could damage storage.

The two PC receiver logs from 2026-12-21 were copied to `/home/pi/mantos-logs.Hpnr9WCi/` after recovery. Both SHA-256 values matched the PC originals. Inspect them from Linux with `cat /home/pi/mantos-logs.Hpnr9WCi/udp-*.log`. They contain the trial identifiers, image digests, listener timestamps and missing sequences, **not** logs from inside the ARM driver.

`CONFIG_PSTORE_RAM=y` alone does not reserve RAM. The inspected Linux boot exposed an empty `/sys/fs/pstore` and no confirmed ramoops region. Both `ETHERNET_RESULT` and `MANTOS_TRACE` are volatile. A future persistent device trace needs a separately verified retention channel or independent hardware, not arbitrary SD sectors or unreserved RAM.

**Historical read-only investigation (2026-12-21, before operator-approved formatting):** `/dev/mmcblk0p3` was a 1 GiB MBR type `0x83` partition (`69e3a714-03`) starting at sector 13254656, length 2097152 sectors of 512 bytes. It was not mounted, listed as swap, referenced in fstab or held by a mapped device. `blkid` and `wipefs --no-act` found no filesystem signature; `file` reported `data`. A read-only comparison with zeros detected nonzero bytes. This historical state was superseded by the separately approved FAT32 formatting described above. Do not mount, initialize or write to p3 without a new approved plan. A power cycle cannot repair a damaged card.

### ARM trace snapshots (RAM only)

The [Ethernet entry](../kernel/arm/rust/src/ethernet.rs) records a checkpoint at Rust entry and after each attempted stage: device tree, power/MAC mailbox, USB host, hub/NIC enumeration, NIC/PHY, and frame exchange. The first returned error terminates the trace. A stall can leave a valid prefix; the last completed stage is not proof of the next stage's failure. A completed exchange only means the local driver returned successfully, not that the PC received a packet.

The [encoder](../kernel/arm/rust/src/boot_trace.rs) appends at most seven 32-byte records to a 512-byte zeroed BSS buffer. Each little-endian record (`<4sBBBBIIIIII`) contains `MTLG`, version 1, stage, outcome (1 OK, 2 failed), USB error (255 on success), run ID, sequence, elapsed microseconds, detail, zero reserved word and CRC32 over the preceding 28 bytes. The writer publishes the magic last. Detail holds the DT pointer at entry, USB address/IN/OUT endpoint numbers in the low three bytes at enumeration, or six locally submitted events on frame success. No trace operation feeds the watchdog.

Run `make arm-ethernet-check` first. Follow the [snapshot export example](../kernel/arm/rust/README.md) to save the actual emulated RAM bytes. The [Linux/Windows reader](../tools/pi_boot_trace.py) accepts a regular snapshot file, not a device. Exit 0 means complete, 1 means failed or incomplete and 2 means invalid data, including a stale run ID. Do not use an emulator snapshot as physical boot evidence.

### Repeating the Ethernet checks without a Pi

1. With the [build prerequisites](../kernel/arm/rust/README.md) available in WSL, run `make arm-ethernet-check`. This does not require SSH, a cable, an external listener or a free port 5000. `make arm-check` remains the independent LED and Linux safeguards regression suite.
2. The [peripheral model](../kernel/arm/check_ethernet.py) runs the actual raw ARM image under Unicorn. It supplies a synthetic device tree, mailbox, DWC register and DMA responses, the observed B+ hub and NIC configuration descriptors, PHY state, a peer ARP request and empty polls. The model does not supply the outgoing frames.
3. The harness checks the captured USB TX headers, Ethernet addresses, IPv4 and UDP checksums, source port 5001 and destination port 5000. It relays only the extracted payloads through temporary IPv4 loopback sockets into the [real receiver](../tools/pi_diagnostics.py). Expect run ID `0x01020304`, sequences 0-5: one `MantOS ARMv6 ethernet-v1` boot, one link log and four heartbeats, plus one matching ARP reply. The simulator also checks the bounded challenge/ACK exchange; this remains loopback model evidence, not physical two-way delivery.
4. Build-only example with documentation addresses: `make arm-ethernet LOCAL_IP=192.0.2.1 PEER_IP=192.0.2.2 PEER_MAC=02:00:00:00:00:02 RUN_ID=16909060`. The output is separate from the simulation and the LED build. Do not deploy this example.

5. For a configured image, follow the [exact-image replay instructions](../kernel/arm/rust/README.md). Pass its own `network.bin` and matching ELF. This runs the same positive and negative simulations without sending traffic to the configured LAN addresses.

**Before a physical Ethernet trial:** arrange a distinct entry signal and have physical recovery available. Reserve an isolated same-link IPv4 pair, the receiver's actual unicast MAC, a fresh run ID and a capture on the correct PC interface. Review DMA and timing assumptions, image size/hash, alternate configuration, power-cycle access and the exact new launch authorization together. Do not substitute the network binary for the pinned LED image. Require a real packet capture, matching receiver log and automatic return to healthy unmarked Linux. Verify an unplugged-cable run separately. Missing packets or a boot ID change alone do not prove board execution.

**Remaining limits:** the host emulates synchronous completions, not electrical reset, real FIFO pressure, PHY timing or cache coherency. ARP is limited to the configured peer. The first build sends a fixed link log, not a general buffered log or panic stream. `ETHERNET_RESULT` in RAM is for emulator inspection only; it is not persistent. Dynamic neighbor discovery, address assignment, general UDP receive and remote commands are not implemented in the Pi trial; only the bounded peer challenge/ACK exchange is present.

### Phases 11-14: deferred OS work

- **11:** add page allocation and scheduling with separate task stacks, ownership tests, progress monitoring and fault recovery. Do not depend on the x86 IDT or paging layout.
- **12:** embed a read-only RAM filesystem first. Consider network-delivered development files next. Persistent storage requires a separate decision, identified disposable media and read-only tests before any writes. Never use the unknown third partition by assumption.
- **13:** define an ARM executable format and syscall ABI, user/kernel isolation and process cleanup before porting the shell. Existing x86-64 executables and modules are not portable binaries.
- **14:** add framebuffer and input after diagnostics. Require network and recovery to survive absent or failed devices. No desktop or self-hosted compiler prerequisite for networking.

## Hardware validation history

The following records describe past trials, not installation instructions. Never replay the kernel replacement or kexec experiments as part of normal development.

### Phase 1: preserve Linux

Phase 1 was completed on 2026-12-20. A 92 MiB archive of the complete firmware directory was created at `/home/pi/mantos-backup-20261220T2301Z/firmware-backup.tar` and copied to local session storage. Archive integrity, a full archive comparison, and the original kernel/initramfs/config/cmdline checksums all passed. No boot files or partitions were changed and the Pi was not rebooted. The recovery record is stored with the local backup.

### Phase 2: archived kexec experiment

The WSL cross-build used Raspberry Pi Linux snapshot `16ae2649dcfadf9d81445b1177a3191efa3cb82e`, the Pi's config, `CONFIG_KEXEC=y` and no crash dumps. With approval, the rebuilt image replaced `/boot/firmware/kernel.img` (SHA-256 `803ddf1d57a0664d3e1648c40d7aeff4556a6358499ab0b0dd85660432389678`). Its staged copies are `/home/pi/phase2-kernel.img` and `/home/pi/phase2-kernel.config`. Linux booted, SSH returned, `kexec_load_disabled` was `0`, and staged `kexec-tools 2.0.29` under `/home/pi/phase2-kexec` loaded and unloaded images. No system package was installed.

**Resolved regression:** the rebuild reused `6.18.65+rpt-rpi-v6` without installing matching modules. With `CONFIG_MODVERSIONS=y`, the release string was insufficient. The installed IPv6 module expected `skb_recv_datagram` CRC `0xb05dac85`; the rebuild exported `0x70738a62`. Linux reported symbol version disagreements. nginx could not open `[::]:80` (address family unsupported). Module loading, binfmt registration and its mount also failed. SSH over IPv4 is not a sufficient health check.

### Restored Linux baseline (verified)

Boot 3 passed after the vendor image was staged, synced, verified and renamed over `kernel.img`. SSH returned after about 3 minutes 9 seconds (boot ID prefix `4a7682ae`). The firmware flag was 0, the marker absent, and `/proc/version` identified the vendor build. All four original boot-file hashes matched Phase 1. IPv6 was live, nginx listened on both IPv4 and IPv6 port 80, and systemd reported `running` with no failed units. No symbol version errors were found in the current kernel journal. The vendor firmware reboot notifier is present; kexec is no longer needed.

The packaged `/boot/vmlinuz-6.18.65+rpt-rpi-v6`, root-owned `/home/pi/phase2-rollback/kernel.img` and archived `firmware/kernel.img` matched SHA-256 `018d3637cf9ee1650aa1353b558dbda519c97c4638ad01003b3178420f119c65`. The active initramfs, `config.txt` and `cmdline.txt` matched Phase 1. Any future custom Linux build would need a distinct release, its own modules and matching initramfs; it is not part of this plan.

### What the previous tests established

The ARM image, rebuilt Linux (immediate and systemd shutdown paths), and original rollback Linux (systemd) did not return to SSH before physical intervention. The later Linux tests included the initramfs and current command line. The last physical restart restored SSH to the Phase 2 kernel. No prior-boot journal or serial capture establishes where execution stopped. The recovered Pi reported `kexec_loaded=0`.

**The Linux tests did not isolate kexec.** They explicitly supplied the on-disk `bcm2708-rpi-b-plus.dtb`. Its `memory@0/reg` is `<0 0>`; the firmware-populated live tree has `<0 0x1c000000>` (448 MiB). Linux skips zero-sized banks. The ARM kexec-tools 2.0.29 loader updates boot arguments and initrd locations but does not populate that RAM size in a normal explicit-DTB load. This is a plausible independent Linux boot failure, not evidence that MantOS ran or that the board cannot kexec. If revisited offline, compare the firmware-provided `/sys/firmware/fdt` with the raw DTB, including memory reservations and device properties. No further kexec execution is planned.

**Do not reuse `/home/pi/phase3-mantos-arm-test.bin`** (SHA-256 `06221e3a60df4461c8fb0621598083c9e2b4836cb77c0eed1b40287b2330b8fb`). The Pi and local binary matched. Disassembly confirmed two defects in that original build:

- The two `bic` operations use **keep** masks as **clear** masks. They remove the required `0x5a` password byte from both `PM_RSTS` and `PM_RSTC`. The image stops the watchdog first and cannot reliably re-enable full reset. This alone can leave the payload spinning indefinitely if reached.
- The signal configures GPIO17 but writes bit 17 at `GPSET1` (`+0x20`), targeting GPIO49, not GPIO17. Neither is the B+ green ACT LED. The live device tree specifies GPIO47, active high. An unlit LED was not evidence of a particular failure stage.

### 3A: Linux-only rehearsal (passed)

Boot 1 passed on 2026-12-21. SSH was reachable after about 3 minutes 12 seconds. The boot ID changed from `37d88cc9` to `ead65eb3` (prefixes), the firmware flag was 1 and the marker was present. The vendor build `1:6.18.65-1+rpt1` ran with IPv6 live, nginx and SSH active, no failed units and unchanged default hashes.

Boot 2 passed after an ordinary reboot without physical intervention. SSH was reachable after about 3 minutes 8 seconds, boot ID `d70edd9a`, firmware flag 0, marker absent. The unchanged Phase 2 default returned with exactly the same four failed units as before the trial. This demonstrated one-shot selection and fallback, not watchdog recovery.

After boot 3 the alternate `kernelpi.img`, `cmdprobe.txt` and `tryboot.txt` are still the verified Linux-only trial. Do not overwrite them without approval. No MantOS binary is selected by either boot path.

The separate `tryboot.txt` mirrored Linux settings with `kernel=kernelpi.img`, `auto_initramfs=0`, explicit `initramfs initramfs followkernel` and `cmdline=cmdprobe.txt` (original line plus `mantos.probe=linux1`). A normal Linux boot without the marker would not have proved selection.

### 3B: Reset-only ARMv6 probe (passed on hardware)

The first approved firmware test on 2026-12-21 used a 4,312-byte probe (SHA-256 `1a989b28df45f921eea7d4ad02395750f8f73b76b23b00f7cb2d498d0ad2fded`), four-second watchdog and three 250 ms flashes. The observer saw activity but could not distinguish the pattern from ordinary SD traffic. No manual intervention occurred. SSH returned in about 3 minutes 9 seconds (boot ID prefix `4a7682ae` to `3768cdee`), flag 0, vendor Linux healthy. Reset status `0x20` was unchanged and is not proof of probe entry. The original Linux-only `tryboot.txt` hash was restored and the temporary probe removed. A physical power cycle is available but SD-card access is not.

The revised [entry and payload](../kernel/arm/start.S) arm a twelve-second full reset before touching the LED. The intended signal is three slow green ACT flashes (1.5 seconds off, 1.5 seconds on, repeated three times), then about three seconds dark until reset. The code deliberately stops making progress and never feeds the watchdog. There is no storage, network or serial dependency.

The 4,312-byte slow-pulse build (SHA-256 `ae927dd68137c63f63c83ec0666112b828cb834e6a75568071fa57261c47dd8f`) passed offline emulation. Only the two timing values changed. At 11:32:41 CET the approved firmware `tryboot` selected `mt3b.img` from the alternate configuration with `arm_64bit=0` and `auto_initramfs=0`. The observer confirmed the three slow flashes and **no manual reset or power cycle**. The payload deliberately spins after the pattern. This verifies bare-metal entry and automatic recovery, not a full MantOS ARM Rust kernel or an exact measurement of watchdog duration.

SSH was reachable at 11:35:57 CET (about 3 minutes 16 seconds including shutdown and Linux startup). The boot ID changed from `3768cdee` to `c0aee960`, flag 0, no trial marker. Reset status was again `0x20`; the distinctive LED pattern and unattended return, not this status alone, establish the result. IPv6 was live, nginx and SSH active, systemd running with zero failed units. The saved Linux-only `tryboot.txt` was restored (SHA-256 `664ae5050d676c2d35bf03bcbc254496331df934957ee2f76bae01b6ed96804e`), the temporary probe and staging files removed, and all seven Linux default and alternate hashes rechecked.

Build and check from the repository root with GNU `arm-linux-gnueabihf` binutils and Python 3 with Unicorn 2.1.4:

```sh
make -C kernel/arm check-reference
```

The [offline test](../kernel/arm/check_probe.py) runs the raw instructions on an emulated ARM1176 at two load addresses, traces watchdog and GPIO writes, checks handoff registers and stack, and simulates timer wrap and a frozen counter. This checks what the CPU writes, not whether the board resets.

The [probe linker script](../kernel/arm/linker.ld) keeps the raw probe position-independent. Keep it separate from the Rust link contract. The physical result covers a stall after the protected watchdog writes, not hangs before them or future USB paths.

The independent `reboot -f` test on 2026-12-21 returned to Linux and SSH. It did not test watchdog expiry. `systemd` held `/dev/watchdog0` and the independent timeout test failed to open it; no timeout was changed. Leave the system watchdog owner alone.

### 5 / 6A: first Rust firmware trial (recovery verified, entry inconclusive)

On 2026-12-21, the coordinator verified the four-file bundle, ran dry-run checks, staged the pinned 368-byte candidate and verified the saved Linux alternate. The temporary configuration selected `mt3b.img` at `0x8000` with `arm_64bit=0` and `auto_initramfs=0`. At 12:05:46 CET one approved tryboot request was issued. SSH disconnected before the command's remote exit status could be collected. No second reboot was requested.

SSH was reachable at 12:09:19 CET (about 3 minutes 32 seconds later). The boot ID changed from `c0aee960` to `37e4d894`, vendor Linux returned with the normal command line, `tryboot=0`, reset status `0x20` and no reported manual intervention. The operator was away and did not see the LED. Neither a changed boot ID nor this reset status distinguishes a Rust watchdog reset from an ordinary Linux boot.

The launcher verified `staged` after the reboot, restored the saved alternate, then reported `baseline`. All seven hashes matched; transient files and both temporary Pi bundles were removed. IPv6 was live, SSH, nginx, module loading and binfmt services active, and systemd reported `running` with no failed units. Default Linux files were never replaced in this trial.

### 6A: second approved LED trial (recovery verified, entry still inconclusive)

On 2026-12-21 at 12:58:54 CET, the identical 368-byte image was requested once via `tryboot`. SSH disconnected during shutdown and returned by 13:02:27 CET (about 3 minutes 33 seconds). Boot ID prefix changed from `37e4d894` to `e6613150`, firmware flag 0, reset status `0x20`. The operator could not check ACT. No further reboot was attempted. The coordinator restored the Linux-only alternate, verified all seven hashes and removed the temporary bundles. SSH, nginx, IPv6 and module services were healthy, with no failed units.

### 7-10: offline Ethernet evidence (not a hardware pass)

On 2026-12-21, all 21 Rust host tests passed. The configured example and simulator produced identical 23,932-byte images (`20359f3d68e57891b25a901dce104ca29a91301a34117c8676a70fdba6eb818e`), linked at `0x8000` with no relocations. The link-up simulation verified six MANT events and one ARP reply. Nine negative simulations sent no frames: absent RAM, reserved memory overlap, wrong DMA mapping, missing mailbox response, stuck reset, missing hub, stuck channel, wrong NIC and no link. All reached the expected result within the simulated watchdog window without refreshing it. The archived board DTB was also rejected with its original zero RAM range and accepted with the previously observed RAM size applied in memory.

The reference probe and LED kernel hashes remained unchanged. All 44 host tooling tests and 15 x86 network tests passed; the x86 64-bit Rust kernel remained within its 128 KiB pre-kernel loader limit. No Pi changes or hardware reboots were part of this offline milestone.

### Receiver and wired path validation (2026-12-21)

Read-only Linux checks confirmed a five-port `0424:9514` hub and `0424:ec00` Ethernet function at 480 Mbit/s USB speed, bulk IN `0x81` and OUT `0x02` with 512-byte packets, interrupt IN `0x83`, and the expected DMA ranges. A Linux process sent a single labeled 49-byte `MANT` log datagram from UDP 5001 to Windows UDP 5000. The PC verified the sender, fresh run ID and exact payload. This was **not** a MantOS packet. The listener closed; no firewall settings changed.

The updated simulator replayed both the standard example and a second configuration (run `23947542`) through the strict receiver. Both passed all six events, one ARP reply and nine fault scenarios. All 21 Ethernet Rust tests and 50 WSL host tests passed; 47 Windows tests passed with three symlink cases skipped. The launcher's LED-only pin remains unchanged.

### Linux-assisted wire run 1538106117 (2026-12-21; not native evidence)

On the real B+ running Linux, an unprivileged non-setuid ARMv6 ELF was launched from a fresh `/dev/shm` tmpfs and removed afterwards. It was linked against the same `mantos_core::net::diagnostics` codec as the native trial. The ARM encoder produced six distinct MANT messages; Linux provided UDP/IP/Ethernet/USB and the Python replies. Over `192.168.178.36:5001` (eth0, 100/full) to PC `192.168.178.27:5000` and back, the PC's random `MWCH0001` challenge and returning `MWACK001` matched. This verifies the Linux-assisted codec and wire path only: it is **not** proof of native MantOS USB, firmware boot or Ethernet, and it is not the native `MTCH0001`/`MTACK001` exchange.

All seven baseline hashes remained intact on the same Linux boot; there was no reboot or deployment. The historical `vcgencmd get_throttled=0x50000` reports previous undervoltage and throttling, while Linux logged normalized voltage. Neither observation proves the cause of the earlier failures. WP02 and WP08 remain blocked because there is no independent physical observer; no native trial is authorized by this result.

The native trial remains bounded and peer-only: after six events it accepts a `MTCH0001` challenge containing a big-endian run ID and 20-byte token, then returns `MTACK001`; it has no commands. The receiver defaults to passive operation. `--require-ack` opts into the strict private-unicast `/24` or loopback check on port 5000 after six events. Local success is not physical ACK proof. Current simulator checks cover ACK plus ARP, HFIR 7499, GUSBCFG, NYET/PING, LAN8700 PHY `0x0007c0c3` power-down and reset, and replay with a sanitized live device tree through `--dtb`; they do not establish a root cause.

Repeat the Linux-assisted fixture using the [build and local test instructions](../kernel/arm/rust/README.md#linux-assisted-wire-fixture). Use a new local fixture run ID and matching release artifacts; do not upload an image or replay a boot trial.

### Physical Ethernet trial 1328167070 (inconclusive entry; no delivery)

The operator confirmed that the wired pair and Pi address were reserved for this test. The exact 24,432-byte build (`4785c1b7281c4911fb332a35286da2bb0c0da7a126ba0f293dd2b8a04b7eae50`) passed the six-event, ARP and ten negative simulations, including TX stall. With explicit approval, the Windows receiver bound the PC's Ethernet address before one firmware tryboot at 13:36:22 CET. It received none of sequences 0-5 within 100 seconds. The ACT signal was not observed. No particular failure stage can be inferred.

SSH returned at 13:39:47 CET (`e6613150` to `9c196854`, flag 0) without intervention. All seven hashes were restored, systemd reported healthy vendor Linux and temporary files were removed. Linux subsequently reported DWC ID `0x4f54280a`, `GHWCFG2=0x228ddd50`, `GHWCFG3=0x0ff000e8`, and the expected FIFO layout. Its read-only firmware MAC query returned the same address as the wired interface. These are Linux observations, not a bare-metal result.

### Physical Ethernet trial 387019177 (no delivery)

The second approved build (24,472 bytes, SHA-256 `9a9b44ea79272e43082793198e0799196bb4308575b3fa52f9922fb24668ef15`) allowed 800 ms after link negotiation, spaced heartbeats by 300 ms and repeated the ACT error code until reset. The exact image passed the updated simulation with the observed DWC capability registers. At 13:50:41 CET the Windows receiver was listening before tryboot. All six sequences were missing at the 120-second deadline. The operator could not observe the LEDs and reported no intervention.

SSH returned by 13:54:01 CET (`9c196854` to `b5351f07`, flag 0). The launcher restored the alternate and verified all seven baseline hashes. Both temporary bundles were removed; Linux services and IPv6 were healthy. Physical Ethernet remains unverified. Obtain independent stage evidence before repeating trials.

After adding receiver file logging, the WSL checks passed 52 host tests, 21 Ethernet Rust tests, ten simulated failure cases and one successful simulated six-event exchange. Windows also passed all 17 receiver tests and a bounded six-event file capture. These are offline results, not a hardware pass.

### Internal trace validation (offline, 2026-12-21)

The instrumented test image (27,348 bytes, SHA-256 `4d862901c8c42a1f989c0e559a77b642f43c4761fc0aa14ce2983097a7d327e7`) produced eleven 512-byte snapshots. The decoder identified a clean run and the expected checkpoint/error in all ten fault cases, including mailbox timeout, missing hub, link down and TX stall. The suites passed 24 Rust tests and 60 WSL host tests; Windows passed 57 with three symlink skips. The assembly reference and Rust LED hashes were unchanged. No new physical boot, mount, formatting or SD write was performed for the trace work.

## Related documentation

- [Current boot process and disk layout](boot.md)
- [32-bit pre-kernel/intermediary](pre-kernel.md)
- [Current 64-bit Rust kernel plan](plan.md)
- [Repository README](../README.md)
- [kexec manual](https://manpages.debian.org/trixie/kexec-tools/kexec.8.en.html)
- [Raspberry Pi one-shot boot semantics and model coverage](https://github.com/raspberrypi/documentation/blob/master/documentation/asciidoc/computers/raspberry-pi/bootflow-eeprom.adoc#fail-safe-os-updates-tryboot)
- [Raspberry Pi Linux reboot notifier](https://github.com/raspberrypi/linux/blob/16ae2649dcfadf9d81445b1177a3191efa3cb82e/drivers/firmware/raspberrypi.c#L189)
- [BCM2835 watchdog and reset registers](https://github.com/raspberrypi/linux/blob/16ae2649dcfadf9d81445b1177a3191efa3cb82e/drivers/watchdog/bcm2835_wdt.c#L102)
- [ARM kexec-tools 2.0.29 DTB handling](https://github.com/horms/kexec-tools/blob/v2.0.29/kexec/arch/arm/kexec-zImage-arm.c#L804)

### Read-only SD log probe (2026-12-22; passed)

The operator approved each step. Linux created `/MANTOS.LOG` on p3 with a marker record; no other p3 file changed. The first probe (46,465 bytes, SHA-256 `127278ab2a674965403b5ad67be19735b88db9741bed00b9004bfb49f8ff415a`) returned to Linux, but nobody watched the LED, so its result is unknown.

The second probe (46,785 bytes, SHA-256 `1e9880f4bb0290e403ee03e39915ffabfae63b4da6093257c0b1031f53515795`) also reports its result through the time until the reset. Times run from the first failed SSH connection to the start of the Linux kernel, taken from `/proc/uptime`:

| Boot | Time offline |
| --- | --- |
| Ordinary reboot, 11:06 | 13.6 s |
| Probe, 11:10 | 77.3 s |

The extra 63.7 seconds match a pass (60 seconds plus a second firmware load). A crash would add about 12 seconds plus the firmware load, and the nearest failure 90. **This is the first evidence that MantOS Rust code starts on this board, accepts its device tree and reads its SD card.** It rests on one measurement of each kind; no LED observation was reported.

Boot ID `2083c5a9` changed to `257604d4` without intervention. The launcher restored the Linux-only alternate. All seven boot-file hashes, the partition table and the first 8 MiB of p3 were unchanged. The `config.txt` baseline is now `4483662f…`, which includes the ST7789 display settings added on 2026-12-21.

### One-record SD log write (2026-12-22; passed)

After the probe passed, the operator accepted the risk to the irreplaceable card and approved one write. The image (52,001 bytes, SHA-256 `55693848aa57f7aa45dd1fdd00fe967f93f3f4fb2d5dba56e7b9878ec5fada5c`, run ID 1932657331) first passed all 12 QEMU scenarios on copies of the real card layout. Linux had logged no low voltage since startup.

The board was offline for 77.1 seconds, again matching a pass. Linux then decoded the new record from `/MANTOS.LOG` slot 1: run ID 1932657331, sequence 0, stage 10, 958,784 microseconds, payload `native-log append`. **This is the first proven native MantOS SD write.** In the first 8 MiB of p3, only card sector 13258897 changed. All seven boot-file hashes and the partition table were unchanged, and Linux logged no card or filesystem errors. Boot ID `257604d4` changed to `57720c40` without intervention.

### Logged Ethernet trial (2026-12-22; stopped at the power request)

The operator approved one trial and up to six log writes. The image (97,966 bytes, SHA-256 `2dfcc067cfd330669dda1823cef8ee11a8fbbaf27569f64cfb65b37e683b6125`, run ID 1839309123) passed 14 simulated scenarios on copies of the real card and device tree. Before the trial, a UDP packet sent by Linux on the Pi reached the PC receiver, so the cable, addresses and firewall were working.

The receiver got none of the six sequences. **The SD log shows why.** Linux decoded two new records:

| Slot | Stage | Time | Result |
| --- | --- | --- | --- |
| 2 | 1, device tree | 0.004 s | Accepted, device tree at `0x1bfe8400` |
| 3 | 2, USB power and MAC address | 0.542 s | `0x100`, timeout |

[`power_and_mac`](../kernel/arm/rust/src/board.rs) waited its full 500 ms without accepting a mailbox reply. USB, the hub and the network chip were never touched. The board stayed offline 123.4 seconds longer than an ordinary reboot, which matches the code for stage 2. The earlier trials used the same request, so this may also explain them, but they left no record.

Linux on the same firmware reports a 1 microsecond USB power delay. Its driver differs from ours: it sends each request separately, does not set the wait bit in the power state, accepts any reply on the property channel instead of requiring the same address, and allows three seconds. Which difference matters is not known.

Only card sectors 13258898 and 13258899 changed in the first 8 MiB of p3. All seven boot-file hashes and the partition table were unchanged. Boot ID `57720c40` changed to `4c42f2ba` without intervention.

### Native Ethernet trial (2026-12-22; passed)

The image (99,118 bytes, SHA-256 `1586dddfcb6f4493a86af5831842dafff13572774613d0d1f0fac3dfb3906bc0`, run ID 1733765301) sent the firmware requests separately and allowed three seconds for USB power. It first passed 14 simulated scenarios on copies of the real card and device tree.

**The PC received sequences 0 to 5 and verified the reply to a random challenge**, so both directions work. The SD log identifies the run before USB starts:

| Slot | Stage | Time | Result |
| --- | --- | --- | --- |
| 4 | 1, device tree | 0.005 s | Accepted |
| 5 | 2, firmware revision | 0.043 s | Reply after 60 us |
| 6 | 2, MAC address | 0.078 s | Reply after 19 us |
| 7 | 2, USB power | 0.641 s | **Reply after 527,649 us** |
| 8 | 3, USB host | 0.903 s | Port enabled at high speed |
| 9 | 4, hub and network chip | 1.181 s | Found, `0424:ec00` at address 2 |
| 10 | 5, network chip setup | 2.951 s | 100 Mbit/s full duplex |
| 11 | 6, frame exchange | 4.999 s | 8 frames sent, 5 received |

**Cause of the first logged failure:** USB power takes 0.528 seconds, and the old limit was 0.5. The reply used the same address form, so the old address check was not the problem. The 2026-12-21 trials used the same limit, so they probably failed here as well, but they left no record.

Only card sectors 13258900 to 13258907 changed in the first 8 MiB of p3. All seven boot-file hashes and the partition table were unchanged, and Linux logged no card, filesystem or voltage errors. Boot ID `4c42f2ba` changed to `2e3e85c6` without intervention. This is one successful run. An unplugged cable, longer runs and repeated trials are untested.

### Kernel self-test (2026-12-22; passed)

The [self-test](../kernel/arm/rust/README.md#kernel-self-test-threads-and-programs) runs threads and the PC's `hello`, `parent` and `worker` in protected memory, with the caches on. It contains no SD card, USB or network code.

| | Run 1 | Run 2 |
| --- | --- | --- |
| Image size | 77,416 bytes | 77,456 bytes |
| SHA-256 | `d2cf281422c4d50ac21b0de8c2d34eedd1606b4a65b8a19ecaf9fb6b8e83cd65` | `fbc106f26b0df8334d1038f66964ae1e7b6566bc6315f0bfa6a8355759bc8c59` |
| Extra time over a normal reboot | 19.7 s | **63.3 s** |
| Meaning | Watchdog reset while the programs ran | Passed: 60 s plus the second firmware load |

**Why run 1 failed:** the programs were too slow, not wrong. When no other thread was ready, the scheduler gave the processor to the idle thread, which slept until the next tick. Each of the worker's 1,024 yields therefore cost up to 10 ms. The PC had the same rule, so a program that computed alone got only about half the processor there. The [shared scheduler](../kernel/shared/src/sched.rs) now idles only if nothing else can run. The QEMU check had missed it because QEMU does not run the watchdog; it now measures the time.

After both runs the boot files, the partition table and the first 8 MiB of p3 were unchanged. The result rests on one successful run and on its timing; the programs' text was not seen on the board.

### Status display on the board (2026-12-22; passed)

MantOS ran [status](programs/status.md) on the ST7789 display for five minutes, twice, while other programs started, computed, failed and ended. The image has 145,720 bytes and SHA-256 `e06e9fc4dbac9dad15d94ee66612d28d07c11af4bb3b025f0a8f3d8f1013863a`. It contains no SD card, USB or network code.

| | Run 1 | Run 2 |
| --- | --- | --- |
| Offline (CET) | 15:23:22 | 15:35:39 |
| Extra time over a normal reboot | 318 s | 318.5 s |
| Expected | 300 s, 12 s of watchdog and the second firmware load | The same |
| Last picture in the panel | Clock at 0:05:11, `status` running with 2% | Left on the display |

Before run 1, Linux filled the panel with random data. Afterwards its memory held the complete picture, which `pi_panel.py` read back. The operator then saw that picture and confirmed that it looks right, and watched run 2 live. Boot files, partition table and the first 8 MiB of p3 were unchanged after both runs.

**Memory:** the firmware gives the processor 448 MiB. This version uses only the first 32 MiB, and offers 16 MiB of them to programs, 2 MiB each.

### Web server on the board (2026-12-22; passed)

The kernel with the status display now also drives the USB network chip and runs the PC's `webserver`. The image has 215,176 bytes and SHA-256 `d027f6b45f85c4437c5fd61d26cf454cbe7a55b41d441dcdab9486b312009f76`. It contains no SD card code. A PC at `192.168.178.27` loaded the page and pinged `192.168.178.36` all the time.

| | Result |
| --- | --- |
| First page after Linux went offline (16:22:18 CET) | 17 s |
| Page loads every two seconds until the planned end | 390 of 390 correct, median 31 ms |
| Pings | 388 of 390; the longest took 39 ms |
| 260 further loads, up to eight at once | All correct; four at once gave 118 per second |
| Longest wait | 3 s with eight at once, because the server takes four and the others ask again |
| Extra time over a normal reboot | 619 s; 618 were expected |
| Last picture in the panel | Clock at 0:10:11, address and 16 frames per second, processor 2% |

Boot files, partition table and the first 8 MiB of p3 were unchanged. Not tested yet: pulling the cable while the system runs.

### Shell over telnet on the board (2026-12-22; passed)

The PC's [msh](programs/msh.md) and [telnetd](programs/telnetd.md) ran on the Pi for ten minutes, next to the web server and the status display. The image has 297,108 bytes and SHA-256 `4032c37389015efdc645b54d5d59e1e60f1fdf9a07c7c7ef4b6653d1fa19f5a7`. It contains no SD card code.

| | Result |
| --- | --- |
| First session after Linux went offline (17:43:27 CET) | 19 s |
| `ls`, `cat`, `cd`, `pwd`, `ps` and an unknown command | Correct, about 20 ms each; starting `hello` took 70 ms |
| Ctrl+C while a program used the whole processor | Ended it after 20 ms |
| Two sessions at once, and a third | Both worked; the third got `Too many sessions` |
| A connection closed without `exit` | Its shell ended |
| 182 further sessions with all commands, each followed by a page load | All correct |
| Extra time over a normal reboot | 619 s; 618 were expected |

The last picture in the panel had its clock at 0:10:12. Boot files, partition table and the first 8 MiB of p3 were unchanged.

### All memory on the board (2026-12-22; passed)

Two runs of one minute each. Programs got single pages from all memory that the device tree leaves to the kernel, about 440 MiB, and in the second run stacks that grow on demand. The images have SHA-256 `78eec300f4166b639ccfa661ee73d91b02a814047a631ed98bfedf2da100d637` and `fd9296a36fc1cf98d6968f2e6b3ecf0c162f24cca1e786fe7f8d275df9ac2fa9`. They contain no SD card code. A PC used the shell over telnet.

| | Result |
| --- | --- |
| Sixteen programs at once (run 1) | All ran; three more were refused with `Too many programs are running` |
| A request for 2 GB | Refused at once |
| `demo worker 1 1 50000000`: up to 100 MB at once, filled and checked (run 2) | No wrong byte, 6.6 s |
| `demo worker 1 1 230000000`: 439 MiB at once, almost all there is (run 2) | No wrong byte, 27.9 s |
| Extra time over a normal reboot | 78.3 s and 81.6 s; 78 were expected |

The kernel cleared the memory of one request without letting interrupts happen. During the largest one its clock stood still for about three seconds, so run 2 took longer. This is fixed; see the next section.

A request that fails because the memory is used up was tested only in the emulator. Boot files, partition table and the first 8 MiB of p3 were unchanged after both runs.

### A thousand programs at once on the board (2026-12-22; passed)

Two runs of one minute each with the same image, SHA-256 `a64a1986a0a6632b331c880da9c59524eb83c82ff61ff93e69b71aec0e3a51ba`, without SD card code. The kernel no longer reserves places for a fixed number of programs. A PC started them one by one with `spawn load 1 600` over telnet; most of the time they sleep.

| | Result |
| --- | --- |
| Run 1: 300 programs at once | All started in 6.8 s, together with a request for 230 MB before |
| Run 2: 1,000 programs at once | All started in 23.4 s, always about 23 ms each |
| Memory of 1,000 programs with their stacks and page tables | 55 MiB of 440 MiB |
| `hello` while they exist | 0.09 s, and 0.07 s without them |
| After closing the shell | All ended within 2 s. 1.2 MiB stayed in use, 0.2 MiB of it for larger tables |
| Extra time over a normal reboot | 79.2 s in both runs; 78 were expected |

The web page and the shell answered all the time. Boot files, partition table and the first 8 MiB of p3 were unchanged after both runs.
