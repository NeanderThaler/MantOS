# Kernel

Here, `kernel` means the 64-bit Rust runtime kernel in
[kernel/x64](../kernel/x64/). The 32-bit C++ code in
[boot/kernelCpp](../boot/kernelCpp/) is the [pre-kernel](pre-kernel.md). The
[architecture guide](architecture.md) describes the complete boot chain.

## Entry and initialization

The pre-kernel reads the validated Rust image from the selected kernel set, builds paging, and enters
long mode. The Rust [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) sets
`RSP` to `0x300000`, clears BSS, and calls `kernel_main()` in
[main.rs](../kernel/x64/src/main.rs). The pre-kernel does not return.

The Rust initialization performs these steps:

1. Initializes serial and VGA output and writes the `K6` boot marker.
2. Reads the E820 map, validates the network DMA window, and initializes the
   physical allocator and direct map.
3. Initializes the user TSS, IDT, timer, keyboard, mouse, and framebuffer.
4. Initializes the e1000 network adapter when it is available.
5. Checks ATA and FAT32 and reloads the keyboard layout.
6. Starts the kernel shell thread and enters the shared scheduler.

See [Processes and threads](process.md) for scheduling and address spaces, and
[Drivers](drivers.md) for the hardware inventory.

## Source map

| File or folder | Responsibility |
| --- | --- |
| [main.rs](../kernel/x64/src/main.rs) | Runtime entry and high-level initialization |
| [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) | Boot stack, BSS clearing, interrupts, and context assembly |
| [arch/x86_64/](../kernel/x64/src/arch/x86_64/) | IDT, exceptions, syscalls, and user-mode transitions |
| [fault.rs](../kernel/x64/src/fault.rs) | Panic reporting and fatal halt |
| [drivers/](../kernel/x64/src/drivers/) | PC hardware drivers |
| [fs/](../kernel/x64/src/fs/) and [fat32.rs](../kernel/shared/src/fat32.rs) | FAT32 mounting, files, and directories |
| [process/](../kernel/x64/src/process/) | Process memory, allocation, and page mapping |
| [sched/mod.rs](../kernel/x64/src/sched/mod.rs) | What the PC adds to the shared threads: stacks, page tables, the switch |
| [shared sched.rs](../kernel/shared/src/sched.rs) | Scheduler rules shared with the Pi |
| [shared switching.rs](../kernel/shared/src/switching.rs) | Starting, switching and ending threads, shared with the Pi |
| [program/](../kernel/x64/src/program/) | Executable loading support |
| [net/](../kernel/x64/src/net/) | PC network adapter and shared-stack integration |
| [shell.rs](../kernel/x64/src/shell.rs) | Rust kernel shell and `K>` prompt |

## Static stack-frame report

Run `make pc-stack-report` to build the final PC kernel binary with the normal
Cargo release configuration and print functions whose LLVM static frame is
strictly larger than 4096 bytes. Cargo artifacts and the stack report use an
isolated temporary directory, but Make can create its usual `entry.o`
prerequisite. Default `kernel64_image` build flags and artifacts are unchanged.
The report requires multiple final-codegen function records. Symbol names can be
mangled.

Each number is one function's static frame, not its total stack depth. Calls,
interrupt handlers, dynamic stack allocations, and the boot stack are not added
together, so the report does not prove that the reserved stack is sufficient.
Functions with dynamic frames are excluded because their size is not static.

## Faults and panics

Reports go to serial and VGA output. They include the exception name, vector,
error code, and instruction address. Page faults also include the accessed
address.

| Event | Result |
| --- | --- |
| CPU exception in user mode | The process ends with status 139 (`EXIT_FAULT`). Other processes continue. |
| CPU exception in kernel mode | The kernel reports it and halts. |
| Double fault, NMI, or machine check | The kernel reports it and halts. |
| Rust panic | The message and source location are printed, then the kernel halts. |

A user page fault can instead add a stack page when the fault is in the allowed
stack range. Exit, fault, and kill release graphics ownership, sockets, and
terminals immediately. Process memory is released after the thread stops.

