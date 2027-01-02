# MantOS

MantOS is a hobby operating system for two machines: the PC (x86-64) and the Raspberry Pi 1 Model B+ (ARMv6). Both run the same kernel logic, written in Rust, and the same programs. A port to the [Samsung Galaxy Tab S](%23documentation/galaxy-tab.md) uses the same kernel, too.

## Features

| | PC | Raspberry Pi 1 B+ |
| --- | --- | --- |
| Programs in private memory, as many as fit | yes | yes, 1,000 at once on the board |
| Web server, shell over telnet, files with `curl`, DNS, `ping`, fetch/SDK HTTP API | yes | SDK API; `fetch` only in the Wi-Fi HTTP trial |
| Network address from DHCP | yes | optional |
| Files | FAT32 disk, and `/tmp` in memory | part of the kernel image, and `/tmp` in memory |
| Screen | text console, and a desktop with windows | status or a shell on a small 240×240 display, kernel messages over HDMI |
| Input | PS/2 keyboard and mouse | USB keyboard; a USB mouse is not tested on the board |
| Settings and programs that start after boot, in `/MantOS/conf` | yes | yes, part of the kernel image |
| Modules that are restarted or replaced after a crash | yes | yes |
| Tested | in QEMU | on the real board |

Also on the PC: a text editor, a calculator, a task manager, a read-only Control Panel, and a small Rust compiler.

The [roadmap](%23documentation/roadmap.md) shows what comes next.

## Commands

The PC starts with the kernel shell (`K>`). `desktop` starts the desktop, and `msh` the MantOS shell. The [features page](%23documentation/implementation.md) lists all commands of the kernel shell, and the [msh guide](%23documentation/programs/msh.md) those of `msh`.

## Folders

```
boot/      Boot stages of the PC and the 32-bit C++ pre-kernel
kernel/    One kernel for two machines
  shared/  Everything that does not depend on hardware
  x64/     PC: startup, page tables, drivers
  arm/     Raspberry Pi: startup, page tables, drivers, test images
programs/  User programs and their SDK (git submodule)
tools/     Tests, image tools and tools for the board
```

## Requirements

- Linux (or WSL) with `make`, `nasm`, Python 3, mtools, and dosfstools
- The owner's `i386-elf` tools in `/usr/local/i386elfgcc/bin`, or Ubuntu `i686-linux-gnu` tools as fallback
- `qemu-system-x86_64` for emulated tests

`make copystuff` creates a missing `mantoshdd.img` without mounting it. An existing image is updated on a copy and atomically replaced; existing `/MantOS/conf` files and owner files are preserved. Change `CC`, `LD`, and `GDB` in the [Makefile](Makefile) if your toolchain is installed elsewhere.

## Building and running

`tools/build.py` builds the image of one machine into `builds/`, with the password from `MANTOS_PASSWORD` in `.env`. From Windows (`py`) it runs in WSL:

```sh
python3 tools/build.py pc        # builds/pc/mantoshdd.img
python3 tools/build.py pi        # builds/pi/system/, or --desktop, --selftest
python3 tools/build.py tablet    # builds/tablet/, or --selftest, --probe
```

Wi-Fi firmware is not part of the repository. [tools/build/proprietary](tools/build/proprietary/README.md) downloads it from its publishers into a local cache; `tablet --wifi` does that on its own.

The programs are in their own repository, [MantOS-programs](https://github.com/NeanderThaler/MantOS-programs). Clone with both:

```sh
git clone --recurse-submodules https://github.com/NeanderThaler/MantOS.git
```

In a clone or worktree which already exists, run `git submodule update --init`, also after pulling.

```sh
make runMant
```

This builds the boot files, the kernel and all programs, updates `mantoshdd.img` without mounting it, and starts QEMU. `tools/kernel_set.py` installs `/MantOS/kernel/current/kernel.sys` and `set.yml`, promoting a valid old `current` to `fallback`. From WSL, `bash run.sh` does the same. The [ARM guide](kernel/arm/rust/README.md) describes the images for the Raspberry Pi.

Other targets:

| Target           | Description                                         |
|------------------|-----------------------------------------------------|
| `runDebug`       | Build pre-kernel `kernel.elf` and attach GDB to QEMU |
| `arm-build`      | Build the [ARMv6 Rust smoke object and separate firmware candidate](kernel/arm/rust/README.md) locally |
| `arm-check`      | Check the reference probe, raw Rust entry, ABI and Raspberry Pi tools locally; no board access |
| `arm-ethernet-check` | Test the B+ USB/Ethernet stack and diagnostic beacon locally using simulated peripherals and loopback |
| `arm-ethernet` | Build a separate [configured Ethernet image](kernel/arm/rust/README.md) without staging or booting it |
| `qemu-regression` | Boot a copy of the disk image in headless QEMU; check recovery from a faulting program, idle network clients, a killed service, and a warm reset |
| `mountImage`     | Mount the image partition at `/mnt/mantosHD`        |
| `umountImage`    | Unmount the image                                   |
| `emptyDiskImage` | Create an empty 135 MB raw disk image               |
| `clean`          | Remove build artifacts                              |

### Host tests and CI

From the repository root, run `tools/run_tests.sh` for all host tests and build checks, or pass `unit`, `pc-build`, `pi-build`, and/or `docs` to select parts. The script needs stable Rust with the `x86_64-unknown-linux-gnu` and `x86_64-unknown-none` targets, `nightly-2026-12-01` with `rust-src`, a host C linker, and `make`, `nasm`, `binutils`, and `binutils-arm-linux-gnueabihf` for the respective builds. It continues after failures and does not run QEMU or require hardware.

The [GitHub tests workflow](.github/workflows/tests.yml) runs those same script parts in parallel unit, PC-build, Pi-build, and documentation jobs for every pull request and every change of `master`. It can also be started by hand.

To run with Bochs instead, use [bochs.cfg](bochs.cfg):

```sh
bochs -f bochs.cfg
```

## Documentation

Start with the [overview](%23documentation/index.md). For reading in the browser, with search and diagrams, start the [viewer](%23documentation/viewer/docs_service.py) and open `http://127.0.0.1:8766/`:

```sh
python3 ./#documentation/viewer/docs_service.py --port 8766
```

On Windows, use `py ".\#documentation\viewer\docs_service.py" --port 8766`.

## Limits

- The PC pre-kernel supports FAT32 kernel sets, but not modules or the `next` set. Its remaining image limit is the kernel/BSS window below `0x2E0000`, checked against E820; the legacy fixed slot remains only a 512 KiB recovery path. See [Real-PC readiness and safety](%23documentation/boot.md#real-pc-readiness-and-safety) for the single recorded real-PC run, QEMU-only features, and storage safety boundaries.
- The shell over telnet and the file server need the [system password](%23documentation/settings.md#system-password), but nothing is encrypted. Do not make them reachable from outside of your own network.
