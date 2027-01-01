# Runtime kernel-module updates and rollback

**Status:** the module manager and PC kernel-set trials work. AI-requested updates, the journal and signatures are not implemented.

## Purpose and schedule

This plan describes runtime updates to MantOS kernel modules, AI-requested rollback, automatic recovery after a module crash, and restart-gated fallback replacement.

The prerequisites are met: Ethernet works on the Raspberry Pi, and both machines run the same programs in private memory. The work starts once the kernels no longer limit the number of programs, because every module needs a process.

## Where modules run

**A module is a separate program by default.** If it crashes, the kernel ends it, frees everything it had and starts its fallback. The rest of the system goes on.

**A module moves into the kernel only if measurements show that it is too slow outside.** Drawing on the screen is the first candidate to measure.

| | Separate program | Inside the kernel |
| --- | --- | --- |
| A crash | ends the module; its fallback starts | stops the system |
| Load, unload, replace | while MantOS runs | with a new kernel and a restart |
| Fallback | its version in `/MantOS/kernel/fallback`, in memory since boot | the kernel in `/MantOS/kernel/fallback`, started at boot |
| Speed | each request passes between programs | a function call |

- **Same interface in both places.** The logic of a module is a library without system calls or hardware access of its own. A thin layer connects it either to messages or directly to the kernel. The shared [network stack](../kernel/shared/src/net/stack.rs) already has this shape. A module can so move without a rewrite.
- **Never a module:** scheduler, memory, processes, messages, the module manager, and the timer and watchdog that detect a hanging module.
- **Program format:** modules are ordinary ELF programs with additional rights, built from one source for each machine.
- **Fallbacks are in memory from boot on.** A crashed disk driver cannot be loaded again from its own disk.
- **Devices that write to memory by themselves** (DMA), such as USB and network adapters, can damage the kernel even from a separate program. The Pi has no hardware against that, and the PC would need its IOMMU. For these the kernel checks and sets the memory addresses itself, and they become modules last.

## Files on the disk

```text
/MantOS/kernel
    /current     kernel and modules that normally run
    /fallback    the last set that is known to work
    /next        a new set that has not started successfully yet; usually absent
```

- Each folder is a **complete set**: one kernel, its modules, and a list with version, size and checksum of each file. A module from one set never runs with the kernel of another one by accident, because the list names the version of the interface.
- **Boot:** the PC loader reads and verifies the kernel of the role selected by `boot.st8`. Loading all modules of both sets is future module work; it is not part of this boot step.
- **A single module crashes:** its version from `fallback` starts. The files on the disk stay as they are.
- **The kernel crashes or hangs at the start:** the next boot uses `fallback`.
- **Update:** a new set goes to `next` and is checked. The next restart tries it once. If it reports success, `current` becomes `fallback` and `next` becomes `current`. If not, `next` is ignored and `current` starts again. Nothing ever writes to the files of the running set.
- The slot roles change in one checksummed sector: `/MantOS/kernel/boot.st8`. Folder contents are copied to a free slot before the role record changes; folders are not renamed.

| | PC | Raspberry Pi |
| --- | --- | --- |
| Who loads the set | the 32-bit pre-kernel reads and validates the kernel and `set.yml` in the first FAT32 partition | the firmware, from the first partition; it can take the kernel from a folder and load one more file with the modules |
| Trying a set once | a note on the disk, written before the start and removed after success | the one-time boot of the firmware (`tryboot`) |
| A hanging kernel | the TCO watchdog resets a supported PC after arming; without one, a person restarts the PC | the watchdog resets the board |

On the PC the pre-kernel checks the file size and SHA-256 before entering long mode. A bad or missing `current` selects `fallback`; if both are bad, a valid legacy image in the old fixed slot is tried. The old 512 KiB file limit is gone. The pre-kernel allows up to 40 MiB at `0x100000`, with an E820 usability check; its boot stack is reserved at `0x02FE0000..0x03000000`. The 64-bit kernel reports the selected set on the serial port. On the only SD card of the test board, Linux stays the normal system, and nothing is written there without the owner's consent.

