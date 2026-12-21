# Immediate next steps

**One MantOS, two required targets.** The goal is a single kernel core, SDK, application source tree and release process for x86-64 PCs and the Raspberry Pi 1 Model B+ (BCM2835, ARMv6). A feature is not finished for MantOS just because it works in QEMU. The Pi is a required target, not a second OS or an optional port.

**Next milestone: finish shared startup.** Both images already use the same memory checkpoint and packet codecs. They do not yet run the same initialization sequence. Move the sequence into the shared core, verify it on both offline targets, then prove it on the physical Pi when independent diagnostics are available.

## Next dispatch — 2026-12-21

**Offline conformance passed. Release remains blocked.** The PC ran SDK `hello` in QEMU; the ARM1176 simulator delivered six events over loopback. On 2026-12-21 a Linux-assisted ARMv6 fixture on the real B+ exchanged six MANT messages and a random `MWCH0001`/`MWACK001` challenge with the PC. Linux supplied the transport and Python replies; this does not prove native MantOS USB, firmware boot or Ethernet. QEMU HTTP and that fixture are not native Pi evidence.

Start these assignments in parallel. Nemochonk agents own implementation and focused tests. The coordinator reviews interfaces, integrates one change at a time and verifies the combined images. Keep the active memory work with its existing owner.

| Order | Owner and scope | Completion check |
| --- | --- | --- |
| **Now · PC test blocker** | Memory owner: resolve the `super::MAX_PROCESSES` lookup in `usage_ignores_invalid_slots` in [anonymous.rs](../kernel64/src/process/anonymous.rs). The constant belongs to the [process module](../kernel64/src/process/mod.rs). | From the repository root, run `cargo test --manifest-path kernel64/Cargo.toml --locked --bin mantos64`. The test must run, not be disabled. Until then, report the full unit target separately from passing release and integration tests. |
| **Now · WP05** | Core agent: extend the [shared checkpoint](../shared/src/boot.rs) into one initialization sequence. Keep E820, the device tree, interrupt setup and watchdog arming in platform adapters. | Both images report the same ordered stages. Missing RAM, arithmetic overflow or a reservation overlapping DMA stops initialization before the first device transfer. |
| **Now · WP06** | Network agent: connect the [six-event profile](../shared/src/net/diagnostics.rs) to an opt-in QEMU test using E1000. Reuse the ARM sender contract with platform labels and explicit peer configuration. | Capture sequences 0–5 for a fresh run and verify a reply from the configured peer. Reject stale runs and timeouts. Normal PC boots must not emit test traffic. |
| **Now · WP07** | Filesystem agent: exercise the [read-only RAM image](../shared/src/files.rs) from both targets, not just host tests. Keep [FAT32](../kernel64/src/fs/fat32.rs) as the PC backend. | Compare directory names, file bytes and errors for missing paths and short buffers. Keep FAT32 write regressions passing. No Pi SD access. |
| **Now · WP03** | Test agent: extend [conformance reporting](../tools/conformance.py) with independent results for startup, SDK Hello, UDP and file access. Use fixtures while the producers are being implemented. | A missing, skipped or timed-out check never passes. Record image hashes and distinguish QEMU, ARM simulation and physical evidence. |
| **If capacity permits · WP10B** | SDK agent: start the trap and entry work below using the WP04 inventory. Leave the memory owner's wrappers intact. | Produce both native builds of the same SDK sample. Compilation is not a user-mode execution result. |

**Integration order:** agree on stage names and evidence formats first. Integrate WP05, then WP06 and WP07 independently, then run WP03 against the combined images. Only one integration agent edits the [PC entry](../kernel64/src/main.rs), [ARM entry](../kernelarm/rust/src/ethernet.rs) or [build rules](../Makefile) at a time. With two agents, prioritize WP05 and WP06 while the memory owner handles the test blocker.

**Blocked · WP02 → WP08:** two physical MantOS Ethernet trials delivered zero matching MantOS packets. The later Linux-assisted run 1538106117 is not a third native trial. There is still no independently verified way to capture a run-specific pre-USB checkpoint on this board. Do not schedule another reboot. WP02 and WP08 block physical promotion, not offline work on WP09–WP11.

## Baseline and evidence

Keep these results as regression checks. Do not repeat the initial extraction work.

| Package | Verified on 2026-12-21 |
| --- | --- |
| **WP00 · Build** | The PC raw image was 81,616 bytes, below the 128 KiB loader limit. The ARM Ethernet test image was 30,735 bytes. The independent watchdog and LED reference hashes were unchanged. |
| **WP01 · Shared core** | Both Cargo builds consume [mantos-core](../shared/README.md), including [frame encoding](../shared/src/net/frame.rs) and [checksums](../shared/src/net/checksum.rs). 32 shared tests passed. |
| **WP02 · Observation** | The [trace decoder](../tools/pi_boot_trace.py) reads simulator snapshots. Ordinary RAM has no guaranteed retention across reset. Assembly watchdog recovery is proven on the board; Rust entry is not. |
| **WP03 · Offline harness** | `offline_status=pass`, `release_status=blocked`. A disposable disk with SDK `/bin/hello` printed `Hello from MantOS!`, exited and returned to the prompt. The original disk contained a different `mrustc` sample. |
| **WP04 · ABI** | [51 syscall contracts](syscalls.md) match dispatcher IDs 0–50. The SDK covers 46; calls 7–11 are direct application calls. Structure layout checks compile for both word sizes. ARM user-mode execution is not implemented. |
| **WP05 · Startup** | The PC validates the linked E1000 rings and buffers against E820. ARM stage 1 checks the early image window against device-tree memory and reservations. |
| **WP06 · Network** | QEMU `GET /` returned HTTP 200 and 695 bytes. The ARM model passed 11 scenarios, including six loopback events and a peer-specific ARP reply on success. 22 ARM Ethernet host tests passed. QEMU UDP and physical Pi Ethernet remain unverified. |
| **WP07 · Files** | Host tests exercised the RAM reader and FAT adapter. The PC integration suites passed 13 FAT and 10 framebuffer tests. No mounted Pi filesystem is implied. |

