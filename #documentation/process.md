# Processes and multithreading plan

## Status and scope

This document is an implementation plan and status record. The current `master` contains reusable kernel-thread slots, as many user processes as memory allows, private per-process image/stack mappings, process IDs and exit statuses, blocking waits, `spawn`, `waitall`, `run`, `msh`, and `ps` shell commands, timer-driven round-robin scheduling, and user-initiated `SYS_RUN`/`SYS_WAIT` with checked path copying and exit-status propagation. The 64-bit Rust kernel boots into its text shell; the `desktop` command starts `/bin/desktop` as a separate user process with checked framebuffer-draw, presentation, mouse, terminal, and cursor syscalls. Graphics ownership is exclusive, released on process exit, and duplicate desktop launches are rejected. Each thread has a 16 KiB ring-0 stack from the block allocator, which is freed with its process. Filesystem and process syscall pointers are checked against the current process's actual user mappings, including page permissions and range overflow, and filesystem operations are serialized with interrupt-safe guards. QEMU tests cover sequential shell/filesystem use, SDK programs, parent/child run/wait and error paths, concurrent workers with timer preemption and private-memory checks, hundreds of programs at once, failed loads, repeated create/exit/reap cycles, and independent graphical shell windows. Programs use individual physical pages from an E820-checked allocator, with only the image pages required by their load segments and four initial stack pages per process. Further stack pages are allocated and zeroed on first use; the lowest stack page remains unmapped. General-purpose demand paging and comprehensive console/driver locking remain unimplemented.

The first target is a fixed-capacity, single-CPU process system with:

- Kernel threads and user-mode ELF64 processes in one scheduler.
- Process IDs, states, exit statuses, and wait/wakeup handling.
- Private user image and stack memory for each process.
- Shared, supervisor-only kernel mappings.
- Round-robin scheduling, including timer-driven user-mode preemption.
- A small process-console interface and a small, versioned syscall ABI.

This document complements the [64-bit kernel plan](plan.md); it does not replace that plan. The 32-bit C++ [pre-kernel/intermediary](pre-kernel.md) (`boot/kernelCpp`) remains the one-way boot loader. Work should be isolated from unrelated changes already present in the working tree.

## Current state and constraints

The current source provides a fixed-capacity process implementation with the following constraints:

| Area | Current behavior | Consequence for this feature |
| --- | --- | --- |
| Scheduler | The [shared scheduler](../kernel/shared/src/sched.rs), with its [PC part](../kernel/x64/src/sched/mod.rs), has two kernel threads, an idle thread and one thread for each process. The tables of threads and processes grow in blocks. One list holds the threads that can run, in turn, and then the waiting ones, sorted by time. | The work for a switch, a tick or an event does not depend on the number of threads. An event still wakes every thread that waits for one, and more than two kernel threads need a change. |
| Rust kernel startup | [main.rs](../kernel/x64/src/main.rs) spawns the kernel shell thread and starts the unified scheduler. | The normal boot path enters the scheduler with an idle fallback. |
| User entry | [user.rs](../kernel/x64/src/arch/x86_64/user.rs) keeps per-process user entry/stack data and updates the TSS ring-0 stack on each switch to a process. | Sequential and concurrent user entry are implemented. |
| Program loading | [memory.rs](../kernel/x64/src/process/memory.rs) loads ELF images into process-owned physical pages at fixed virtual addresses. | Private address spaces allocate only required image pages and four initial stack pages; further stack pages grow on first use, and malformed loads clean up partial allocations. |
| Memory mapping | The [pre-kernel Loader64.cpp](../boot/kernelCpp/Loader64.cpp) identity-maps low memory, while [memory.rs](../kernel/x64/src/process/memory.rs) builds private process page-table trees. | Five process table pages share the kernel’s other page tables; an E820-checked page allocator and complete permission audit remain later work. |
| TSS | [user.rs](../kernel/x64/src/arch/x86_64/user.rs) selects the ring-0 stack of a process when it is activated. | Each process has a 16 KiB ring-0 stack while it exists. |
| Shared services | Filesystem access uses interrupt-safe guards; keyboard, console, and driver registry state still need complete ownership rules. | Filesystem serialization is implemented, but foreground-input routing and broader locking remain open. |
| Build/image | The Makefile discovers selected Rust directories and pads the Rust kernel image to 512 KiB. The Rust kernel uses `opt-level = "z"` to stay within that limit. | Rust kernel, worker, SDK hello, and parent/child test programs are built; image growth remains a checked constraint. |

