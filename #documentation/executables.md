# Executables and user-program ABI plan

## Status and scope

This is a proposed implementation plan for MantOS user programs. It defines a stable executable format, memory layout, startup contract, syscall ABI, build flow, and loader integration. It complements [the processes and multithreading plan](process.md); it does not replace that plan or describe completed functionality.

The current source has an [ELF64 parser](../kernel/shared/src/elf.rs) and a fixed-address [program loader](../kernel/x64/src/program/loader.rs). The existing [msh](../programs/msh/) program is the initial compatibility fixture. Process isolation, concurrent user processes, and the complete process lifecycle remain subject to the process plan and QEMU validation.

## Goals and non-goals

### First-version goals

- Define a small, static ELF64 profile for x86-64 MantOS user programs.
- Preserve the existing virtual addresses and syscall numbers needed by `msh`.
- Provide reusable startup code, linker settings, and syscall wrappers instead of duplicating them in every program.
- Build user programs on the host or in WSL and install them as `/bin` files on the FAT32 disk.
- Integrate executable loading with private process address spaces and safe process cleanup.
- Reject malformed or unsupported images before publishing a process.

### Explicit non-goals

- Full ELF support, including dynamic linking, shared libraries, PIE, and relocatable `ET_REL` loading.
- 32-bit user executables or compatibility with other operating-system executable formats.
- A hosted C/C++ or Rust runtime in the first version.
- A general dynamic loader or a security boundary for malicious native code.
- Changes to the kernel-module format or module loader.

## Execution architecture

```mermaid
flowchart LR
    A["/bin/application<br/>static ELF64"] --> B["Validate MantOS ELF64 profile"]
    B --> C["Allocate private image and stack pages"]
    C --> D["Copy segments and zero BSS and stack"]
    D --> E["Schedule and enter ring 3"]
    E --> F["int 0x80 syscall ABI"]
    F --> G["Console, filesystem, and process services"]
```

The executable loader remains separate from the kernel-module loader. A process owns its image and stack pages; the kernel owns shared supervisor mappings and syscall services.

## MantOS ELF64 Profile v1

The profile name is a MantOS contract, not a new file magic or a replacement for the ELF header.

### File-format requirements

- ELF64, little-endian, x86-64, with `ET_EXEC` and a static entry point.
- Only `PT_LOAD` segments are loaded; the initial limit is eight load segments.
- Reject `PT_INTERP`, `PT_DYNAMIC`, unsupported relocations, PIE, shared libraries, and `ET_REL` images.
- Validate the ELF header, program-header table, file bounds, virtual addresses, memory sizes, and all addition and multiplication operations for overflow.
- Require `p_filesz <= p_memsz`; copy file data and zero the remaining BSS bytes.
- Require the entry point to lie in a loaded executable segment and every segment to fit in the permitted user image window.
- Reject `PT_INTERP` and `PT_DYNAMIC` images, and reject overlapping load segments so malformed images cannot alias memory unexpectedly.
- Define segment alignment rules explicitly; page-level read/write/execute permissions remain a later hardening milestone.
- Optional sections such as symbols and debug information may be ignored by the kernel.
- Filename extensions are not used for format detection; the ELF header identifies the file.

The target loader should eventually enforce `PF_R`, `PF_W`, and `PF_X` through page permissions. The current parser records flags but does not enforce them, so permission enforcement is a hardening milestone rather than an existing guarantee.

## Memory and entry contract

Initial virtual ranges are half-open and remain compatible with the process plan:

| Region | Virtual range | Initial purpose |
| --- | --- | --- |
| Image and BSS | `0x400000`–`0x500000` | ELF load segments and zeroed BSS |
| User stack | `0x700000`–`0x800000` | Zeroed, grow-down user stack |

The current 256 KiB file-buffer limit and eight-segment limit are initial implementation limits, not permanent ELF requirements. They can be increased later without changing the file format.

At process entry, `RIP` is the ELF entry point. The startup stub establishes the compiler-required stack alignment and clears the direction flag. The SDK startup runtime calls the language-level `main`, and normal termination uses `SYS_EXIT` with an exit status. `SYS_RUN_WITH_ARGS` (32), `SYS_ARGUMENT_COUNT` (33), and `SYS_ARGUMENT` (34) provide up to four process arguments for terminal-aware programs and the compiler.

## Syscall and process ABI

- Use `int 0x80` with the syscall number in `RAX` and initial arguments in `RDI`, `RSI`, and `RDX`; return the result in `RAX`.
- Use syscall 22 (`SYS_WRITE_BYTES`) with a UTF-8 buffer pointer in `RDI` and its length in `RSI` for atomic console strings; syscall 1 remains available for individual bytes.
- Use syscalls 60–62 (`SYS_TICKS`, `SYS_SYSTEM_INFO`, and paged `SYS_PROCESS_LIST`) for process/memory/CPU data and syscall 24 (`SYS_KILL`) for process termination; call 23 remains only for older programs. See the [process plan](process.md) for layouts and errors.
- Preserve existing syscall numbers 0–13 for current programs. Assign new process operations new numbers according to [the process plan](process.md).
- Use signed negative values for errors and never confuse a large valid `u64` result with an error sentinel.
- Validate every user pointer against the current process address space. Use checked copy helpers for page boundaries, overflow, and partial copies.
- Do not retain a user pointer across a blocking operation or context switch.
- Define exit and wait semantics together: exit records a status and relinquishes the CPU; wait returns the status and permits resource cleanup only after references are gone.