## Goals

- An AI update agent can submit a candidate module and request activation or rollback at runtime.
- The kernel module manager automatically rolls back a candidate after a crash, CPU fault, initialization failure, or watchdog timeout.
- Rollback requested by the AI agent and rollback triggered by the kernel manager use the same kernel-controlled recovery path.
- The current fallback remains the rollback target throughout a runtime update.
- A replacement fallback may be staged while MantOS is running, but it becomes the active fallback only after a restart.
- AI-generated modules run outside ring 0 and access kernel services through checked interfaces.

## Non-goals and recovery limits

- AI-generated code must not run as trusted ring-0 kernel code.
- The active module image must never be rewritten in place.
- The AI agent cannot modify the fallback image, the kernel module manager, or the boot recovery policy.
- User-space isolation contains module faults; it does not guarantee recovery from a kernel panic, a malicious kernel syscall implementation, unsafe DMA, or hardware failure.
- The initial design updates one module at a time. A multi-module update must be treated as one transaction or rejected; partial multi-module activation is not allowed.

## Current starting point

Modules are ordinary programs in private address spaces. The existing process, address-space, user-transition, and syscall work in [Processes and multithreading](process.md) and [Syscalls](syscalls.md) provides the foundations for starting, isolating, and replacing them.

The phase-2 manager supervises ordinary programs in private address spaces and retains fallback images in kernel-owned pages, not direct code pointers into module memory. AI-requested updates, journals and signatures remain separate later phases.

## Control model

| Actor | Allowed operations | Explicit restrictions |
| --- | --- | --- |
| AI update agent | Submit a candidate, request candidate activation, request rollback of a specific module generation | Cannot stage or promote a fallback, modify kernel state directly, or disable automatic recovery |
| Kernel module manager | Validate artifacts, own module processes and service endpoints, activate candidates, perform automatic rollback, record audit events | Cannot trust an AI request without validating its module ID, generation, and permission |
| Boot/recovery manager | Validate the update journal, promote a staged fallback after restart, select recovery when necessary | Cannot promote an incomplete or invalid transaction |
| Privileged fallback administrator | Stage a replacement fallback through a separate administrative interface | Fallback staging permission is separate from AI rollback permission |

Every rollback request contains a module ID, expected active generation, request ID, and reason. The kernel manager rejects stale requests when the expected generation no longer matches. Requests and automatic rollbacks are audited.

## Generation model

Module images are immutable artifacts identified by a generation ID and a cryptographic hash. Paths and memory slots are implementation details, not identities.

| Record | Meaning | May change during runtime? |
| --- | --- | --- |
| Active generation | The generation currently providing the service | Yes, only through a validated activation transaction |
| Candidate generation | An isolated generation being tested or activated | Yes; it can be rejected, activated, or terminated |
| Fallback generation | The fixed rollback target for automatic and requested recovery | **No** |
| Pending fallback generation | A staged replacement fallback | Yes, but it is not active until boot promotion |
| Failed generation | A terminated candidate that must not be reused automatically | No; it remains quarantined |

A successful candidate activation does **not** promote the previous active generation to fallback. This is intentional: changing the fallback requires a restart. The previous active generation may be retired after a grace period, while the fallback generation remains unchanged.

## Update transaction

```mermaid
flowchart LR
    Agent[AI update agent] -->|Submit candidate| Manager[Kernel module manager]
    Agent -->|Request rollback| Manager
    Manager -->|Isolated user process| Candidate[Candidate generation]
    Candidate -->|Health checks pass| Active[Active generation]
    Candidate -->|Fault, init failure, or timeout| Manager
    Manager -->|Automatic rollback| Fallback[Current fallback generation]
    Admin[Privileged fallback staging] -->|Pending image| Pending[Pending fallback]
    Pending -->|Restart| Boot[Boot/recovery manager]
    Boot -->|Promote validated fallback| Fallback
```

### Candidate activation

