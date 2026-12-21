# Kernel

**Terminology:** `kernel` in this guide means the **64-bit Rust kernel** in `kernel64/`, which is the runtime kernel after the boot handoff. The 32-bit C++ `boot/kernelCpp` component is the [pre-kernel/intermediary](pre-kernel.md), not the runtime kernel.

## Entry and handoff

The BIOS stages and protected-mode stub load the pre-kernel. The pre-kernel's C++ `kernel_main()` reads the raw Rust image from LBA 1, prepares paging, enters long mode, and jumps to the Rust `_start` entry. It does not return.

The Rust [entry.asm](../kernel64/src/arch/x86_64/entry.asm) sets the stack pointer to `0x200000` and calls the Rust `kernel_main()` in [main.rs](../kernel64/src/main.rs). The Rust kernel then owns runtime initialization, scheduling, drivers, filesystem access, modules, and user processes.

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
| [main.rs](../kernel64/src/main.rs) | Rust entry function and high-level initialization |
| [entry.asm](../kernel64/src/arch/x86_64/entry.asm) | 64-bit stack setup, `_start`, and interrupt/context assembly |
| [arch/x86_64/idt.rs](../kernel64/src/arch/x86_64/idt.rs) | 64-bit IDT, PIC remapping, and IRQ dispatch |
| [drivers/](../kernel64/src/drivers/) | Rust hardware drivers and driver registry |
| [fs/](../kernel64/src/fs/) | FAT32 and long-filename support |
| [process/](../kernel64/src/process/) | Process memory, allocation, and page mapping |
| [sched/mod.rs](../kernel64/src/sched/mod.rs) | Unified kernel-thread and user-process scheduler |
| [modules/](../kernel64/src/modules/) | Module validation, loading, and lifecycle |
| [program/](../kernel64/src/program/) | ELF64 executable loading |
| [shell.rs](../kernel64/src/shell.rs) | Rust kernel shell and `K>` prompt |

## Memory and allocation

The Rust process allocator reads the E820 records saved by stage 2 and allocates reusable process slots while excluding reserved ranges. The Rust physical-memory code provides checked page mapping for those slots. A general-purpose physical-page allocator and complete permission audit remain later work.

The legacy C++ `MemoryManager` described in the [pre-kernel guide](pre-kernel.md#memory-and-allocator-role) is separate and is not the Rust kernel's allocator.

## Shell and timer

The Rust [shell.rs](../kernel64/src/shell.rs) implements the `K>` kernel shell and its process, desktop, filesystem, and module commands. The Rust [timer.rs](../kernel64/src/drivers/timer.rs) configures a 100 Hz PIT tick counter. The older C++ shell and approximately 10 kHz busy-wait timer belong to the [pre-kernel](pre-kernel.md), not this runtime kernel.

For the complete boot sequence, see [Boot process and disk layout](boot.md). For the planned Rust kernel architecture, see the [64-bit kernel plan](plan.md).