## Loader responsibilities

- Read the complete executable and validate the entire image before publishing a process.
- Allocate private physical pages for the image, BSS, and stack; zero them before they become visible to the process.
- Copy each load segment and apply the defined segment-permission policy.
- Keep kernel mappings supervisor-only and switch to the process address space during context switches.
- Enter ring 3 only after all validation and allocation steps succeed.
- Clean up every partially allocated resource on failure and avoid freeing the currently running stack or page tables.
- Preserve `msh` as a compatibility test while adding a second small executable.

## Build and SDK plan

- Extract the startup object, linker script, and syscall wrappers from [msh](../programs/msh/) into a reusable user-program SDK.
- Use the existing Rust `no_std` target, `rust-lld`, static relocation model, and a shared linker script for the first SDK.
- Add a small example application and Makefile targets that build it and copy the resulting ELF64 file into `/bin` in [mantoshdd.img](../mantoshdd.img).
- Keep the existing [Makefile](../Makefile) disk-image workflow as the installation path; do not mix user executables with kernel modules.
- Add a freestanding `x86_64-elf` C/C++ cross-toolchain later, using the same linker script, startup contract, and syscall ABI.

## Implementation phases

### 0. Freeze the contract and establish a baseline

- Record the current parser, loader, build, and QEMU behavior without changing unrelated work.
- Specify the profile, memory ranges, entry ABI, syscall ABI, and initial limits.
- Add two tiny test executables with distinct output and memory markers.

Exit criterion: the interfaces are written down and the current build and QEMU baseline are reproducible.

### 1. Extract the user-program SDK

- Create reusable startup and syscall code and a shared linker script.
- Build `msh` or a small example through the common SDK without changing its public behavior.
- Add a host-side check that the output is a static x86-64 `ET_EXEC` image with the expected entry and load segments.

Exit criterion: a new application can be built and installed through the common flow without copying runtime code.

### 2. Harden executable validation and loading

- Add checked parsing, segment validation, BSS zeroing, and failure cleanup.
- Reject unsupported dynamic, relocation, entry-point, and memory-range cases.
- Preserve existing `msh` behavior while adding malformed-image tests.

Exit criterion: valid images load and malformed images fail cleanly without partial process state.

### 3. Integrate private process memory

- Depending on the process plan, allocate private image and stack pages and switch address spaces safely.
- Validate syscall pointers against the current process and enforce kernel supervisor mappings.
- Add segment permissions when the page-permission implementation is ready.

Exit criterion: one process cannot access another process's image or stack through the syscall interface, and kernel memory remains inaccessible from ring 3.

### 4. Add lifecycle and multiple-application testing

- Integrate executable loading with `run`, `ps`, `wait`, exit statuses, and cleanup.
- Test `msh` and a second application sequentially and concurrently.
- Test repeated creation, exit, wait, and destruction without leaked resources.

Exit criterion: multiple applications run without stale mappings, corrupted output, or unsafe cleanup.

### 5. Extend the toolchain and format only after v1 is stable

- Add the C/C++ cross-toolchain using the same executable contract.
- Consider dynamic linking, shared libraries, demand paging, or new memory layouts as separate versioned changes.

Exit criterion: v1 remains compatible while each extension has its own tests and documentation.

## Validation plan

### Host-side tests

- Truncated headers and program tables, invalid ELF classes, endianness, machine types, and file types.
- Overflowing offsets and sizes, out-of-file segments, invalid BSS sizes, and entry points outside loaded segments.
- Unsupported dynamic, interpreter, relocation, PIE, and shared-library metadata.
- Segment overlap, alignment, capacity, and user-window boundary cases.
- SDK output checks for static linking, entry point, load segments, and expected virtual addresses.

### QEMU integration tests

- Start `msh` and a second test executable through the normal disk-image workflow.
- Verify distinct output, BSS initialization, exit statuses, and wait behavior.
- Run two user processes with timer preemption and check for corrupted output or stale mappings.
- Verify that invalid cross-process pointers and direct kernel accesses fail cleanly.
- Reject malformed images repeatedly and check for leaks or kernel panics.
- Recheck existing FAT32, keyboard, serial, and `msh` behavior.

## Delivery rules

- Keep the executable loader separate from the kernel-module loader.
- Preserve existing virtual addresses and syscall numbers for the compatibility milestone.
- Update [architecture.md](architecture.md), [implementation.md](implementation.md), and the repository documentation when behavior changes.
- Do not claim process isolation, concurrent execution, or permission enforcement until the corresponding tests pass.
- Treat other executable formats and emulation as separate future work.
