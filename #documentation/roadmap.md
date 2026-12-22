# Roadmap

**One MantOS for two machines:** the PC (x86-64) and the Raspberry Pi 1 Model B+ (ARMv6). A feature is finished when it works on both.

Tasks and their state are [issues on GitHub](https://github.com/NeanderThaler/MantOS/issues), grouped into milestones. Each milestone is one pull request into `master`. This page only gives the overview.

## Milestones

| Milestone | Content |
| --- | --- |
| [1](https://github.com/NeanderThaler/MantOS/pull/15): any number of programs, FAT32 and network | Programs are only limited by memory; one FAT32 driver; addresses from DHCP, names from DNS; files over the network; tests on GitHub |
| [2](https://github.com/NeanderThaler/MantOS/issues/26): the Pi on its own, and first kernel modules | USB keyboard and a shell on the small display; files in memory; `ping` and an HTTP client; settings, startup programs and a password in `/MantOS/conf`; messages, shared memory and a module manager |
| [3](https://github.com/NeanderThaler/MantOS/issues/39): drivers and services as modules | Network, display, keyboard, disk and adapters as [modules](runtime-module-updates.md) that can crash and be replaced; a fallback for the kernel itself |
| [4](https://github.com/NeanderThaler/MantOS/issues/49): ordinary Rust programs | `alloc` and the standard library: large programs, open files, threads, pipes, date and random numbers. See [Rust on MantOS](rust-plan.md) |
| [5](https://github.com/NeanderThaler/MantOS/issues/53): `rustc` inside MantOS | Write, compile and run a Rust program without another computer, on the PC |
| Later | Desktop on the Pi over HDMI, files on a USB stick, HTTPS, updates of modules by an AI agent |

## What is shared

| Once, in [kernel/shared](../kernel/shared/README.md) | For each machine, in `kernel/x64` and `kernel/arm` |
| --- | --- |
| Threads, processes, system calls, memory rules, program files | Page tables, switching threads, entering programs, timer and interrupts |
| Network, FAT32, file calls, terminals, keyboard layouts, drawing | Network card, disk, USB, display, keyboard and mouse hardware |

Programs and their [SDK](programs/sdk.md) have one source for both machines. New logic that does not touch hardware belongs into the shared part.

## The system folder on the disk

Everything that belongs to MantOS itself is in `/MantOS`: [settings](settings.md) in `/MantOS/conf`, and with milestone 2 also the kernel with its modules in `/MantOS/kernel`. Programs stay in `/bin`.

## Rules

- **The Pi's SD card cannot be replaced, and it also starts Linux.** MantOS writes only to free places of its verified log. Linux stays the normal system. See the [rules for the board](raspberry-pi.md#recovery-rules-for-every-phase).
- Say what a result rests on: a test on the PC, an emulated machine or the real board. They do not replace each other.
- Every pull request runs the [tests](implementation.md#host-side-rust-tests) on GitHub. A milestone that affects the Pi also needs a run on the board.
- Risks that no test covers yet: a write to the SD card that is interrupted by a power loss, a full log on the real card, and older cards that reject the command CMD8.