The documentation currently contains conflicting claims about user mode and multitasking. The source and fresh QEMU tests, rather than those claims, must be the baseline for implementation.

## Goals and non-goals

### First-version goals

1. Create and destroy processes safely, including cleanup after exit.
2. Run more than one kernel thread and more than one user process without corrupting scheduler state.
3. Give each user process private image and stack pages while sharing kernel code and data mappings.
4. Provide `run`, `ps`, and `wait` operations through a small kernel shell interface.
5. Preserve the existing `msh` program and its console/filesystem syscalls.
6. Test process isolation and scheduler behavior in QEMU before considering physical hardware.

### Explicit non-goals for the first version

- SMP, APIC scheduling, or multicore support.
- `fork`, signals, POSIX process semantics, or a dynamic linker.
- User-created kernel threads or a full thread-within-process API.
- 32-bit compatibility mode, relocatable ELF loading, or shared libraries.
- A general-purpose virtual-memory allocator with demand paging.
- A security boundary for malicious kernel modules or untrusted native code.
- Networking integration.

Process isolation in the first version is primarily protection against accidental memory corruption. A stronger security boundary requires a later syscall and page-permission audit.

## Proposed architecture

```mermaid
flowchart LR
    A[ELF loader] --> B[Process table and PCB]
    B --> C[Private user address space]
    C --> D[Unified scheduler]
    D --> E[Context switch and CR3 switch]
    E --> F[User process]
    F --> G[Syscall dispatcher]
    G --> B
    G --> H[Shared kernel services]
```

A process control block (PCB) owns the process state; the scheduler owns only run-queue relationships. Memory management owns page tables and physical allocations. The syscall layer must always resolve the current process explicitly rather than relying on global user-entry variables.

### Proposed source layout

```text
kernel/x64/src/
├── process/
│   ├── mod.rs          # Process table, lifecycle, and public operations
│   ├── types.rs        # PID, PCB, states, and fixed limits
│   ├── memory.rs       # Address-space and page-table management
│   └── loader.rs       # ELF validation and process image construction
├── sched/
│   └── mod.rs          # Unified kernel-thread/process scheduler
└── arch/x86_64/
    ├── entry.asm       # Full context frames and user-mode transitions
    ├── user.rs         # Per-process TSS and ring-3 entry/return
    └── syscall.rs      # Process and existing console/filesystem syscalls
```

Add `process/*.rs` to the Rust source discovery in [Makefile](../Makefile). Keep the existing module loader separate from the ELF process loader.

## Process model

### Process control block

Each PCB should contain, at minimum:

- A nonzero PID and a process-table index.
- State: empty, ready, running, blocked, exited/zombie, or being destroyed.
- Kind: kernel thread or user process.
- Entry point and initial argument information.
- Saved kernel stack pointer and, for user processes, saved user registers and stack pointer.
- A page-table physical base (`CR3`) for user processes.
- Owned image pages, stack pages, and page-table pages, with checked sizes and lifetimes.
- A ring-0 stack pointer for the TSS.
- Parent PID, exit status, and wait-queue linkage where applicable.
- Reference counts for mappings and resources that cannot be freed immediately.

The process table grows as needed, up to 65,536 processes; memory usually ends before that. A small program needs about 70 KB on the PC with its stacks and page tables. Too little memory is reported as an explicit error, and leaves nothing behind. PIDs are not reused while they are in use, also after four billion processes.

### State transitions

- **Create:** validate the executable and allocate all required resources before publishing the PCB as ready.
- **Ready to running:** the scheduler selects the process and restores its context.
- **Running to blocked:** a wait or another defined blocking operation records the reason and removes the process from the ready queue.
- **Blocked to ready:** the waiter or resource owner wakes the process.
- **Running to exited:** the process records its exit status, wakes waiters, and relinquishes the CPU.
- **Exited to destroyed:** resources are reclaimed only after no scheduler, waiter, mapping, or current-context reference remains.

