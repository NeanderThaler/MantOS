# Runtime kernel-module updates and rollback

**Status:** proposed, not implemented.

## Purpose and schedule

This plan describes runtime updates to MantOS kernel modules, AI-requested rollback, automatic recovery after a module crash, and restart-gated fallback replacement.

The project roadmap schedules this work **after stable native Raspberry Pi Ethernet** (WP08 in [Immediate next steps](immediate-next-steps.md)). The user-mode runtime work from WP09–WP11 is also a technical prerequisite. This document does not make stable Ethernet a dependency of the earlier networking milestones, and it does not authorize changing the current module ABI before the isolation work is complete.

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

The current [Module ABI v1 guide](module-abi.md) documents trusted, position-independent x86-64 modules with a C ABI. The current [module loader](../kernel/x64/src/modules/loader.rs) copies images into fixed kernel slots and directly calls module entry points. The [module ABI](../kernel/x64/include/mantos/module_abi.h) exposes raw port I/O, placeholder allocation and memory-mapping functions, serial output, and driver registration, while the driver registry retains direct operation pointers.

Those mechanisms are not sufficient for AI-controlled runtime updates. The existing process, address-space, user-transition, and syscall work in [Processes and multithreading](process.md) and [Syscalls](syscalls.md) provides reusable foundations, but the module ABI and driver callback model must be replaced before user-space modules can be safe.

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

### Phase 0 — Prerequisites and initial scope

- Confirm stable native Raspberry Pi Ethernet and the WP11 user-mode runtime before scheduling the feature.
- Reuse shared startup, filesystem, process, and syscall work rather than creating a second kernel.
- Start with one module, one active generation, one fallback generation, and one pending fallback generation.
- Keep the existing ring-0 modules available only as a migration baseline; do not expose them to the AI update agent.

**Exit criterion:** the prerequisites and initial scope are recorded, and the existing WP08/WP11 evidence remains valid.

### Phase 1 — User-space module ABI

- Replace raw exports and direct driver callbacks with checked service requests and kernel brokers.
- Run module code in isolated user processes on the supported targets.
- Add fault handling, watchdog termination, and cleanup.
- Update the module format and ABI documentation, including [MODULE_FORMAT.md](../kernel/x64/MODULE_FORMAT.md).

**Exit criterion:** a deliberately crashing or hanging user-space module is terminated without affecting the kernel, other modules, or user programs. Raw port-I/O and direct callback tests are rejected.

### Phase 2 — Generation and transaction manager

- Add immutable generation records for active, candidate, fallback, pending fallback, and failed states.
- Implement validation, journaling, activation, termination, and audit operations.
- Make the kernel manager the only component allowed to mutate module state.

**Exit criterion:** host-side tests cover every state transition, stale requests, invalid artifacts, interrupted journals, and cleanup after partial initialization.

### Phase 3 — Requested and automatic rollback

- Add the AI rollback request with module ID, expected generation, request ID, and capability check.
- Connect CPU-fault and watchdog detection to the same kernel rollback routine.
- Keep the fallback generation fixed throughout runtime operations.

**Exit criterion:** tests prove both AI-requested rollback and automatic rollback without an AI request, including stale-request rejection and fallback-failure recovery mode.

### Phase 4 — Restart-gated fallback replacement

- Add privileged staging of a pending fallback and boot-time promotion.
- Implement journal recovery and invalid-pending-image handling.
- Test restart behavior separately from runtime rollback.

**Exit criterion:** a staged fallback is not used before restart, is promoted after a valid restart, and does not replace the fallback when the pending transaction is incomplete or corrupt.

### Phase 5 — AI integration and rollout

- Connect the AI update agent to candidate submission, activation requests, and rollback requests only.
- Build and test generated code in a sandbox before submission.
- Add audit records, rate limits, and a recovery console for operator intervention.
- Roll out one module at a time; do not enable unrestricted multi-module updates.

**Exit criterion:** end-to-end tests pass on QEMU and, for the shared-target claim, on the native Raspberry Pi with stable Ethernet. QEMU results and physical-board results are reported separately.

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
- [Immediate next steps](immediate-next-steps.md), the [documentation index](index.md), and the documentation viewer catalog are synchronized.