1. **Authenticate and validate.** Verify candidate provenance, format, architecture, ABI version, sizes, offsets, relocations, dependencies, and requested capabilities. A hash alone is insufficient if the agent controls both the artifact and the expected hash; use a signature or a trusted build service.
2. **Stage the transaction.** Write a journal record containing the transaction ID and the active, candidate, and fallback generation IDs and hashes. Record the current fallback before any activation.
3. **Load in isolation.** Start the candidate as a user-space module process with a private address space. Do not copy it over the active image.
4. **Initialize and test.** Run initialization, focused tests, and health checks while the candidate is not yet providing the production service.
5. **Activate atomically.** Quiesce users of the old service, switch the kernel service broker to the candidate endpoint, and commit the journal. The kernel registry must not retain direct code pointers into either generation.
6. **Monitor.** Use initialization results, heartbeats, watchdog deadlines, and health checks. A candidate is not considered healthy merely because its entry point returned.
7. **Finish or recover.** On success, mark the candidate active and retire the old generation after a grace period. On failure, execute the rollback procedure below. The fallback record is not changed by either outcome.

If validation or initialization fails before activation, the old active generation remains in service and the candidate is discarded. If failure occurs after activation, the kernel manager rolls back to the recorded fallback.

### Requested and automatic rollback

The AI agent may request rollback, but the kernel manager executes it. The request is validated against the expected generation and the agent's rollback capability. The kernel manager then:

1. Stops new requests to the active generation and quiesces existing users where possible.
2. Terminates the failed or requested generation and withdraws its service endpoints and queued events.
3. Loads the recorded fallback generation in a fresh isolated process.
4. Verifies fallback initialization and health.
5. Records the rollback result and reason.

A module page fault, invalid instruction, initialization error, or watchdog timeout invokes this same kernel-controlled procedure automatically. The AI agent is not required to detect the crash or issue a request.

If the fallback cannot initialize or become healthy, the manager enters recovery mode. It must not loop indefinitely between failed generations.

## Fallback staging and restart

Fallback replacement is a separate privileged operation. It writes a validated pending image and a journal record; it does not modify the active fallback generation.

At the next restart, the boot/recovery manager:

1. Validates the journal and pending image.
2. Promotes the pending image to the fallback generation only after the complete transaction is valid.
3. Starts the recorded active generation when it is valid, or starts the fallback when recovery is required.
4. Leaves the previous fallback unchanged if the pending image or journal is invalid.

The storage backend must provide atomic commit/rename semantics or an equivalent journaled transaction. The current FAT32 write support is not assumed to provide atomic rename. If persistent storage is not available, the initial implementation is explicitly runtime-only and does not claim reboot-safe recovery.

## Isolation and service interfaces

User-space modules require all of the following:

- Private address spaces with supervisor-only kernel mappings.
- No direct port I/O, raw memory mapping, or ring-0 callback registration.
- Versioned syscall or message-queue interfaces with checked buffers, capabilities, quotas, and timeouts.
- Kernel-owned driver endpoints and interrupt brokers; no function pointers into module memory.
- CPU-fault isolation, watchdog supervision, resource limits, and cleanup on termination.
- Validated DMA mappings and, where available, an IOMMU for devices that can access memory.

The AI agent itself should run as an untrusted user-space service. Its rollback permission is powerful and must be audited and rate-limited, but it does not grant direct access to kernel memory or the fallback record.

## Implementation phases

Updates that an AI agent requests, signatures and the journal come last. Until then a person or a program on the machine starts, stops and replaces modules, and nothing about modules survives a restart.

### Phase 1 — Messages and shared memory

See the [service and shared-memory guide](messages.md) for the current interface, errors and limits.

- Programs send requests to a named service and wait for the answer. The kernel tells a service who is asking.
- Two programs can share pages, so that frames, pictures and file contents need no copy through the kernel.
- When either side ends, the other one gets an error instead of waiting forever.

**Exit criterion:** tests on both machines, and measured times for a request and for moving 1 MB, on QEMU and on the board.

### Phase 2 — Module manager and fallback