Do not free the currently running stack or page tables before the CPU has switched to another context. A zombie/reaping phase is preferable to immediate destruction.

## Memory and address-space design

### Initial virtual layout

Retain the existing virtual addresses for the first ELF compatibility milestone:

| Virtual range | Initial purpose |
| --- | --- |
| `0x400000`–`0x500000` | ELF image and BSS |
| `0x700000`–`0x800000` | User stack, growing down from `0x800000` |

These virtual addresses are the same in every process, but each process maps them to different physical pages. Each process has five table pages: PML4, PDPT, page directory, image table, and stack table. The image table allocates only pages touched by nonempty load segments; the stack table allocates 256 pages. Other kernel page tables are shared. The initial image-file buffer can remain at its current 256 KiB capacity; all ELF segment and BSS sizes must still be checked against the 1 MiB image window.

A later layout can move user images to a separate virtual region if ELF relocation or a new linker script is required. Do not silently change the existing linker addresses.

### Physical allocation

Introduce a page allocator or fixed page pools with these rules:

- Allocate 4 KiB-aligned pages from E820-usable RAM.
- Exclude boot data, page tables, kernel images, kernel stacks, module slots, and other reserved regions.
- Zero image/BSS and stack pages before they become visible to a process.
- Keep physical addresses stable for the lifetime of the mapping.
- Check all size and offset arithmetic for overflow.
- Process pages are allocated and released individually through `physical::allocate_page` and `physical::free_page`; failed loads release every partial allocation.

Graphics framebuffer/back-buffer reservations are included in the fixed reservation map; graphics page tables use `0x320000`–`0x328000`, and the back buffer starts at `0x1000000`.

### Page tables and CR3 switching

Each user process needs its own PML4, PDPT, page directory, image table, and stack table. The page directory copies all 512 kernel entries, then replaces entries 2 and 3 with the process's image and stack tables. Other kernel page tables are shared.

For the initial low-address layout:

1. Keep PML4 entry 0 and PDPT entry 0 linked to the process's own tables, with all other entries clear.
2. Allocate only image-table entries touched by load segments and stack-table entries 256 through 511.
3. Copy the remaining image/stack entries from the kernel tables with the user bit removed, so kernel leaf entries stay supervisor-only.
4. Load the process's `CR3` on every context switch, which also flushes stale TLB entries, and switch to kernel CR3 before releasing an active process address space.
5. Ensure page-table pages themselves are accessible while the CPU is switching between address spaces.

Map only the ranges required by the process initially. Do not mark an entire page-table level user-accessible without checking its leaf entries.

### ELF validation and loading

The process loader must reject malformed images before publishing a process:

- ELF64, little-endian, x86-64, `ET_EXEC`, and a supported program-header format.
- Bounded program-header count and segment count.
- Checked file offsets, file sizes, virtual addresses, memory sizes, and addition/multiplication overflow.
- `mem_size >= file_size`, entry point inside a valid loaded segment, and all segments inside the permitted user image window.
- No unsupported relocations or dynamic linking in the first version.
- Zero BSS and clear the destination before copying.
- Clean up every partially allocated resource on failure.

Segment write/execute permissions can be added after the basic private-mapping milestone; the current parser records flags but does not enforce them.

## Scheduler and context switching

### One scheduler, two execution kinds

Use one ready queue for kernel threads and user processes. Kernel threads execute ring 0; user processes execute ring 3 with a private `CR3`.

The scheduler must define which component owns the current PCB and must not leave stale global `CURRENT`, `USER_ENTRY`, `USER_STACK_POINTER`, or `KERNEL_CONTEXT_RSP` state after a switch.

### Context-frame contract

Replace the current callee-saved-only switch assumption with an explicit assembly context-frame ABI. The frame must preserve everything required to resume execution:

- General-purpose registers, stack pointer, instruction pointer, and flags.
- `CR3` for user processes and the appropriate kernel mapping for kernel threads.
- A defined layout shared by Rust and NASM, with no Rust references into a stack that is about to be switched away from.

