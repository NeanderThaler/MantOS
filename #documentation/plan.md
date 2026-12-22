# MantOS 64-bit kernel plan

> The assumptions below describe the current trusted ring-0 module phase. AI-controlled runtime updates, user-space isolation, and rollback are a separate later proposal: [Runtime kernel-module updates and rollback](runtime-module-updates.md).

## Assumptions

- The existing 32-bit C++ [pre-kernel/intermediary](pre-kernel.md) (`boot/kernelCpp`) is a one-way loader for the 64-bit Rust kernel; it is not the runtime kernel.
- Modules are trusted x86-64 kernel code loaded after boot.
- The first version supports read-only module storage and does not sandbox modules or support user-mode module loading.
- The module interface is language-neutral and uses a C ABI.
- The 32-bit C++ pre-kernel disk work is complete. The 64-bit Rust drivers will use a block-device interface.
- `msh` is a user-mode program; the kernel shell remains in kernel mode for recovery and administration.
- All code in this repository is user-owned and may be used or modified.

## Target architecture

```mermaid
flowchart LR
    A[32-bit C++ pre-kernel] --> B[64-bit Rust kernel]
    B --> C[Kernel scheduler]
    B --> D[FAT32 filesystem]
    B --> E[Module manager]
    C --> F[Thread contexts and synchronization]
    D --> G[Block device drivers]
    E --> H[Load and validate module]
    E --> I[Driver registry]
    I --> J[Serial, VGA, keyboard, timer, storage]
    B --> K[Kernel shell]
    K --> P[Program loader]
    D --> P
    P --> Q[msh user process]
```

The 32-bit pre-kernel enters long mode and does not return. The 64-bit Rust kernel owns memory management, program and module loading, scheduling, and driver registration after the handoff.

## Repository organization

The following layout is proposed; no folders have been moved yet.

```text
MantOS/
├── boot/
│   ├── stage1/
│   ├── stage2/
│   └── common/
├── kernel32/
│   ├── kernel/
│   ├── cpu/
│   ├── drivers/
│   └── libc/
├── kernel/x64/
│   ├── src/
│   │   ├── arch/x86_64/
│   │   ├── drivers/
│   │   ├── fs/
│   │   ├── mm/
│   │   ├── sched/
│   │   ├── modules/
│   │   └── user/
│   └── Cargo.toml
├── modules/
├── programs/
│   └── msh/
├── tools/
├── build/
├── #documentation/
├── .github/
└── Makefile
```

- `boot/`: BIOS bootloader stages in the proposed layout; current pre-kernel sources remain `boot/kernelCpp`.
- `kernel32/`: proposed location for the 32-bit pre-kernel/intermediary; current sources remain `boot/kernelCpp`.
- `kernel/x64/`: the 64-bit Rust runtime kernel and its module manager.
- `modules/`: loadable driver-module sources.
- `programs/`: disk-based user programs such as `msh`.
- `build/`: generated binaries and objects.
- `tools/`: build and disk-image utilities.

The root [Makefile](../Makefile) remains the build orchestrator. Moves should use `git mv` and preserve existing history.

## 64-bit boot protocol

- The 32-bit pre-kernel reads 1,024 sectors (512 KiB) from LBA 1 into physical address `0x100000`.
- The raw 64-bit Rust kernel is linked at `0x100000`, with `_start` as its entry point.
- The pre-kernel identity-maps low memory, installs a 64-bit GDT, and enters long mode.
- The 64-bit Rust kernel uses a stack at `0x200000` and writes a serial marker.
- Phase 1 is implemented and verified in QEMU; serial output contains `0xDDD0` followed by `K6\n`.

## Phases

### 0. Define the module contract