### Reproduce the offline checks

Use the [ARM build prerequisites](../kernelarm/rust/README.md) in WSL. From the repository root, replace `DISK` with a **regular disposable image** containing SDK `/bin/hello` and the German keyboard layout:

```sh
make kernel64_image arm-check arm-ethernet-check
cargo test --manifest-path kernel64/Cargo.toml --locked --test fat32 --test framebuffer
python3 tools/check_syscall_abi.py
python3 tools/conformance_test.py
DISK='regular-disposable-image.raw'
python3 tools/conformance.py --x86-disk "$DISK" --x86-kernel kernel64/kernel64.bin \
  --arm-image kernelarm/rust/target/ethernet-test/armv6-none-eabi/mantos-ethernet.bin \
  --arm-elf kernelarm/rust/target/ethernet-test/armv6-none-eabi/release/mantos-ethernet \
  --arm-network kernelarm/rust/target/ethernet-test/network.bin
```

The harness invokes `kernelarm/check_ethernet.py` with `--events-json` on a fresh event-export path. A zero exit is an offline-only result; it does not verify QEMU UDP, physical delivery, or the Pi.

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

## WP08 — Physical proof (blocked)

Requires WP02, WP05 and WP06. The coordinator must first establish an independent capture method that identifies the approved run before USB starts. Then verify all six diagnostic events and a two-way exchange on the real B+. Keep the QEMU result separate. A return to Linux proves recovery, not delivery.

**Hardware stop rule:** no third blind Pi reboot. If WP02 cannot identify a safe observation path, stop hardware work and state what is needed. Ordinary RAM is not a retained log. No kexec, default boot changes, MantOS writes to the boot card, or reuse of the unidentified third partition. Each trial requires separate approval, exact image and boot-ID checks, an armed watchdog, one-shot `tryboot`, and recovery by power cycle alone. Verify vendor Linux, services and all seven protected hashes afterwards. No subagent touches the board.

## Wave 3 — The same user programs

WP09 and WP10 can proceed in parallel offline once their individual prerequisites pass. The PC already has [physical allocation](../kernel64/src/process/physical.rs) and [anonymous mappings](../kernel64/src/process/anonymous.rs) in development. Reuse their behavior and tests, not their x86 page-table format or virtual addresses.

| Package | Requires | Assignment and acceptance test |
| --- | --- | --- |
| **WP09A · Memory** | WP05 and a passing PC unit target | Memory owner defines shared allocation, accounting and teardown rules. CPU agents implement mapping and invalidation. Select a 32-bit ARM user range: the [PC range](../kernel64/src/process/range.rs) starts at `1 << 39` and cannot fit. Test zero-fill, exhaustion, rollback and reuse. |
| **WP09B · Scheduling** | WP05 | Scheduler agent separates [run queues and process states](../kernel64/src/sched/mod.rs) from context switching, timer interrupts and saved registers. Preempt two tasks, block and wake one, then reclaim both slots. Do not assume native 64-bit atomics on ARMv6. |
| **WP10A · Executables** | WP04, WP07 | Loader agent adds ARM ELF32 validation alongside ELF64. Reject the wrong machine, invalid entry points and overflowing segments before loading. |
| **WP10B · SDK** | WP04 | SDK agent isolates startup and trap assembly. Cross-build `hello` and `msh` from common sources. Preserve the fixed-width [ABI structures](../programs/sdk/src/abi.rs); adapt pointers and signed returns at the target boundary. |
| **WP11 · User mode** | WP09A/B and WP10A/B | Integration agent connects shared syscall behavior to `int 0x80` and `svc`. Run `hello`, `msh`, `ls`, `cat`, spawn/wait and invalid-pointer tests. Confirm that a fault in one process does not terminate another. |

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

Full support requires both native builds, all 51 syscall contracts (0–50) exercised on both targets, the shared application and service checks above, repeated clean starts and verified recovery. Use x86-64 QEMU for the PC baseline and a real B+ for board-specific claims. A missing driver, stubbed syscall or unverified hardware dependency leaves that milestone open for MantOS as a whole.

For every handoff, report owned files, tests run, evidence and blockers. Agents do not edit each other's files, commit, push or deploy. The coordinator integrates one change at a time and reruns both target checks before accepting it. Existing [kernel](plan.md), [process](process.md), [executable](executables.md), [network](network.md) and [graphics](graphics.md) plans remain the detailed references.