Implemented in `kernel/shared/src/modules.rs`: fixed module records, boot-cached fallback pages, deadline polling in the permanent PC and ARM kernel loops, interrupt-on scheduler holds, service handoff in the message registry, and the `module` shell command. The manager uses no dedicated kernel thread. See [the module guide](modules.md) for the current interface.

- Start, stop and replace a module; list modules with their state and version.
- Detect crashes, failed starts and hanging modules. Then start its version from `/MantOS/kernel/fallback`, which is in memory.
- After repeated failures the module stays off, so that nothing restarts forever.
- A replacement gets the service only after it has started successfully.
- Remove the old module format, its loader and the driver registry.

**Exit criterion:** a test module that crashes, hangs or fails to start is replaced by its fallback, while other programs keep running, on both machines.

### Phase 3 — The network as first real module

- The network stack runs as a module; the adapter stays in the kernel and passes frames through shared memory.
- Compare speed and processor use with today. Decide by the numbers where it stays.

**Exit criterion:** web server, `telnetd` and UDP work as before. After a forced crash the network comes back by itself, and new connections work.

### Phase 4 — Access to devices, then display, keyboard and FAT32

- A module can get the registers and interrupts of one device, and nothing else.
- Move the display, keyboard and FAT32, one at a time, each with a fallback and a measurement.

**Exit criterion:** each one can be replaced while MantOS runs. A crash of FAT32 never damages the disk; its writes already keep the old data until they are complete.

### Phase 5 — USB and network adapters

- The kernel owns the memory that these devices write to, and checks every address.

**Exit criterion:** a crash of the driver ends in a restarted device, with the same checks on the board as before.

### Phase 6 — A fallback for the kernel itself

Implemented for PC ATA/IDE disks; modules still come from the running image set.

