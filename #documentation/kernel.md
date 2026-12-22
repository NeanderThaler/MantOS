# Kernel

**Terminology:** `kernel` in this guide means the **64-bit Rust kernel** in `kernel/x64/`, which is the runtime kernel after the boot handoff. The 32-bit C++ `boot/kernelCpp` component is the [pre-kernel/intermediary](pre-kernel.md), not the runtime kernel.

## Entry and handoff

The BIOS stages and protected-mode stub load the pre-kernel. The pre-kernel's C++ `kernel_main()` reads the raw Rust image from LBA 1, prepares paging, enters long mode, and jumps to the Rust `_start` entry. It does not return.

The Rust [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) sets the stack pointer to `0x200000`, clears BSS, and calls the Rust `kernel_main()` in [main.rs](../kernel/x64/src/main.rs). The Rust kernel then owns runtime initialization, scheduling, drivers, filesystem access, modules, and user processes.

## Rust initialization sequence

The Rust `kernel_main()` performs these high-level operations:

1. Initializes serial output and VGA text output and writes the `K6` boot marker.
2. Initializes ATA and checks the boot sector and FAT32 filesystem; reloads keyboard configuration.
3. Initializes terminal state and the Rust process allocators.
4. Performs network and module/driver initialization and diagnostics.
5. Initializes the 64-bit IDT, timer, keyboard, mouse, framebuffer, and user-mode support, then enables interrupts.
6. Spawns the kernel shell thread and starts the unified scheduler.

See [Processes and multithreading](process.md) for scheduler and address-space details and [Drivers](drivers.md) for the Rust driver inventory.

## Rust source map

| File | Responsibility |
| --- | --- |
| [main.rs](../kernel/x64/src/main.rs) | Rust entry function and high-level initialization |
| [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) | 64-bit stack setup, `_start`, and interrupt/context assembly |
| [arch/x86_64/exception.rs](../kernel/x64/src/arch/x86_64/exception.rs) | CPU exception reporting and process containment |
| [fault.rs](../kernel/x64/src/fault.rs) | Panic handler, fatal-error console, and halt |
| [arch/x86_64/idt.rs](../kernel/x64/src/arch/x86_64/idt.rs) | 64-bit IDT, PIC remapping, and IRQ dispatch |
| [drivers/](../kernel/x64/src/drivers/) | Rust hardware drivers and driver registry |
| [fs/](../kernel/x64/src/fs/) | FAT32, long filenames, and the `/tmp` wrapper; memory files are lost at restart and never written to disk |
| [process/](../kernel/x64/src/process/) | Process memory, allocation, and page mapping |
| [sched.rs](../kernel/shared/src/sched.rs) | Shared scheduler for kernel threads and processes; [sched/mod.rs](../kernel/x64/src/sched/mod.rs) performs its switches on the PC |
| [modules/](../kernel/x64/src/modules/) | Module validation, loading, and lifecycle |
| [program/](../kernel/x64/src/program/) | ELF64 executable loading |
| [shell.rs](../kernel/x64/src/shell.rs) | Rust kernel shell and `K>` prompt |

## Faults and panics

Every report goes to the serial port and the VGA console, and includes the exception name, vector, error code, instruction address, and, for page faults, the accessed address.

| Event | Result |
| --- | --- |
| CPU exception in user mode | The process ends with exit status `139` (`EXIT_FAULT`). The kernel and other processes continue. |
| CPU exception in kernel mode | The kernel reports it and halts. |
| Double fault, NMI, or machine check | The kernel reports it and halts, whatever was running. Double faults use a separate stack so that a bad stack pointer can still be reported. |
| Rust panic in the kernel | The message and source location are printed, then the kernel halts. |

For example, a user program that reads address zero prints:

```text
Process 3 stopped: page fault (vector 14, error 0x5) at 0x400100, address 0x0
```

Exit, fault, and kill all release the same resources: graphics ownership, sockets, and terminals immediately, and memory once the process is reaped. A process that nobody waited for is reaped automatically after its parent has ended, when the next process starts. Processes started from the kernel shell are kept until `waitall`.

RAM keeps its contents across a warm reset and the loader fills only the raw 512 KiB image, so `_start` must clear BSS before any Rust code runs. The [linker script](../kernel/x64/linker.ld) fails the build if BSS leaves less than 128 KiB for the boot stack.

`make qemu-regression` checks fault containment, that idle web and telnet clients do not block others, cleanup after killing the web server, and the warm reset in headless QEMU, using a copy of `mantoshdd.img`. Set `QEMU_DISK` to use another image. The image must contain current programs.

## Memory and allocation

At boot, the kernel gives all usable memory from the E820 records of stage 2 to the shared [block allocator](../kernel/shared/src/blocks.rs), without reserved ranges. Programs, page tables, kernel stacks and the tables of processes and threads come from there, in blocks of one, two or four pages, and go back when they are no longer needed. A complete permission audit remains later work.

The legacy C++ `MemoryManager` described in the [pre-kernel guide](pre-kernel.md#memory-and-allocator-role) is separate and is not the Rust kernel's allocator.

## Shell and timer

The Rust [shell.rs](../kernel/x64/src/shell.rs) implements the `K>` kernel shell and its process, desktop, filesystem, and module commands. The Rust [timer.rs](../kernel/x64/src/drivers/timer.rs) configures a 100 Hz PIT tick counter. The older C++ shell and approximately 10 kHz busy-wait timer belong to the [pre-kernel](pre-kernel.md), not this runtime kernel.

For the complete boot sequence, see [Boot process and disk layout](boot.md). For the planned Rust kernel architecture, see the [64-bit kernel plan](plan.md).