A single full-frame representation is preferable initially to separate, subtly different kernel and user switch paths. Test both paths independently before combining them.

### Interrupt and TSS rules

- Disable interrupts while changing run queues or `CR3`; restore the previous interrupt state on return.
- Save a user context on that process's ring-0 stack before scheduling another process.
- Set `TSS.rsp0` to the correct ring-0 stack before every ring-3 entry and whenever the scheduled process changes.
- Do not allocate, wait, or perform blocking I/O in an IRQ handler.
- Do not switch directly through an old IRQ stack after returning from a syscall; define the resume path explicitly.
- Timer preemption of a user process must restore the user register frame and `CR3`, not merely switch a kernel thread stack.

## Shared services and console routing

Process creation does not make global resources thread-safe. Console writes use short interrupt critical sections and complete string writes through syscall 22 are atomic; per-process input routing and broader resource ownership still need work:

- The filesystem needs serialization or per-process handles; the current single mutable filesystem reference is not sufficient for concurrent callers.
- Keyboard input currently has one producer and one consumer. Add a dispatcher with per-process input queues or an explicit foreground-console owner. Do not let several processes independently consume the same scancode queue.
- VGA and serial output need a console lock or a single output owner so writes cannot interleave at the byte level.
- The driver registry and module lifecycle need interrupt-safe reference counting and a defined lock order.
- Never hold a resource lock across a context switch or while waiting for another process.

The desktop owns global keyboard input while graphics are active and routes scancodes to the focused terminal. Terminal-bound `msh` processes use per-terminal input/output queues; ordinary console invocation remains available when no desktop owns graphics. Background processes cannot unexpectedly steal input.

## Syscall ABI

Preserve existing syscall numbers for current programs and add new operations with new numbers. A possible initial assignment is:

| Number | Operation | Initial arguments and result |
| --- | --- | --- |
| 0 | `SYS_EXIT` | Exit-status argument; returns the status to a waiter. |
| 14 | `SYS_RUN` | User path pointer; return a new PID or a negative error. Implemented for user processes. |
| 15 | `SYS_WAIT` | PID; return the exit status or a negative error, blocking until exit. Implemented for user processes. |
| 16 | `SYS_YIELD` | Voluntarily schedule the current process. |
| 17 | `SYS_GETPID` | Return the current PID. |
| 18 | `SYS_GFX_INFO` | Graphics information output pointer. |
| 19 | `SYS_GFX_DRAW` | Draw-command pointer and command count. |
| 20 | `SYS_GFX_PRESENT` | Present the owned framebuffer. |
| 21 | `SYS_GFX_MOUSE` | Mouse-event output pointer. |
| 22 | `SYS_WRITE_BYTES` | User buffer pointer and length; writes one UTF-8 string atomically to VGA and serial, returning its length or an error. |
| 23 | `SYS_PS` | Legacy 16-entry `ProcessSnapshot` pointer and capacity; return `1` on success or `0` for an invalid buffer. Kept for older programs. |
| 60 | `SYS_TICKS` | Output pointer for one `u64` tick counter; return `0` or `-2`. |
| 61 | `SYS_SYSTEM_INFO` | Output pointer for five `u64` system fields; return `0` or `-2`. |
| 62 | `SYS_PROCESS_LIST` | `after`, output pointer, and entry capacity; return a page of at most 32 ascending `ProcessInfo` entries, `0`, or `-2`. |
| 24 | `SYS_KILL` | PID; return `0` on success, `-4` for a missing/exited PID, or `-5` when targeting the current process. |
| 32 | `SYS_RUN_WITH_ARGS` | Executable path pointer, pointer array of argument-string pointers, and count; return a new PID or a negative error. |
| 33 | `SYS_ARGUMENT_COUNT` | Return the current process's argument count. |
| 34 | `SYS_ARGUMENT` | Argument index, output pointer, and capacity; copy one NUL-terminated argument and return its length or a negative error. |
| 35 | `SYS_TERMINAL_CREATE` | Allocate a desktop-owned terminal and return its ID. |
| 36 | `SYS_TERMINAL_BIND` | Bind the calling shell PID to a terminal. |
| 37 | `SYS_TERMINAL_SEND` | Enqueue one scancode for the terminal owner. |
| 38 | `SYS_TERMINAL_READ` | Copy pending scancodes to the bound shell. |
| 39 | `SYS_TERMINAL_WRITE` | Append bound-shell output to the terminal ring. |
| 40 | `SYS_TERMINAL_RECV` | Drain terminal output for the desktop renderer. |
| 41 | `SYS_TERMINAL_CLOSE` | Close a terminal and detach its shell. |
| 42 | `SYS_GFX_CURSOR` | Move and color the kernel cursor overlay. |

