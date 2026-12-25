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
| [sched/mod.rs](../kernel/x64/src/sched/mod.rs) | PC context switches for the shared scheduler |
| [shared sched.rs](../kernel/shared/src/sched.rs) | Scheduler rules shared with the Pi |
| [program/](../kernel/x64/src/program/) | Executable loading support |
| [net/](../kernel/x64/src/net/) | PC network adapter and shared-stack integration |
| [shell.rs](../kernel/x64/src/shell.rs) | Rust kernel shell and `K>` prompt |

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

## Watchdog progress monitor

The hardware-independent [progress monitor](../kernel/shared/src/watchdog.rs)
tracks a boot trial's last heartbeat, deadline expiry, and confirmation. The PC
adapter in [watchdog.rs](../kernel/x64/src/watchdog.rs) starts it from
`InitStage::Watchdog` after `timer::init()` for candidate kernels. It records
explicit boot and confirmation heartbeats and checks the deadline before the
existing filesystem/program success gates confirm a trial. The timeout is 30
seconds of `timer::clock_us()`. Calls are serialized with interrupts disabled.
An expired or uninitialized monitor never sets `CONFIRMED`. The existing
filesystem/program failure branch still calls `process::restart()`; deadline
expiry only reports and returns without resetting or selecting a kernel. The
trial record therefore remains unchanged. On the next boot, the pre-kernel's
existing rollback selection starts the active kernel (fallback if necessary),
and the returned-kernel path records the rollback instead of retrying the
candidate automatically. An initialization failure stops PC initialization;
without a monitor, confirmation is denied.

The shared [watchdog.rs](../kernel/shared/src/watchdog.rs) also contains a
host-tested `FallbackController` for a future independent device. Only its
`IndependentWatchdog` device-timeout input requests `Rollback`; the rollback
callback is one-shot and cannot be cancelled by later confirmation. Confirmation
disarms future decisions, stable kernels and the software-only monitor never
request a reset. The PC `PcFallback<D>` adapter connects that policy to an
injected rollback callback representing the existing `kernel_update` trial
path; its host tests use a mock device and count exactly one callback. No device
is instantiated and no new reset is wired. A concrete driver must provide the
`IndependentWatchdog` implementation and a validated callback to the existing
`process::restart()` rollback path before this adapter can be enabled.
The host-testable `BootProgress::take_timeout()` boundary reports one rollback
request when the software deadline expires and never again afterwards.
Confirmation disarms it. It performs no clock read itself beyond the monitor,
performs no I/O, and has no caller in the PC kernel yet. It is not a timer
interrupt fallback and must not be described as one. A future caller needs a
validated reset/rollback callback; until then no reset is requested.

One targeted QEMU 10.2.1 `update-hang` run reached `boot: next update-hang` and
remained hung until the test terminated QEMU. No rollback or recovery boot
occurred without a manual reset; no second QEMU boot was run.

A normal PC has no universal watchdog interface that can be found safely by
probing ports. Chipset and firmware controllers need platform-specific PCI or
firmware discovery. The local QEMU 10.2.1 device list exposes two emulated
options, neither of which is a generic PC device:

- `i6300esb` is an Intel 6300ESB PCI watchdog. Its 16-byte MMIO BAR and PCI
  configuration registers implement two timer stages, keepalive/reload and an
  enable/disable lock. QEMU 10.2.1 does not deliver its stage-one interrupt;
  timeout action also depends on `-watchdog-action`. Discovery, BAR assignment,
  configuration, timeout, acknowledgement and disable-on-confirmation must be
  implemented and tested before use.
- `ib700` is an iBASE 700 ISA watchdog at fixed I/O ports `0x441` (disable on
  any write) and `0x443` (enable; the low nibble selects a 30 down to 0 second
  timeout in QEMU's model). This is QEMU-specific emulation, not evidence of a
  device on a normal PC.

The discrete [watchdog_pci.rs](../kernel/shared/src/watchdog_pci.rs) module is
a read-only discovery/parser API for the QEMU model. Its `PciConfig` reads a
256-byte in-memory configuration image; `discover_i6300esb` checks vendor
`0x8086`, device `0x25ab`, class `0x088000`, header type zero, and a 32-bit
memory BAR0. The result exposes the BAR base and the QEMU model's `0x10`-byte
MMIO span as model metadata, not as a BAR-size probe. The module performs no
MMIO/PIO access and does not arm, reset, or configure a timer interrupt. It is
intentionally not declared in `lib.rs` or called by the kernel in this slice;
a matching parser result is not a claim about physical hardware or a working
watchdog. The focused host tests are in
[tests/watchdog_pci.rs](../kernel/shared/tests/watchdog_pci.rs).

The same discrete module also provides an injected `PciConfigAccess` interface
for host-tested enumeration and assignment. `enumerate_i6300esb` scans BDFs,
reads a matching device's 256-byte configuration, and rejects ambiguous or
unsafe matches. `BarAllocator` reserves caller-supplied 32-bit MMIO windows and
allocates only aligned free ranges. `assign_i6300esb` probes BAR0, restores the
original value, and writes an assigned base only after successful allocation.
Every restore is read back and compared with the original value, and the final
assigned value is read back and compared as well. A failed restore verification
is unsafe and requires manual recovery inspection; it is never represented as a
guaranteed restoration. Read/write/restore/verification failures return no
assignment and release the temporary allocation. These operations use only the
injected access trait and in-memory mocks. They do not perform real PCI, MMIO,
or port I/O, arm/reset a watchdog, or prove the existence of physical hardware.
The module remains deliberately disconnected from productive kernel code in
this slice.

Discovery and assignment are separate from the later driver integration. A
driver still needs real platform PCI enumeration and access, timeout/acknowledgement
handling, disable-on-confirmation, and a validated rollback callback. In
particular, the investigated QEMU 10.2.1 implementation does not deliver the
i6300esb stage-one interrupt, and `-watchdog-action` determines the timeout
action. Neither fact is changed by this parser or by an in-memory assignment.

The PC kernel has no independent watchdog driver or device wiring yet. A driver
must define discovery, MMIO/PIO access, timeout and acknowledgement semantics,
and reset behavior, then be validated with the selected emulator and hardware.
No unvalidated reset or software timeout is wired as a hardware watchdog.

This adapter also starts only after the pre-kernel has entered the Rust kernel,
so it cannot cover an early candidate hang. A software progress check cannot
detect a CPU stopped with interrupts disabled, a hung interrupt handler, or a
timer that no longer advances. Those cases need an independent hardware or QEMU
watchdog; a timer-interrupt fallback could only cover hangs where progress
checks and the clock still run, and would still require a validated rollback.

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

## Known limits

- The ATA/IDE driver is only tested in QEMU, not on a real PC.
- Console and driver ownership is not a complete locking system. See
  [implementation.md](implementation.md#known-limits).