# Implementation

This page describes the features and commands in the current source. The
[architecture guide](architecture.md) explains the boot and memory layout. The
[roadmap](roadmap.md) describes later work.

## Features on both machines

| Feature | PC (x86-64) | Raspberry Pi 1 B+ (ARMv6) |
| --- | --- | --- |
| Boot | 64-bit Rust kernel after the 32-bit pre-kernel | ARMv6 Rust firmware |
| Processes | Shared scheduler and private page tables | Shared scheduler, ARM MMU, and RAM programs |
| Files | FAT32 reads and writes | Kernel image and `/tmp` in memory; one FAT32 USB stick at `/usb` |
| Files in memory | `/tmp`, empty after a restart | `/tmp`, empty after a restart |
| Network | e1000, ARP, IPv4, TCP, UDP, DHCP, and DNS settings | USB Ethernet or serial link with the same shared stack |
| Graphics | DISPI framebuffer and user-mode desktop | ST7789 display with `status` or a shell; kernel messages over HDMI |
| Input | PS/2 keyboard and mouse | USB keyboards and mice, also behind the hub |
| Shells | `K>` kernel shell and user-mode `msh` | `msh` over telnet, and with a USB keyboard on the small display |
| Settings | YAML files in `/MantOS/conf` on the disk | The same files, part of the kernel image |
| Modules | [Module manager](modules.md) with fallback versions | The same |
| Storage | ATA/IDE and native SATA/AHCI; USB boot with a volatile RAM disk snapshot | USB FAT32 at `/usb`; separate SD log images exist |
| Compiler | `mrustc` sample program | Not included in the system image |

The 32-bit pre-kernel's protected mode, legacy GDT and IDT, old drivers, bump
allocator, `cls` and `meminfo` commands, and approximately 10 kHz timer are
described in [pre-kernel.md](pre-kernel.md); they are not the runtime kernel.

## Kernel shell

The Rust [shell](../kernel/x64/src/shell.rs) uses the `K>` prompt. Commands are
case-sensitive. The command buffer is 256 bytes. It accepts printable characters,
backspace, and Enter. An unrecognized nonempty command prints `Unknown command`.

| Command | Behavior |
| --- | --- |
| `spawn <path>` | Start a program in the background and print its PID |
| `run <path>` | Run a program and wait for it to exit |
| `msh` | Start the user-mode MantOS Shell and wait |
| `desktop` | Start the desktop program without blocking the shell; reject a duplicate |
| `ps` | List process IDs and states |
| `layout` | Reload the keyboard configuration and report the keyboard layout |

The [MantOS Shell guide](programs/msh.md) lists the user shell commands.
`msh` provides file navigation, program execution, `spawn`, `wait`, `ps`,
`kill`, the console editor, and keyboard-layout selection. Its default search
path is `/bin`.

## Diagnostics and debugging

The PC writes diagnostic text to COM1 and VGA. `runMant` redirects COM1 to a
log file. The Rust kernel writes `K6` at startup. Boot, filesystem, timer,
and network checks also write short serial markers; see
[main.rs](../kernel/x64/src/main.rs).

`runDebug` starts QEMU paused with a GDB server on port 1234 and loads the
32-bit pre-kernel symbols from its ELF image. It does not attach Rust kernel
symbols. `qemu-regression` runs the PC regression script with `QEMU_DISK`; the
disk must contain current programs. See the [Makefile](../Makefile) for the
commands.

Pi emulation checks use the `arm-*-check` targets in the
[Makefile](../Makefile). Board recovery, image staging, and diagnostic records
are described in [raspberry-pi.md](raspberry-pi.md#how-to-do-a-run).

## Host-side Rust tests

From [kernel/x64](../kernel/x64/), [programs/desktop](../programs/desktop/), or
[programs/msh](../programs/msh/) in WSL, run:

```sh
cargo test --target x86_64-unknown-linux-gnu
```

A host C toolchain is needed for crates that link hosted tests. The hosted entry
shims are not used by the freestanding `x86_64-unknown-none` release build.

From the repository root, run the complete host-side suite with:

```sh
bash tools/run_tests.sh
```

Pass `unit`, `pc-build`, `pi-build`, or `docs` to select parts. The script runs
shared, x64, ARM, and test-bearing program crates, PC and Pi image builds,
syscall and documentation checks, and hardware-independent Python tests. ARM
host tests use an isolated source copy without firmware binaries. QEMU and
physical-hardware tests are separate. The [tests workflow](../.github/workflows/tests.yml)
runs the same script.

## Emulated CI tests

`make copystuff` now calls `tools/make_disk.py` instead of mounting a disk. The
script creates a 64 MiB raw image with an MBR and one FAT32 partition at sector
2048, then installs the boot stages, kernel set, programs, settings, web files,
and wallpapers with mtools. It builds missing prerequisites with the existing
Make targets. An existing image is updated on a copy and atomically replaced;
existing `/MantOS/conf` files and owner files are preserved. `tools/pc_disk_manifest.json`
is the single list of program and file inputs. No root, loop device, or mount is needed.

The checks skill accepts `pc-boot`, `pc-regression`, and `pc-http` for separate
PC QEMU runs, and `pi-display`, `pi-system`, `pi-storage`, and `pi-network` for
the Pi checks. GitHub runs these as independent jobs with a 15-minute limit.
If no image is supplied, the PC modes create one from the current build. Failure
logs and available QEMU screenshots are retained as workflow artifacts for seven
days. They run on Ubuntu 26.04, because the QEMU of 24.04 does not emulate the bus
of the small display.

## Known limits

- **Storage:** the ATA/IDE driver is only tested in QEMU, not on a real PC. FAT32 writes support existing files, new
  8.3 files, folders and deletion in existing directories. The Pi system image mounts one FAT32 USB partition at `/usb`; physical-stick behavior is not tested.
- **Memory:** the legacy 32-bit `free()` is a no-op. The Rust allocators use
  E820 or the device-tree memory map and reserve kernel and device ranges.
- **CPU state:** the pre-kernel does not explicitly enable A20. The Rust PC
  kernel does use paging; the Pi kernel uses the ARM MMU and caches.
- **Compiler:** `mrustc` supports a small Rust subset and is not full `rustc`.
  It is not included in the Pi system image.
- **Execution:** the system is single-CPU. Console and driver locking is not
  complete. Both targets apply ELF segment permissions to user pages and
  syscall buffer accesses.
- **Pi input:** the HID decoder and queues are present, but the system image
  does not provide an end-to-end local USB keyboard service.
- **Pi lifetime:** the system image uses a watchdog time limit, and its memory files are lost at a restart. Files on a mounted USB stick persist. Board trials have separate recovery rules.
- **Bootloader portability:** stage 1 uses CHS reads and a fixed load size.
  Stage 2 FAT32 cluster handling is experimental.
- **Legacy files:** some old sources are excluded from the current build. See
  [pre-kernel.md](pre-kernel.md) for their role.