Arguments are stored per process, with at most four arguments and 511 bytes per argument. `SYS_RUN` retains its original behavior and starts a process with no arguments. User pointers are checked before copying, and argument strings are copied into kernel-owned storage before the child is started.

Legacy `SYS_PS` returns sixteen fixed `ProcessInfo` records followed by `SystemInfo`; new programs use calls 60–62 instead. Every field is a `u64`. Each process record contains `id`, `state`, `memory_bytes`, and `cpu_ticks`. The system record contains the active process count, allocated memory, reserved process-pool capacity, total scheduler ticks, and idle ticks. Memory usage includes image, stack, and page-table pages; it is not a measurement of total physical RAM. CPU percentages use these ticks since scheduler startup and are approximate.

`SYS_KILL` marks another process exited with status `-1`, releases its graphics ownership, sockets, and terminals, and wakes its waiter. A killed process with no waiter is reaped immediately. Outgoing wait relationships are cleared when a blocked process is killed. The caller must still use `wait` or `waitall` for processes that have waiters.

Use signed, documented error values for new calls. Do not use a valid large `u64` result as an error sentinel without an explicit ABI rule.

All user pointers must be validated against the **current process's** mapped ranges. Implement checked `copy_from_user` and `copy_to_user` helpers that:

- Reject overflowing address/length calculations.
- Handle page boundaries and partial copies correctly.
- Copy through kernel-owned buffers where lifetime or scheduling could change the mapping.
- Reject kernel addresses, unmapped addresses, and invalid capacities.
- Avoid retaining a user pointer after a blocking operation or context switch.

Filesystem and process syscalls use checked `copy_from_user`/`copy_to_user` helpers backed by the current `CR3` page tables. The pure range and page-walk tests cover image/stack boundaries, overflow, kernel/gap addresses, missing permissions, unmapped pages, and large-page rejection. QEMU tests cover valid and invalid pointers, parent/child run/wait, missing files, malformed images, private markers, and timer preemption. This is not yet a complete protection audit for every syscall.

## Implementation phases

### 0. Define contracts and establish a baseline

- Finalize the PCB, state, memory-layout, context-frame, and syscall contracts above.
- Add two tiny test ELF programs with distinct output and memory markers.
- Record the current build, kernel-image size, and QEMU behavior without changing unrelated work.
- Add host tests for pure state transitions, PID allocation, ELF validation, and address-range calculations.
- Resolve the contradictory process/multithreading documentation.

Exit criterion: the interfaces and test programs are specified, and a reproducible baseline build/QEMU test is recorded.

### 1. Harden kernel-thread scheduling

- Add reusable thread slots and explicit ready/blocked/exited handling.
- Define the full context-frame ABI and interrupt-safe scheduler critical sections.
- Add synchronization primitives needed by kernel threads; do not hold them across switches.
- Test two kernel threads alternating serial output, one exiting, and a new thread reusing its slot.

Exit criterion: two kernel threads alternate reliably and a thread exit does not strand the scheduler or leak a slot.

### 2. Add the process table and ELF lifecycle

- Introduce PCBs, PIDs, process creation/destruction, exit statuses, and wait/wakeup handling.
- Load ELF images into owned physical pages while initially allowing only one active user process.
- Add kernel-shell `run <path>`, `ps`, and `wait` commands and per-process ring-0 stacks/TSS state.
- Preserve the existing `msh` behavior and reject malformed executables without partial processes.

Exit criterion: `msh` and the second test program can be run sequentially, waited on, and destroyed without stale memory or global user-context state.

### 3. Add private address spaces and process isolation