- `/MantOS/kernel/boot.st8` is a preallocated 512-byte record with magic, sequence, three slot IDs, state and checksum. Slots are `current`, `fallback`, `next`, and `a`–`d`; old disks without the record keep working.
- Installation writes `next/kernel.sys` and `next/set.yml` with SHA-256, copies them to a free slot, flushes, then writes `staged`. The active and fallback slots are never overwritten. Power loss before the record commit leaves the old bootable set.
- The pre-kernel writes `running` before loading and trying a staged candidate once. A confirmed candidate becomes active, the old active becomes fallback, and the old fallback becomes the free slot. A failed candidate is marked rolled back; the next boot starts the old active set and reports it on screen and serial/log.
- The new kernel confirms itself after five seconds if it can read its own files and a program runs and ends correctly; then the record changes. A panic or fault before that shows its message for two seconds and restarts the PC; the record still says that the trial runs, so the old kernel starts. If that one is damaged too, `fallback` starts.
- A hanging candidate needs a manual reset if the PC has no supported TCO watchdog or the hang happens before `watch()` arms it. After that reset the rolled-back active set starts without help. On a supported PC, the watchdog covers a hang after arming; see [the kernel guide](kernel.md#watchdog).
- A start through the BIOS (USB, SATA) works from a copy in memory. It uses the kernel that the record names, ignores `next` with a message, and `kernel install` refuses. A reload keeps the RAM disk's files until reset, but no update state survives that reset; the next start uses the BIOS-provided image again. `kernel status` and `kernel install FILE` are in msh; install uses PC syscall 95.

### Persistent update of a PC BIOS USB boot volume

Use a numbered, writable FAT32 USB mount (`ls /usb`), not `/usb` by itself or the RAM disk. In `msh`, put the raw x86-64 `kernel64.bin` at a path on the RAM boot filesystem (for example `/new.bin`). Obtain the exact byte count and SHA-256 from a trusted source. These values verify integrity, not publisher identity. Use the same values in both commands:

```text
kernel usb-stage /usb/port11_1 /new.bin BYTES SHA256
kernel usb-publish /usb/port11_1 BYTES SHA256
```

The example mount is not a default. MantOS checks the physical mount against the BIOS boot snapshot: partition range, FAT32 boot sector including its volume ID, original selector and complete previous kernel. It rejects simultaneously visible clones with matching geometry and boot sectors. These are media identifiers, not cryptographic proof of a stick's identity; do not hot-swap the boot stick or attach an indistinguishable replacement. The command refuses unstable or invalid boot selectors, kernels started by reload, and a boot that fell back from its recorded active set. An absent selector is supported if `current` was booted and verifies.

The existing BIOS handoff records RAM and partition geometry, not a fingerprint of the original volume or selector. `kernel reload` preserves that handoff and the **writable** RAM filesystem. On a cold boot the updater captures the identity before programs can change it; a reload from an older kernel has no such saved record. Re-reading the snapshot and matching it to USB after reload would only prove that the two copies agree now. A SHA-256 supplied to `kernel reload` checks the incoming executable, not the snapshot. Staging therefore stays disabled after reload, even if the snapshot appears unchanged. An updater that supports reload would need a protected identity record made at the original boot by a trusted producer, before the snapshot became writable. It cannot reconstruct that record retrospectively.

Staging writes only to the recorded unused candidate slot (`a`–`d`) and saves `/MantOS/kernel/boot.prev` before writing the candidate. The saved file is the previous 512-byte selector, or an equivalent selector for the default `current`/`fallback` choice if `boot.st8` was absent. An existing recovery copy is never overwritten. Before publishing, copy `boot.prev` **from the physical partition** to a separate machine or disk and verify the copy matches. Keep that copy until the new kernel is known good. Publishing rechecks the saved selector, previous set, manifest, full candidate length and SHA-256 before updating `boot.st8`. Then cold-boot the PC. The MBR, bootloader, previous sets and programs are not replaced. Allocation cannot extend the used FAT32 prefix beyond the current BIOS-proven RAM-copy range. Running out of space within that range is a refusal, even if the partition has more space elsewhere.

**Offline rollback:** Power off. On another machine, identify and mount the same boot FAT32 partition, not a sibling. Copy the verified 512-byte `boot.prev` (preferably your off-device copy) over `/MantOS/kernel/boot.st8`, creating it if absent. Read back all 512 bytes, compare them with the saved file, flush and safely eject before booting again. Do this for a checksum-valid candidate that hangs, a missing or corrupt selector, or an uncertain publication. The untouched `current` set is also the loader's default when `boot.st8` is absent or invalid; it may be older than the saved selector's active slot. If no recovery copy survives, an offline backup of the partition is needed to restore lost files. Do not copy the raw x86-64 image over root `/KERNEL.SYS`: that file is the pre-kernel.

If staging stops before publication, the old selector is still in use. A partial or already occupied candidate slot is not overwritten. To retry, first verify offline which slot is inactive and not the fallback, and archive and remove only the aborted candidate files from that slot. Archive and remove the on-volume `boot.prev` between separate, accepted updates if it differs from the next expected recovery selector. Do not remove old sets or recovery files just because a write returned an error. No watchdog rollback or FAT32 atomicity is promised. Sector tearing, a device that loses flushed data, and shared filesystem damage can still require restoring an offline partition backup.

#### Preparing a boot volume that has no updater yet

First create a verified sector backup on a different physical disk. For a boot partition at LBA 2048, back up LBAs 0–2047 (MBR, partition table, legacy recovery area and stage-1 continuation) and **every sector of the boot partition**. A raw volume image does not include the first range. Record sector size, partition start and count, disk capacity, selector presence, and SHA-256 of each range. Re-read the source and the backup independently and compare both byte counts and hashes; keep the backup offline and private. In addition, retain individually verified copies of the boot files, old manifest and kernel, and any shell file to be replaced. A selector that was absent is restored by deleting the bootstrap selector, not by copying the updater's `boot.prev`: that file describes the updater's own cold boot. Restore the old shell separately if it was replaced. Never restore the boot range into a sibling partition. A read-only whole-sibling hash before and after is a separate check that its bytes were not touched.

On a disposable copy, measure the first FAT's highest allocated cluster, not the filesystem's used-byte total. The BIOS copies the whole prefix through that cluster, including reserved sectors, both FATs and any holes. The installer allocates only inside the prefix proved safe at boot. A full prefix needs free clusters below a retained high-water allocation; reserving clusters and then freeing them will not work if no allocated cluster remains beyond the hole. Measure after creating the matching shell, the bootstrap set and its selector, and after staging an exact-sized candidate. Windows allocation can differ from the emulator's image tools; an emulated measurement is not proof of a physical volume's resulting high-water mark.

`tools/qemu/pc_usb_bootstrap_qemu_test.py` exercises one concrete layout: stable selector with active `a`, fallback `current`, and candidate `b`. It measures the BIOS prefix and the staging space consumed by a synthetic 439,872-byte candidate, including its directory, manifest and recovery selector. The test does not publish or execute that candidate.

To establish the physical PC's limit without editing the boot media, obtain the raw BIOS E820 map from an existing read-only diagnostic or console capture on that PC. Use the loader's exact usable-entry rules and range check, not installed RAM or OS free memory. The copy limit is the lesser of 1 GiB and half the usable E820 total. The snapshot must also fit one fully usable interval below 4 GiB, with no reserved overlap: the loader tries starting at 41 MiB and steps to 48 MiB when the size crosses its reserved stack. Prove room for the measured prefix **and** enough RAM filesystem headroom for the candidate source and FAT allocation, by evaluating the loader's actual headroom loop. If the original E820 map or a conservative physical allocation bound cannot be verified, stop before modifying the physical boot volume.
- Host tests simulate power loss after every state-record sector write. QEMU covers good, crashing, and damaged installed candidates, also with a damaged current kernel, followed by a working boot. The hanging installed candidate on the default PC machine requires a reset; a separate q35 test covers a reloaded kernel which halts with interrupts off. `tools/kernel_set.py install`, which `make` uses, writes `current` and resets the record; the kernel that started last becomes `fallback`.

### Phase 7 — Updates requested by an AI agent

- Generations, journal, signatures, rights and audit records as described above.
- Replace a fallback only with a restart.

**Exit criterion:** the validation matrix below passes on QEMU and on the board, reported separately.

## Validation matrix

| Test | Expected result |
| --- | --- |
| Malformed image, wrong architecture, wrong ABI, invalid relocation | Candidate is rejected before execution |
| Candidate page fault or invalid instruction | Candidate terminates; kernel and other modules remain running |
| Candidate heartbeat timeout | Kernel manager automatically invokes rollback |
| AI-requested rollback | Kernel manager validates and executes the request; audit records the reason |
| Stale rollback request | Request is rejected because the expected generation changed |
| Successful candidate activation | Candidate becomes active; fallback generation remains unchanged |
| Candidate fails after activation | Current fallback is loaded without AI involvement |
| Fallback fails during rollback | Recovery mode is entered; no infinite reload loop |
| Fallback staged at runtime | Pending fallback is not used until restart |
| Restart with valid pending fallback | Boot manager promotes the validated fallback |
| Restart with incomplete or invalid pending fallback | Previous fallback is retained or recovery mode is selected |
| Reboot during activation | Journal recovery restores the last committed state |
| Invalid syscall pointer or excessive resource use | Request is rejected or module is terminated without kernel corruption |
| Dependency or multi-module failure | No partial activation is committed |

Each target needs its own evidence. Host tests do not prove native Pi behavior, and QEMU does not prove physical Ethernet, DMA, or watchdog behavior.

## Definition of done

- AI agents can request rollback but cannot change the fallback or kernel recovery policy.
- Module crashes automatically invoke kernel-manager rollback without an AI request.
- Runtime rollback always uses the fixed fallback generation.
- A staged fallback becomes active only after a restart and valid journal/image checks.
- User-space module faults are contained, and no direct ring-0 callbacks remain in the AI module path.
- The validation matrix has explicit results for QEMU and the native Raspberry Pi, with stable Ethernet regression checks.
- The [roadmap](roadmap.md) and the guides are current.
