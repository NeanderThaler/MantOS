# Immediate next steps

**One MantOS, two required targets.** The goal is a single kernel core, SDK, application source tree and release process for x86-64 PCs and the Raspberry Pi 1 Model B+ (BCM2835, ARMv6). A feature is not finished for MantOS just because it works in QEMU. The Pi is a required target, not a second OS or an optional port.

**Current milestone: shared debugging and the user-mode runtime.** Startup adapters, offline network/filesystem producers, PC unit tests, and the ARM ELF32 parser are integrated. Native ARM firmware, SD logging and two-way UDP passed on the Pi on 2026-12-22.

## Next dispatch — 2026-12-21

**Offline evidence is improving; release remains blocked.** The PC ran SDK `hello` in QEMU; the ARM1176 simulator delivered six events over loopback. A Linux-assisted ARMv6 fixture also exchanged MANT messages on the real B+, but Linux supplied the transport and Python replies. That is not native MantOS USB, firmware boot, or Ethernet evidence.

Start independent offline assignments in parallel. Agents own only their listed files and focused tests. The coordinator reviews interfaces, integrates one change at a time, and verifies the combined images. No agent accesses the Pi, changes boot files, commits, pushes, or reboots.

| Order | Owner and scope | Completion check |
| --- | --- | --- |
| **Implemented offline · ARM MMIO validation** | Added focused register-window tests without creating a mapping or accessing hardware. | **7/7 focused tests passed**; bounds, alignment, overflow, final-register, and no-memory-access behavior are covered. Real mapping and controller setup remain a separate coordinator gate. |
| **Implemented offline · L1–L3 logging foundations** | Added mocked CMD24/PIO writes, FAT32 fault regressions, and bounded MLGR stream/decoder tooling. CMD24 remains a low-level API because partial writes are possible; `SdHost` exposes `WriteUnsupported` through `BlockDevice`. | **55 SD-host, 20 FAT32, 5 logging integration, 2 conformance, 3 pipeline, 5 filesystem, 62 shared Rust, and 13 Python tests passed.** No real-media or native execution claim. |
| **Implemented offline · L4 preparation** | Added phase-aware CMD24 errors with explicit possibly-modified/unknown outcomes, plus synthetic SD DTB validation for compatible/status, `0x7e202000 → 0x20202000` translation, register bounds, and interrupt/clock/pinctrl references. | **6 board and 7 MMIO tests passed; current ARMv6 library metadata compilation passed.** No mapping, pin/clock/power configuration, FAT32 connection, or hardware claim. |
| **Implemented offline · Preallocated log** | Added [preallocated_log.rs](../kernel/arm/rust/src/preallocated_log.rs) with checked geometry, recovery, readback validation, and `NeedsRecovery` latching. Added [mlgr_slot_decode.py](../tools/mlgr_slot_decode.py) for the same 512-byte slot format. LBA 0 is rejected to protect the MBR. The FAT32 integration test preallocates `/MANTOS.LOG`, appends through absolute data LBAs, remounts/reads the file, and decodes extracted bytes. | **13 Rust writer tests, 1 FAT32 integration test, and 24 combined Python tests passed; ARMv6 metadata compilation passed.** No initial real-media file creation, real SD write, or native execution claim. |
| **Passed on the Pi · Native log probe and append** | [native_log_entry.rs](../kernel/arm/rust/src/native_log_entry.rs) builds a read-only probe by default and a separate image that appends one record. [native_log.rs](../kernel/arm/rust/src/native_log.rs) requires the log at the sector Linux recorded, with a Linux-written marker in slot 0. [sdhost.rs](../kernel/arm/rust/src/sdhost.rs) refuses every write outside one permitted sector. The first version (SHA-256 `50c4f0b8…`) selected the wrong GPIO registers and timed out during discovery; do not use it. | **On 2026-12-22 the probe passed on the board, then the write image appended one record that Linux decoded.** This covers Rust entry, the device tree, card discovery and one native SD write. All QEMU scenarios in [check_native_log.py](../kernel/arm/check_native_log.py) pass on copies of the real card layout. |
| **Passed on the Pi · Ethernet trial with an SD log** | The [Ethernet image](../kernel/arm/rust/src/ethernet.rs) can save a record after each stage, with USB, chip and PHY registers. This gives WP02 and WP08 the run-specific evidence they lack. | **14/14 scenarios passed in [check_ethernet_log.py](../kernel/arm/check_ethernet_log.py)**, covering success, each simulated network fault and card failures. **On the Pi the PC received all six events and a verified challenge reply.** An earlier run the same day showed that USB power needs 0.528 seconds, longer than the old limit. |
| **Implemented offline · ARM ELF32 loading** | Added checked segment copying and BSS zero-fill for a caller-supplied load buffer, with two-pass validation and failure atomicity. | **18/18 focused tests passed**; direct ARMv6 metadata compilation also passed. No execution or hardware claim is made. |
| **Implemented offline · ARMv6 SDK boundary** | Added ARM `svc` syscall wrappers, checked syscall-number narrowing, and relaxed the obsolete x86-only SDK guard while preserving x86-64 behavior. | **6/6 boundary tests and 4/4 SDK library tests passed**; full SDK ARMv6 metadata compilation passed. User-mode execution remains unimplemented. |
| **Coordinator gate · Pi storage evidence** | Read-only inspection confirmed p3 is FAT32 `MANTOS`, 1 GiB, starts at sector 13254656, and is currently unmounted. Linux binds `0x20202000` to `sdhost-bcm2835`. | No mount, storage write, reboot, or boot change was made. Real MMIO mapping ownership, pin mux, power/clock setup, cache constraints, and settling still require separate approval. |
| **Later · WP09–WP11** | Memory, scheduling, executable, SDK, and user-mode agents continue the runtime packages below. | Both targets build the same programs; user-mode execution and fault isolation are proven separately. |