- Implement the physical page allocator/pools and per-process page-table trees.
- Switch `CR3` on context changes and validate every user pointer against the current process.
- Test that one process cannot read or overwrite another process's image or stack through the syscall interface.
- Verify that kernel mappings remain supervisor-only and that repeated `CR3` switches do not leave stale TLB entries.

Exit criterion: processes have independent memory contents, invalid cross-process pointers fail cleanly, and kernel memory cannot be accessed directly from ring 3.

### 4. Enable concurrent user processes

- Integrate ring-3 contexts with the unified timer scheduler and per-process TSS stacks.
- Add console input routing and serialization for shared filesystem, VGA, serial, and driver resources.
- Implement blocking wait/yield behavior and safe cleanup after the final process reference is gone.
- Test two user programs producing interleaved output under timer preemption, including one waiting process.

Exit criterion: two user processes run concurrently without crashes, corrupted output, stale mappings, or input theft; exit and wait remain correct under repeated scheduling.

### 5. Harden and extend

- Add segment permissions, more detailed loader diagnostics, and dynamic memory reclamation.
- Add user-initiated process creation, `kill`, and more complete console routing if required.
- Consider `fork`, signals, SMP, demand paging, and dynamic linking only as separate later milestones.

Exit criterion: malformed input, table exhaustion, repeated create/exit cycles, invalid pointers, and scheduler stress tests fail safely without leaks or panics.

## Validation plan

### Host-side tests

- PCB state transitions, PID uniqueness, table exhaustion, and slot reuse.
- ELF truncation, overflow, invalid entry, invalid segment sizes, and cleanup on failure.
- Virtual/physical range calculations and page-table entry construction.
- User-pointer validation at range starts, ends, page boundaries, and overflowing lengths.
- Wait/wakeup and exit-status propagation.

### QEMU integration tests

1. Two kernel threads alternate serial output; one exits and its slot is reused.
2. `msh` and the second test ELF run sequentially through `run`, `ps`, and `wait`.
3. Two user processes run with timer preemption and produce distinguishable output.
4. Process A writes a marker in its private memory; process B cannot access it through a valid syscall or direct memory access.
5. Kernel memory and port-I/O instructions remain inaccessible from ring 3.
6. Repeated create/exit/reap cycles, malformed ELF files, full process tables, and invalid user buffers do not panic.
7. Existing FAT32, module, keyboard, serial, and `msh` behavior remains intact.

Use the existing QEMU disk-image workflow and serial log. Add a second small test executable to the build and disk image rather than relying only on repeated `msh` instances. Physical-hardware validation is a later step.

## Validated milestone

- The 64-bit Rust kernel and worker test program build successfully with Cargo. The raw Rust kernel image is padded to the existing 512 KiB boot limit.
- Fifteen standalone Rust tests pass for address ranges, page-table permission walks, and ELF parsing.
- QEMU sequential tests pass for `msh`, the SDK `hello` example, user-initiated parent/child `run`/`wait`, exit-status and error propagation, filesystem commands, `run`, exit, `ps`, missing files, and non-ELF input.
- QEMU concurrent tests pass for two workers with distinct nonzero PIDs, private-memory and syscall-pointer checks, timer preemption, zombie reporting, `waitall`, table exhaustion, and repeated slot reuse.
- QEMU `msh` tests cover `PATH` lookup, absolute executable paths, `spawn`/`wait`, table-full errors, and atomic concurrent console output.
- These tests use a disposable copy of the disk image. ATA/IDE physical-hardware validation and a production-grade dynamic memory/console design remain outside this milestone.

## Delivery rules

- Keep the 32-bit [pre-kernel/intermediary](pre-kernel.md) and text-mode fallback unchanged unless a specific requirement forces a boot-protocol change.
- Update the Makefile source discovery and check the 512 KiB Rust kernel-image limit whenever new code is added.
- Update [architecture.md](architecture.md), [implementation.md](implementation.md), [plan.md](plan.md), and the README when behavior changes.
- Do not claim process isolation or concurrent user-mode scheduling until the corresponding QEMU tests pass.
- Preserve unrelated uncommitted work and review the final diff before committing.
