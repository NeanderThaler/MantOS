# Implementation

This page describes the features and commands in the current source. The
[architecture guide](architecture.md) explains the boot and memory layout. The
[roadmap](roadmap.md) describes later work.

## Features of the three machines

| Feature | PC (x86-64) | Raspberry Pi 1 B+ (ARMv6) | Galaxy Tab S (ARMv7-A) |
| --- | --- | --- | --- |
| Boot | 64-bit Rust kernel after the 32-bit pre-kernel | ARM Rust kernel as firmware, started once from Linux | The same ARM kernel in the recovery partition |
| Processes | Shared scheduler and private page tables | The same, with the ARM MMU | As on the Pi |
| Files | FAT32 boot disk and writable FAT32 USB volumes under `/usb` | Files of the kernel image; one writable FAT32 USB stick at `/usb` | Files of the kernel image; the microSD card at `/sd` (FAT32 read/write; FAT16 and exFAT read-only) |
| Files in memory | `/tmp`, empty after a restart | The same | `/tmp`; also files saved elsewhere in the image, until a restart |
| Storage drivers | ATA/IDE PIO; USB/SATA BIOS boot with a RAM disk snapshot; USB mass storage | USB mass storage; the SD card only in separate log images | microSD controller |
| Network | e1000 or Realtek; ARP, IPv4, TCP, UDP, DHCP, and DNS settings | USB Ethernet (a serial link in QEMU) with the same shared stack | Wi-Fi with WPA2-PSK and the same shared stack; needs the chip's firmware |
| Graphics | DISPI or VESA framebuffer and user-mode desktop | ST7789 display with `status` or a shell; kernel messages over HDMI | 2560×1600 panel with the 2D accelerator and the desktop |
| Input | PS/2 keyboard and mouse; USB keyboards and mice on xHCI | USB keyboards and mice, also behind the hub | Touch, on-screen keyboard and buttons |
| Shells | `K>` kernel shell and user-mode `msh` | `msh` over telnet, and with a USB keyboard on the small display | `msh` over telnet, over the USB cable and in the desktop |
| Settings | YAML files in `/MantOS/conf` on the disk | The same files, part of the kernel image | As on the Pi, but the programs which start are fixed |
| Modules | [Module manager](modules.md) with fallback versions | The same | Not started |
| New kernel from inside MantOS | `kernel install` and `kernel reload` | No | `kernel install` and `kernel reload` |
| Compiler | `mrustc` sample program | Not included in the system image | Not included |

Telnet and the file server start only with a
[system password](settings.md#system-password). The tablet's hardware and its
limits are in [galaxy-tab.md](galaxy-tab.md).

The 32-bit [pre-kernel](pre-kernel.md) only loads the runtime kernel; it has no
shell of its own.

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
| `usb` | Report what the USB controller found |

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
The existing shared, x64, and ARM host-test commands use a per-command Cargo
workspace wrapper to deny Rust warnings only in `mantos-core`, `mantos64`, and
`mantos-arm-smoke`; dependencies, programs, firmware and image builds, normal
developer builds, and other configurations keep their usual warning behavior.

From the repository root, run the complete host-side suite with:

```sh
bash tools/run_tests.sh
```

Pass `unit`, `pc-build`, `pi-build`, or `docs` to select parts. The script runs
shared, x64, ARM, and test-bearing program crates, PC, Pi and tablet image
builds,
syscall and documentation checks, and hardware-independent Python tests. ARM
host tests use an isolated source copy without firmware binaries. QEMU and
physical-hardware tests are separate. The [tests workflow](../.github/workflows/tests.yml)
runs the same script.

## Emulated CI tests

`make copystuff` now calls `tools/misc/make_disk.py` instead of mounting a disk. The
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

- **Storage:** the ATA/IDE driver is only tested in QEMU, not on a real PC.
  The Pi mounts one FAT32 USB partition at `/usb`; a physical stick is not
  tested on the board. PC USB writes require a device that accepts cache
  synchronization and are verified in QEMU only. The tablet supports normal
  FAT32 filesystem writes on its card; raw sector writes remain limited to
  files prepared for the log and for kernels.
- **Memory:** the Rust allocators use the E820 map, the device tree or, on the
  tablet, a fixed map, and reserve kernel and device ranges.
- **CPU state:** stage 2 of the PC enables A20; the pre-kernel relies on it. The
  Rust PC kernel uses paging; the ARM kernel uses the MMU and caches.
- **Compiler:** `mrustc` supports a small Rust subset and is not full `rustc`.
  It is only on the PC.
- **Execution:** the system is single-CPU. Console and driver locking is not
  complete. All targets apply ELF segment permissions to user pages and
  syscall buffer accesses.
- **Input:** a USB mouse is not tested on the Pi board.
- **Lifetime:** the Pi system image uses a watchdog time limit and the tablet
  image returns to LineageOS after a time; files in memory are lost at a restart.
  Files on a mounted USB stick persist. Board trials have separate recovery rules.
- **Bootloader:** stage 1 and stage 2 need extended BIOS disk reads and FAT32.
