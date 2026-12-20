# MantOS documentation

MantOS is a hobby x86 operating system. Its current boot path uses a 32-bit C++ loader to enter a minimal 64-bit Rust kernel, while retaining the original 32-bit kernel components.

These documents describe the current source tree. They distinguish implemented functionality from experimental or incomplete code.

## Documentation

- [Architecture](architecture.md): component responsibilities, memory layout, initialization order, and the build pipeline.
- [Kernel](kernel.md): kernel entry, initialization, object model, memory manager, shell, and timer.
- [Drivers](drivers.md): VGA screen, PS/2 keyboard, serial port, ATA/IDE disk support, and hardware ports.
- [Boot process and disk layout](boot.md): the MBR, FAT32 loading stages, protected-mode transition, and kernel entry.
- [Implemented features and limitations](implementation.md): a feature inventory, shell commands, debugging information, and known gaps.
- [64-bit kernel plan](plan.md): the planned boot, kernel, driver, filesystem, multithreading, module, and program-execution architecture and repository layout.
- [Processes and multithreading plan](process.md): the process model, private address spaces, unified scheduler, syscall ABI, validated eight-process milestone, and implementation phases.
- [Executables and user-program ABI plan](executables.md): the proposed static ELF64 profile, memory layout, startup and syscall contracts, SDK, and implementation phases.
- [Networking plan](network.md): the QEMU e1000, Ethernet, IPv4, ARP, TCP, socket syscall, HTTP-server, and telnet-shell implementation and remaining phases.
- [Graphics and window manager plan](graphics.md): the proposed 1920×1080 framebuffer, software renderer, input, compositor, and window-manager architecture.
- [Multiple-shell window manager plan](window-manager-plan.md): the implemented terminal windows, taskbar, keyboard routing, resizing, cleanup, and cursor-overlay design.
- [Programs](programs/index.md): guides for the desktop, shell, example applications, process tests, webserver, telnetd, mrustc, and shared user-program SDK.
- [HTML documentation viewer](http://127.0.0.1:8765/): dynamic navigation, search, Mermaid diagrams, and zoom controls.

## Documentation viewer

Start the local Python service from WSL:

```sh
cd /mnt/c/Projects/MantOS/#documentation
python3 docs_service.py --host 127.0.0.1 --port 8765
```

Then open `http://127.0.0.1:8765/`. The viewer uses the Nightfall welcome-prototype layout with the mantis mark. The service reads the Markdown files on each request, and the viewer checks for changes every two seconds. Editing a Markdown file refreshes the current document automatically without a page reload; the **Refresh** button forces an immediate update. No static HTML regeneration is needed. Opening `viewer.html` directly through `file://` is not supported because browsers block dynamic local-file requests; use the HTTP service instead. Mermaid is bundled locally, and diagrams have zoom, reset, and enlarged-dialog controls.

## At a glance

| Area | Current implementation |
| --- | --- |
| CPU | 32-bit protected mode, GDT, IDT, exceptions 0–31, IRQs 32–47 |
| Storage | BIOS CHS bootloader reads, ATA/IDE PIO support, case-sensitive FAT32 long filenames with case-insensitive short-name fallback, and file writing |
| Display | 80×25 VGA text mode; double-buffered QEMU DISPI 1920×1080 framebuffer with a separate desktop process |
| Input | PS/2 keyboard with selectable English/German QWERTZ layouts and a mouse event queue |
| Memory | BIOS E820 map and a simple bump allocator |
| Time | PIT timer at approximately 10 kHz with busy-wait sleep |
| Diagnostics | COM1 serial port at 38400 baud, 8N1 |
| Shell | `K>` kernel shell and `msh>` user shell with filesystem, editor, process, layout, and desktop commands |

## Quick start

The normal build and run path is WSL with QEMU. The disk image must already contain an active FAT32 partition starting at sector 2048.

```sh
cd /mnt/c/Projects/MantOS
bash run.sh
```

[run.sh](../run.sh) checks for `mantoshdd.img` and executes `make runMant`. The Makefile mounts the partition to copy the boot files, so WSL root access or an interactive `sudo` password may be required. See [the repository README](../README.md) for toolchain details.

## Source map

| Path | Purpose |
| --- | --- |
| [boot/](../boot/) | BIOS bootloader stages, FAT loading, GDT, protected-mode switch, and kernel entry assembly |
| [kernel/](../kernel/) | Kernel initialization, singleton objects, shell, memory manager, and timer |
| [cpu/](../cpu/) | GDT/IDT, interrupt stubs and dispatch, and port I/O |
| [drivers/](../drivers/) | VGA screen, PS/2 keyboard, serial port, and ATA/IDE disk support |
| [libc/](../libc/) | Freestanding memory, string, formatting, and C++ runtime helpers |
| [programs/](../programs/) | User-mode desktop, shell, examples, process tests, `top` monitor, and SDK; see [program guides](programs/index.md) |

Files such as `boot/bootsect.asm`, `boot/bootsect_hello.asm`, `cpu/interrupt.asm`, `kernel/kernelold.c`, and `drivers/hdd.c` are legacy or unused by the current Makefile build.