## Native diagnostic logging — next work packages

**Goal:** persist native MantOS MLGR diagnostics on the operator-approved p3 FAT32 volume and read them from Linux. Use a root-level 8.3 file such as `/MANTOS.LOG`, preallocated once with 512-byte slots. Each slot contains one complete MLGR record at offset zero followed only by zero padding; unused slots are all zero. Normal appends use the checked CMD24 API, read back the complete slot, and never update FAT/directory metadata. Damaged or uncertain slots are retained and never overwritten. Linux creates the file with [mlgr_log_prepare.py](../tools/mlgr_log_prepare.py), which puts a marker in slot 0. One native append has passed on the Pi.

| Package | Independent scope and ownership | Completion evidence and dependency |
| --- | --- | --- |
| **L1 · SD write transport** | Storage agent: extend [`sdhost.rs`](../kernel/arm/rust/src/sdhost.rs) and [`sdhost` tests](../kernel/arm/rust/tests/sdhost.rs) with a mocked CMD24/PIO write path, bounded polling, data/status validation, and explicit unsupported or failed operations. The low-level API remains separate because CMD24 can be partially applied on error; `BlockDevice` writes stay `WriteUnsupported` under the strict contract. | Mock tests cover sector writes, short/failed transfers, busy completion, retained busy-interrupt configuration, and adapter refusal. No MMIO mapping, card access, FAT32 connection, or hardware claim. |
| **L2 · FAT32 fault contract** | Storage agent: review [`fat32.rs`](../kernel/arm/rust/src/fat32.rs) and its focused tests for partial sector writes, failed directory commits, rollback leaks, and power-loss boundaries. | Fault-injection tests distinguish pre-commit, commit, and post-commit failures. Any remaining atomicity limitation is explicit; real media writes remain blocked. |
| **L3 · MLGR stream and decoder** | Independent agent: add a bounded append-only MLGR stream/recovery contract and a Linux-readable decoder/tool with synthetic tests for valid records, sequence/run metadata, bad CRC, and torn tails. | Records round-trip and malformed/trailing data is reported without allocating or panicking. Coordinate the byte format with the existing shared codec; no Pi access. |
| **L4 · Native integration** | Reads and one write proven on the board. Timeouts use the system timer, writes wait for CMD13 ready, and two LEDs and the time offline report the failed stage. See the [image guide](../kernel/arm/rust/README.md#separate-native-sd-logging-images). | Host suites and `make arm-native-log-check` pass. Repeated and interrupted writes on the real card remain unverified. |
| **L5 · Board trials** | The Pi's card cannot be replaced, so QEMU stands in for disposable media. Done: Linux created the log, the read-only probe passed, and one record was written. | One new record decoded from Linux, with protected Linux/boot-file hashes unchanged. This is not an Ethernet WP08 pass. |

**Integration order:** L1 and L2 can proceed independently, then L3 can be integrated against the reviewed record/stream contract. L4 and L5 remain hardware gates. Only one integration agent edits the [PC entry](../kernel/x64/src/main.rs), [ARM entry](../kernel/arm/rust/src/ethernet.rs), or [build rules](../Makefile) at a time. Physical validation remains a separate coordinator gate; offline success never implies native Pi storage or Ethernet support.

**Passed · WP02 → WP08 (2026-12-22):** the SD log gives a run-specific checkpoint before USB, and native MantOS exchanged UDP with the PC in both directions. This unblocks physical promotion of later packages, which still need WP09–WP11 and a watchdog policy for longer runs.

## Baseline and evidence

Keep these results as regression checks. Do not repeat the initial extraction work.

| Package | Verified on 2026-12-21 |
| --- | --- |
| **WP00 · Build** | The PC raw image was 81,616 bytes, below the 128 KiB loader limit. The ARM Ethernet test image was 30,735 bytes. The independent watchdog and LED reference hashes were unchanged. |
| **WP01 · Shared core** | Both Cargo builds consume [mantos-core](../kernel/shared/README.md), including [frame encoding](../kernel/shared/src/net/frame.rs) and [checksums](../kernel/shared/src/net/checksum.rs). 32 shared tests passed. |
| **WP02 · Observation** | The [trace decoder](../tools/pi_boot_trace.py) reads simulator snapshots. Ordinary RAM has no guaranteed retention across reset. Assembly watchdog recovery is proven on the board; Rust entry is not. |
| **WP03 · Offline harness** | `offline_status=pass`, `release_status=blocked`. A disposable disk with SDK `/bin/hello` printed `Hello from MantOS!`, exited and returned to the prompt. The original disk contained a different `mrustc` sample. |
| **WP04 · ABI** | [58 syscall contracts](syscalls.md) match dispatcher IDs 0–57. The SDK covers all 58, and every program uses it instead of its own traps. Structure layout checks compile for both word sizes. ARM user-mode execution is not implemented. |
| **WP05 · Startup** | The PC validates the linked E1000 rings and buffers against E820. ARM stage 1 checks the early image window against device-tree memory and reservations. |
| **WP06 · Network** | QEMU `GET /` returned HTTP 200 and 695 bytes. The ARM model passed 11 scenarios, including six loopback events and a peer-specific ARP reply on success. 22 ARM Ethernet host tests passed. QEMU UDP and physical Pi Ethernet remain unverified. |
| **WP07 · Files** | Host tests exercised the RAM reader and FAT adapter. The PC integration suites passed 13 FAT and 10 framebuffer tests. No mounted Pi filesystem is implied. |

### Reproduce the offline checks

Use the [ARM build prerequisites](../kernel/arm/rust/README.md) in WSL. From the repository root, replace `DISK` with a **regular disposable image** containing SDK `/bin/hello` and the German keyboard layout:

```sh
make kernel64_image arm-check arm-ethernet-check
cargo test --manifest-path kernel/x64/Cargo.toml --locked --test fat32 --test framebuffer
python3 tools/check_syscall_abi.py
python3 tools/conformance_test.py
DISK='regular-disposable-image.raw'
python3 tools/conformance.py --x86-disk "$DISK" --x86-kernel kernel/x64/kernel64.bin \
  --arm-image kernel/arm/rust/target/ethernet-test/armv6-none-eabi/mantos-ethernet.bin \
  --arm-elf kernel/arm/rust/target/ethernet-test/armv6-none-eabi/release/mantos-ethernet \
  --arm-network kernel/arm/rust/target/ethernet-test/network.bin
```

The harness invokes `kernel/arm/check_ethernet.py` with `--events-json` on a fresh event-export path. A zero exit is an offline-only result; it does not verify QEMU UDP, physical delivery, or the Pi.

Use [architecture](architecture.md) for current implementation details and the [B+ hardware record](raspberry-pi-plan.md) for exact recovery procedures and trial evidence. This page sets the overall order. Existing subsystem plans supply detail, not separate release schedules.

## What stays shared

| Implement once | Keep target-specific |
| --- | --- |
| Boot information, initialization order, diagnostics, timeouts and error reporting | BIOS/loader versus Pi firmware/device tree, initial stack, exception entry and watchdog |
| Memory accounting, allocation policy, process lifecycle, run queues and syscall semantics | Page tables, TLB/cache maintenance, interrupt masking, timer programming, context switch and user transition |
| Filesystem operations, file loading, Ethernet/ARP/IP/TCP/UDP, sockets and terminal queues | ATA or other storage transport, PCI/E1000 versus USB/LAN9514/SMSC95xx, DMA and device interrupts |
| SDK API, application sources, drawing commands, desktop and input events | ELF64 versus ELF32, entry stubs, trap registers, framebuffer and keyboard/mouse hardware |

Build separate native images from the same revision. Keep the existing front ends during migration. Extract one working service at a time into a shared `no_std` Rust library; do not fork the PC kernel, rename the entire tree, or design a universal driver framework up front. Keep the proven watchdog probe independent of the normal kernel.

## Work package dependencies

Arrows show prerequisites, not a serial task list. WP03 here means the existing harness, not its next reporting changes. WP08 and WP11 must **both** pass before the final feature packages start.

```mermaid
flowchart TD
    A["00 Baseline and interfaces"] --> B["01 Codecs"]
    A --> C["02 Early diagnostics"]
    A --> D["03 Conformance tests"]
    A --> E["04 ABI inventory"]
    B & D --> F["05 Common entry"]
    B & D --> G["06 Ethernet devices"]
    D --> H["07 File access"]
    C & F & G --> I["08 Physical proof"]
    U["PC unit tests pass"] & F --> J["09A Memory"]
    F --> S["09B Scheduling"]
    E & H --> K["10A Executables"]
    E --> T["10B SDK"]
    J & S & K & T --> L["11 User-mode integration"]
    I & L --> M["12–15 Services, storage, desktop and tools"]
    M --> N["16 One release decision"]
```

## WP08 — Physical proof (passed)

Required WP02, WP05 and WP06. On 2026-12-22 the SD log identified the run before USB started, and the PC verified all six diagnostic events and a two-way exchange. See the [trial record](raspberry-pi-plan.md#native-ethernet-trial-2026-12-22-passed). It is one run; test an unplugged cable and longer runs before relying on it.

**Hardware rules:** no blind Pi reboot. Use the SD log as evidence; ordinary RAM is not retained. No kexec or default boot changes. MantOS may write only to free slots of its verified log. Each trial requires operator approval, exact image and boot-ID checks, an armed watchdog, one-shot `tryboot`, and recovery by power cycle alone. Verify vendor Linux, services and all seven protected hashes afterwards. No subagent touches the board.

## Wave 3 — The same user programs

WP09 and WP10 can proceed in parallel offline once their individual prerequisites pass. The PC already has [physical allocation](../kernel/x64/src/process/physical.rs) and [anonymous mappings](../kernel/x64/src/process/anonymous.rs) in development. Reuse their behavior and tests, not their x86 page-table format or virtual addresses.

| Package | Requires | Assignment and acceptance test |
| --- | --- | --- |
| **WP09A · Memory** | WP05 and a passing PC unit target | Memory owner defines shared allocation, accounting and teardown rules. CPU agents implement mapping and invalidation. Select a 32-bit ARM user range: the [PC range](../kernel/x64/src/process/range.rs) starts at `1 << 39` and cannot fit. Test zero-fill, exhaustion, rollback and reuse. |
| **WP09B · Scheduling** | WP05 | **The rules are shared since 2026-12-22** and run on the PC: [threads](../kernel/shared/src/sched.rs), [processes](../kernel/shared/src/process.rs) and [terminals](../kernel/shared/src/terminal.rs). ARM now has [context switching, timer interrupts and saved registers](../kernel/arm/rust/README.md#kernel-self-test-threads-and-programs): two threads preempt each other, block, wake, end and are replaced. **[Passed on the board](raspberry-pi-plan.md#kernel-self-test-2026-12-22-passed) on 2026-12-22.** Do not assume native 64-bit atomics on ARMv6. |
| **WP10A · Executables** | WP04, WP07 | Loader agent adds ARM ELF32 validation alongside ELF64. Reject the wrong machine, invalid entry points and overflowing segments before loading. |
| **WP10B · SDK** | WP04 | SDK agent isolates startup and trap assembly. Cross-build `hello` and `msh` from common sources. Preserve the fixed-width [ABI structures](../programs/sdk/src/abi.rs); adapt pointers and signed returns at the target boundary. |
| **WP11 · User mode** | WP09A/B and WP10A/B | **Started on 2026-12-22:** `hello`, `parent` and `worker` run on ARM from the same sources, in QEMU and [on the board](raspberry-pi-plan.md#kernel-self-test-2026-12-22-passed), and a fault ends only one of them. `msh`, `ls` and `cat` are open. Integration agent connects shared syscall behavior to `int 0x80` and `svc`. Run `hello`, `msh`, `ls`, `cat`, spawn/wait and invalid-pointer tests. Confirm that a fault in one process does not terminate another. |

**Memory acceptance test:** exercise `SYS_MEMORY_MAP` (49) and `SYS_MEMORY_UNMAP` (50) through the SDK, not just kernel helpers. Use the [Memory Lab worker](programs/demo.md) with `/bin/demo worker 1 100 262144` on disposable test images. Require exit status zero, verify private data across yields, and check accounting after exit. Separately test invalid lengths, misalignment, double unmap and failed allocation without leaked pages.

On the Pi, promote the runtime only after WP08 and a reviewed watchdog policy for longer runs. A shell running inside Linux or a host test is not user-mode MantOS evidence.

## Wave 4 — Full system support

After WP08 and WP11, assign these packages in parallel. Freeze common APIs before splitting ownership. WP15 can test generated code in memory immediately, but its end-to-end compiler test needs the writable RAM filesystem from WP13.

| Package | Owner and scope | Required proof on both targets |
| --- | --- | --- |
| **WP12 · Networking and services** | Network agent ports shared socket state and timers; service agent owns [webserver](programs/webserver.md) and [telnetd](programs/telnetd.md). | UDP request/reply, TCP connect/transfer/close, concurrent services and recovery after link loss. |
| **WP13 · Storage** | Storage agent adds writable RAM storage first, then a reviewed persistent backend on separate disposable media. | Create, edit, reread, handle full media and verify persistence across restart. RAM-only success does not close the persistence requirement. If no safe media exists, record a blocker. |
| **WP14 · Desktop and input** | Display and input agents own native devices. Desktop agent keeps one [window manager](window-manager-plan.md) and terminal implementation. | Run the same desktop, open two shells, route keyboard and pointer events, draw, close and relaunch. Use reported display geometry, not a hard-coded PC mode. |
| **WP15 · Remaining tools and modules** | Toolchain and module agents own [mrustc](programs/mrustc.md) code generation and native module loading respectively. | Compile and run a native sample, load and unload a matching module, reject the wrong architecture and verify busy-driver handling. |

## Proposed follow-up — runtime module updates

The [runtime module update plan](runtime-module-updates.md) is scheduled after stable native Raspberry Pi Ethernet (WP08), with the user-mode runtime prerequisites from WP09–WP11. It covers AI-requested rollback, automatic kernel-manager recovery after module crashes, and fallback replacement that takes effect only after restart. It is a follow-up plan, not a prerequisite for the Ethernet work above.

The [native compiler and linker plan](toolchain-plan.md) is a deferred long-term item. PCC and a native linker are candidates for a later in-OS toolchain; host Rust cross-compilation remains the near-term path, and a full native `rustc` port is a separate, larger milestone.

## Release decision

**WP16 — Coordinator, after WP12–WP15.** Publish one support matrix for a single revision. For each capability record the test, expected outcome, PC result, Pi result and evidence link. Distinguish host tests, emulation and physical runs. Keep failed, untested and blocked rows visible.

Full support requires both native builds, all 58 syscall contracts (0–57) exercised on both targets, the shared application and service checks above, repeated clean starts and verified recovery. Use x86-64 QEMU for the PC baseline and a real B+ for board-specific claims. A missing driver, stubbed syscall or unverified hardware dependency leaves that milestone open for MantOS as a whole.

For every handoff, report owned files, tests run, evidence and blockers. Agents do not edit each other's files, commit, push or deploy. The coordinator integrates one change at a time and reruns both target checks before accepting it. Existing [kernel](plan.md), [process](process.md), [executable](executables.md), [network](network.md) and [graphics](graphics.md) plans remain the detailed references.