RAM can survive a warm reset. The loader fills the raw image and the kernel clears BSS, so
`_start` clears BSS before Rust code runs. The [linker script](../kernel/x64/linker.ld)
requires BSS to end at or below `0x2E0000`, below the user image;
the boot stack reservation is `0x2E0000`–`0x300000`.

## Memory and allocation

The [PC physical allocator](../kernel/x64/src/process/physical.rs) consumes the
E820 map from stage 2. It reserves boot data, the kernel and its page tables,
the graphics back buffer, and memory outside the direct map. The
shared [block allocator](../kernel/shared/src/blocks.rs) allocates blocks of one,
two, or four 4 KiB pages and coalesces freed neighbors.

Programs, page tables, kernel stacks, and process-table chunks come from this
allocator. ELF `PF_W` and `PF_X` flags protect PC user pages: code and read-only
data are not writable, while data, stack, heap, and shared pages are not
executable. The pre-kernel enables `EFER.NXE`; a forbidden access ends only the
program. The pre-kernel reserves a stack at `0x03000000`; it does not provide
a runtime allocator for the Rust kernel.

## Shell and timer

The Rust [shell.rs](../kernel/x64/src/shell.rs) implements the `K>` prompt and
its process, desktop, and layout commands. The current command list is
in [implementation.md](implementation.md#kernel-shell). The
[timer driver](../kernel/x64/src/drivers/timer.rs) configures a 100 Hz PIT tick.
The older C++ shell and approximately 10 kHz busy-wait timer belong to the
[pre-kernel](pre-kernel.md).

## Files

Programs and the kernel use one file system: the FAT32 disk, and
[memory_files.rs](../kernel/shared/src/memory_files.rs) for `/tmp`. Files in
`/tmp` take single pages from the allocator, at most a quarter of all memory, and
are lost at a restart. A new version of a file is complete before it replaces the
old one. `/tmp` also works without a disk.

### FAT32 and ATA measurements

The PC keeps one active FAT sector in memory and uses bounded ATA run transfers
for neighbouring data sectors. A sequential-read cursor avoids walking the whole
FAT chain again for each chunk. There is no block cache: it improved folder
listing and desktop startup by less than 20% in the measurement.

Only the active FAT is read. A dirty sector is written to every FAT copy; the
active entry's reserved high four bits are preserved, while differing bits in
inactive copies are overwritten. Data and FAT writes are flushed before the
directory commit, and old clusters are freed afterward. Thus a power loss still
leaves the old or the new file, with at most leaked clusters.

QEMU measurements used the check disk, 40 files of 100 bytes, and verified 1 MiB
files. Each cell gives seconds / transferred bytes / operations / flushes:

| Workload | Before | Simplified + cache | Final, no cache |
| --- | --- | --- | --- |
| List 40 files | 0.017 / 6,656 B / 13 reads / 0 | 0.007 / 2,560 B / 5 reads / 0 | 0.008 / 3,584 B / 7 reads / 0 |
| Start `/bin/desktop` | 0.801 / 524,800 B / 1,025 reads / 0 | 0.380 / 126,464 B / 247 reads / 0 | 0.431 / 187,904 B / 367 reads / 0 |
| Read 1 MiB | 10.585 / 6,986,752 B / 13,646 reads / 0 | 1.151 / 1,108,480 B / 2,165 reads / 0 | 1.423 / 3,204,096 B / 6,258 reads / 0 |
| Write 1 MiB | 14.826 / 3,146,240 B / 6,145 writes / 2 | 0.564 / 1,102,336 B / 2,153 writes / 2 | 0.614 / 1,105,408 B / 2,159 writes / 2 |
| Write 40 × 100 bytes | 3.506 / 89,600 B / 175 writes / 86 | 0.405 / 89,600 B / 175 writes / 89 | 0.825 / 89,600 B / 175 writes / 89 |
| Append 200 KiB to 100 bytes | 0.668 / — / 1,206 writes / — | Not measured | 0.100 / 217,088 B / 424 writes / 2 |

The append time is its calibrated TSC guard, excluding simulated keyboard input;
its 204,900-byte result passed `verify-ok`. A separate TSC probe measured the
largest 1 MiB write interrupt guard at 1,608,031,118 cycles, about 0.405 s after
calibration. Earlier calibrated guards were 14.4 s before and 2.1 s with the first
version. Since then, a file operation only keeps other threads out and leaves
interrupts on, so the clock and the keyboard go on; see [process.md](process.md).
ATA remains QEMU-tested, not physically validated.

For the boot sequence and disk layout, see [Boot process and disk layout](boot.md).
For the whole system, see [Architecture](architecture.md).

## Reload

`kernel reload FILE [SHA256]` starts another kernel without a reset. [kernel_reload.rs](../kernel/x64/src/kernel_reload.rs) reads the file into memory and checks the digest, when one is given, the size and the end mark. An image which starts with the offset of its end mark must also end there. It then flushes the disk, leaves a graphics mode, masks the interrupt controllers, halts the USB controller and forbids every PCI device but the bridges to access memory. A short piece of code in low memory (`reload_trampoline` in [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm)) copies the image to 1 MiB, rebuilds the page tables of the pre-kernel and jumps into it.

- All programs end. Startup programs and modules start again as after a restart.
- Nothing is written to the disk. After a reset the installed kernel starts. To keep a kernel, use `kernel install`.
- A fault of the new kernel in its first seconds resets the PC.
- On a supported chipset, a hang after the watchdog is armed resets the PC after about 40 seconds, and the installed one starts. Without one, a manual reset is needed. See below.
- It is refused while an installed update waits for its trial.
- The log of the new kernel says `(started by reload)`.
- The opt-in `tools/qemu/qemu_regression.py --only timing` check compares host time from each telnet `msh` command until a fresh telnet shell answers `pwd`. The reload leg requires the serial `(started by reload)` marker; the restart leg requires `boot: memory checkpoint` and rejects the reload marker. It uses the regression fixture and is not part of the default QEMU test.
- A RAM disk (BIOS start) keeps its files across a reload. `kernel install` is refused there, and no update state survives a reset: the next reset starts the BIOS-provided RAM-disk image again, not an installed fallback. This reset behavior follows from the source and is not covered by the reload QEMU test.

### Watchdog

[tco.rs](../kernel/x64/src/drivers/tco.rs) drives the TCO watchdog of Intel's ICH9 (QEMU with `-machine q35 -global ICH9-LPC.noreboot=false`) and 8 series chipsets (the PC of #142). It is armed before `kernel reload` and in `watch()` during an installed trial, after memory and device initialization. It is stopped when the new kernel confirms itself, 5 seconds after its scheduler starts. Each timer interval is 20 seconds; the PC resets when it has run out twice, after about 40 seconds.

- `tools/qemu/qemu_regression.py` tests two successful reloads and, on q35 with `ICH9-LPC.noreboot=false`, a reloaded image that halts with interrupts off. The watchdog resets it and the installed kernel starts. This is QEMU evidence, not evidence from a physical 8 series PC.
- `tools/qemu/pc_boot_qemu_test.py` tests installed trials, including a candidate that hangs before `watch()` on the default PC machine. That case needs a manual reset; the test stops the hung VM and starts it again, and the next boot starts the previous active kernel. A supported watchdog cannot cover a hang before `watch()`.
- Without a supported chipset, or if the board forbids the reset, `arm()` returns false. The kernel says `boot: no watchdog`, and a hanging kernel needs the reset button. There is no software fallback.
- The regular 100 Hz PIT timer interrupt does not cover a CPU hang with interrupts off. The independent TCO watchdog does; the q35 reload test uses exactly this case.
- A hang after the confirmation is not noticed. By source inspection, a kernel without this driver, reloaded by one with it, is still reset after 40 seconds because the old watchdog remains armed; this case is not in the QEMU tests.

To try a new kernel on a running PC: send the file to `/tmp` with the file server, then `kernel reload /tmp/kernel.bin`.

## Known limits

- The ATA/IDE driver is only tested in QEMU, not on a real PC.
- Console and driver ownership is not a complete locking system. See
  [implementation.md](implementation.md#known-limits).