- Define a kernel ABI version, module header, architecture identifier, init/exit entry points, and a caller-provided context pointer.
- Define a small kernel export table for port I/O, allocation, serial output, memory mapping, and driver registration.
- Use fixed-width types and C-compatible layouts at every language boundary.
- Prefer position-independent modules to reduce relocation complexity. If absolute relocations are used, restrict and validate them.
- Do not use a hosted Rust `cdylib` workflow; build freestanding modules without `std` or hosted runtime dependencies.
- The initial specification is [MODULE_FORMAT.md](../kernel/x64/MODULE_FORMAT.md), with a C ABI header and a Rust example module.

Exit criterion: a written ABI and module-format specification with an example module.

### 1. Establish the 64-bit kernel foundation

- Complete the 32-bit-to-64-bit transition with paging and a 64-bit GDT.
- Add a physical-page allocator, kernel heap, and basic virtual-memory mapping.
- Provide minimal 64-bit serial output and a panic/halt path.
- Pass a simple boot-information structure from the pre-kernel to the Rust kernel.

Exit criterion: the 64-bit Rust kernel boots in QEMU and prints its serial marker.

### 2. Add the 64-bit driver foundation

- Define block-device and driver-operation interfaces before implementing hardware code.
- Implement the required drivers in Rust: COM1 serial, VGA text output, PS/2 keyboard, PIT/PIC or APIC timer, and legacy ATA/IDE block I/O.
- Keep AHCI as a later storage backend.
- Bootstrap in this order: serial, timer/interrupts, VGA/keyboard, block device, then FAT32.

Exit criterion: each core driver can be initialized and exercised in QEMU.

Phase 2 is implemented and verified in QEMU: ATA reads the boot signature, PIT produces ticks, PS/2 scancodes are queued, and VGA text is written at `0xB8000`.

### 3. Add read-only FAT32

- Parse the MBR/BPB, FAT, directories, and cluster chains through the block-device interface.
- Support file reads, directory listing, and basic metadata; add long-file-name handling if required by the module paths.
- Integrate the filesystem with the module loader so modules can be loaded from a directory such as `/modules`.
- Validate short reads, invalid cluster chains, and missing files.

Exit criterion: a known file and `/bin/msh` can be read byte-for-byte, and a module can be loaded from FAT32.

Phase 3 is implemented and verified in QEMU: FAT32 mounts the disk and reads `KERNEL.SYS`. Loading `/bin/msh` remains part of the program-execution phase.

### 4. Add kernel multithreading

- Define kernel thread states, allocated stacks, run queues, and an assembly context switch.
- Start with round-robin or cooperative scheduling; add timer-driven preemption after the basic context switch works.
- Add spinlocks and mutexes with interrupt-safe locking, and integrate thread activity with module-unload reference counts.
- Start with kernel threads; user-mode execution, TSS, and syscalls are handled in the program-execution phase.

Exit criterion: two kernel threads alternate serial output and one thread can exit cleanly.

Phase 4 is implemented and verified in QEMU: two kernel threads alternate serial output and both exit cleanly.

### 5. Add program execution and msh

- Define an executable format, initially ELF64, and keep the program loader separate from the kernel-module loader.
- Add process control blocks, user address spaces, user stacks, entry-point setup, and scheduler integration.
- Add ring-3 GDT entries, a TSS, and a minimal syscall interface for console I/O and process exit/wait.
- Store `msh` as `/bin/msh` on the FAT32 disk. Add a kernel-shell command such as `msh` or `run /bin/msh` that loads and starts it.
- Keep the kernel shell available for recovery; `msh` becomes the main interactive shell.

Exit criterion: from the kernel shell, `msh` starts a user-mode shell that can read keyboard input and write to VGA or serial output.

Phase 5 is implemented and verified in QEMU: the kernel shell starts `/bin/msh` in user mode, `msh` accepts keyboard input, and `exit` returns to the kernel shell.

### 6. Add read-only module storage

- Start with a simple module archive at fixed disk sectors for loader bring-up.
- Use the phase 3 FAT32 filesystem for general module files; retain the fixed archive only as a bring-up fallback.
- Handle short reads, invalid offsets, and missing modules without corrupting kernel state.

Exit criterion: the kernel can read a complete module image from disk.

