# Roadmap

**One MantOS for two machines:** the PC (x86-64) and the Raspberry Pi 1 Model B+ (ARMv6). A feature is finished when it works on both.

Tasks and their state are [issues on GitHub](https://github.com/NeanderThaler/MantOS/issues), grouped into milestones. Each milestone is one pull request into `master`. This page only gives the overview.

## Milestones

The table shows the order of work: milestone 5 comes after 8. The current state is in the [roadmap issue](https://github.com/NeanderThaler/MantOS/issues/95).

| Milestone | Content |
| --- | --- |
| [1](https://github.com/NeanderThaler/MantOS/pull/15): any number of programs, FAT32 and network | Programs are only limited by memory; one FAT32 driver; addresses from DHCP, names from DNS; files over the network; tests on GitHub |
| [2](https://github.com/NeanderThaler/MantOS/issues/26): the Pi on its own, and first kernel modules | USB keyboard and a shell on the small display; files in memory; `ping` and an HTTP client; settings, startup programs and a password in `/MantOS/conf`; messages, shared memory and a module manager |
| [3](https://github.com/NeanderThaler/MantOS/issues/39): a fallback for the kernel | The PC returns to the previous kernel if a new one crashes; starts from USB and SATA disks; events wake only the programs they concern; emulated machines are tested on GitHub |
| [4](https://github.com/NeanderThaler/MantOS/issues/49): ordinary Rust programs | `alloc` and the standard library: large programs, open files, threads, pipes, date and random numbers. See [Rust on MantOS](rust-plan.md) |
| [6](https://github.com/NeanderThaler/MantOS/issues/96): reload modules and the kernel | [Modules](runtime-module-updates.md), services, settings and the kernel are replaced from inside MantOS, always with a way back; drivers as modules where measurements allow it |
| [7](https://github.com/NeanderThaler/MantOS/issues/105): agents control MantOS over MCP | A server with login, rights and a record; tools for the shell, files, desktop, settings and updates |
| [8](https://github.com/NeanderThaler/MantOS/issues/114): control panel for the desktop | All settings in one program; can run beside milestone 7 |
| [5](https://github.com/NeanderThaler/MantOS/issues/53): `rustc` inside MantOS | Write, compile and run a Rust program without another computer, on the PC |
| Later | Desktop on the Pi over HDMI, HTTPS |

## What is shared

| Once, in [kernel/shared](../kernel/shared/README.md) | For each machine, in `kernel/x64` and `kernel/arm` |
| --- | --- |
| Scheduler, starting, switching and ending threads, processes, system calls | Registers, stacks, entering programs, the idle thread, timer and interrupts |
| Loading programs, their extra, shared and guard pages, stack growth | Format of the page tables, caches and translation buffers, address layout |
| Which program has the screen, the graphics calls, drawing | Display hardware |
| Keyboard and mouse queues, keyboard layouts, HID reports | PS/2 decoding, touch and pointer, keyboard and mouse hardware |
| Network stack and its calls, WPA2 login | Network cards, USB Ethernet, Wi-Fi chip |
| FAT32, FAT16, exFAT, file calls, files in memory, terminals, pipes | Disk and card controllers |
| USB mass storage and its volume | USB host controllers and finding devices |
| Messages, modules, settings, the record of the PC's kernel slots | Loading and starting a kernel |

Not yet shared: small USB and network parts ([#194](https://github.com/NeanderThaler/MantOS/issues/194)) and the rules for trying a new kernel ([#196](https://github.com/NeanderThaler/MantOS/issues/196)). The common error meanings of `kernel install` and `kernel reload` still need review ([#195](https://github.com/NeanderThaler/MantOS/issues/195)).

Programs and their [SDK](programs/sdk.md) have one source for both machines. New logic that does not touch hardware belongs into the shared part.

## The system folder on the disk

Everything that belongs to MantOS itself is in `/MantOS`: [settings](settings.md) in `/MantOS/conf`, and with milestone 2 also the kernel with its modules in `/MantOS/kernel`. Programs stay in `/bin`.

## Rules

- **The Pi's SD card cannot be replaced, and it also starts Linux.** MantOS writes only to free places of its verified log. Linux stays the normal system. See the [rules for the board](raspberry-pi.md#recovery-rules-for-every-phase).
- Say what a result rests on: a test on the PC, an emulated machine or the real board. They do not replace each other.
- Every pull request runs the [tests](implementation.md#host-side-rust-tests) on GitHub. A milestone that affects the Pi also needs a run on the board.
- Risks that no test covers yet: a write to the SD card that is interrupted by a power loss, a full log on the real card, and older cards that reject the command CMD8.