Phase 6 is implemented: module images are read from `/modules` through the FAT32 filesystem, including short-read and missing-file handling. Directory listing and `load_all` discovery load every `.mod` file in a directory. The build installs `/modules/example.mod` and `/modules/driver.mod` for integration testing.

### 7. Implement the module loader

- Validate magic, version, architecture, sizes, offsets, and entry points.
- Allocate module memory and copy code/data sections.
- Apply a restricted relocation set or use position-independent code.
- Resolve required kernel exports and reject missing symbols.
- Call the module init function only after all validation succeeds.
- Clean up partially loaded modules on every failure path.

Exit criterion: a minimal serial module loads, initializes, and produces output through the kernel export table.

Phase 7 is implemented and verified in QEMU: the serial module writes through the export table, invalid headers are rejected before entry, failed initialization is cleaned up, and unloaded module memory is cleared. The pure format validator has six host-side tests covering valid input, truncation, bad magic, relocations, invalid entries, and truncated sections.

### 8. Add the driver registry and lifecycle

- Register modules as drivers with names, versions, and operation tables.
- Add reference counting and explicit unload/exit handling.
- Prevent unloading while an interrupt handler or driver user is active.
- Support load, unload, and reload without leaving stale function pointers.

Exit criterion: a VGA or keyboard module can be loaded, used, unloaded, and reloaded safely.

Phase 8 is implemented with a generic driver registry and a PIC driver-module integration test. Registration includes names, versions, operation tables, and module ownership. Reference counts and active-interrupt counts block unsafe unload; interrupt state is saved and restored around registry changes. QEMU verifies driver use, busy-unload rejection, unload, reload, and repeated use with interrupts enabled. The kernel shell also provides `modload <path>`, `modunload <path>`, and `modreload <path>`.

### 9. Harden and extend

- Add an ELF64 relocatable-module reader if the simple format is insufficient.
- Add FAT32 module discovery through the filesystem API.
- Add malformed-module tests, bounds checks, relocation checks, and detailed loader errors.
- Add module symbols and loader diagnostics for GDB and serial logging.

Exit criterion: malformed modules are rejected cleanly and valid modules work repeatedly across reboots.

Phase 9 is implemented for the current position-independent format: FAT32 directory discovery, focused malformed-input tests, and repeated QEMU load/unload/reload tests pass. ELF64 relocatable modules and nonzero relocation processing remain optional extensions because the current module format requires PIC; detailed GDB symbol diagnostics remain future work.

## Driver scope

Required for the current feature set: serial, VGA text, PS/2 keyboard, PIT/PIC or APIC timer, ATA/IDE block I/O, and read-only FAT32. AHCI, RTC, USB, networking, and audio are separate expansions rather than prerequisites for this plan.

## Initial validation

- Host-side tests for header parsing, bounds checks, and relocation validation.
- QEMU boot test for the 32-bit-to-64-bit handoff.
- Integration test that loads a serial module and writes through it.
- Integration test for missing files, truncated modules, bad relocations, and missing exports.
- FAT32 known-file read and directory traversal tests, including invalid cluster chains.
- Driver initialization and I/O tests for serial, VGA, keyboard, timer, and block storage.
- Two-thread scheduling, synchronization, and clean thread-exit tests.
- Module loading directly from FAT32 after the block driver is initialized.
- ELF64 loader tests for invalid headers, segments, and entry points.
- Kernel-shell-to-`msh` integration test with keyboard/VGA interaction and clean return on exit.
- User-mode isolation test confirming direct kernel-memory and port-I/O access is blocked.
- Load/unload/reload test with interrupts enabled.

## Explicit non-goals for the first version

- Sandboxing untrusted modules or supporting user-mode module loading.
- Running 32-bit modules inside the 64-bit kernel.
- Mixing hosted C++ or Rust runtimes inside modules.
- Automatic dependency resolution or hot replacement of active drivers.
- FAT32 write support, SMP, and preemptive user-mode scheduling.
