# Raspberry Pi desktop plan

How to get the [Nightfall desktop](programs/desktop.md) running on the Raspberry Pi 1 Model B+, starting with work that needs no monitor and no board.

- **Status:** proposed on 2026-12-22. Steps 0 and 1 are done, and step 3 is well under way.
- **Place in the roadmap:** this details WP09, WP10, WP11 and WP14 of the [immediate next steps](immediate-next-steps.md) for the Pi. The [Raspberry Pi plan](raspberry-pi-plan.md) stays the authority on recovery and board trials.
- **Goal:** the same desktop, shell and programs as on the PC, on an HDMI monitor with a USB keyboard and mouse.

## Summary

| Step | Result | Needs | Size |
| --- | --- | --- | --- |
| [0](#step-0--one-branch) | **Done:** one branch with the desktop and the current Pi code | — | Small |
| [1](#step-1--a-desktop-that-fits-1280720) | **Done:** the desktop fits 1280×720 and ten other sizes | — | Small |
| [2](#step-2--a-picture-over-hdmi) | An ARM image draws the welcome screen in QEMU | 0, better after 1 | Medium |
| [3](#step-3--separate-the-kernel-from-the-pc-hardware) | **Mostly done:** processes, terminals and system calls no longer depend on the PC | 0 | Large |
| [4](#step-4--run-programs-on-arm) | **Partly done:** `hello`, `parent` and `worker` run on the emulated and the real Pi; `msh` is open | 2, 3 | **Largest** |
| [5](#step-5--files-without-touching-the-sd-card) | Programs and files come from the boot image | 4 | Small |
| [6](#step-6--usb-keyboard-and-mouse) | Keyboard and mouse work | 4 for use, 0 to start | Large |
| [7](#step-7--the-desktop-on-the-pi) | The desktop with shell windows runs in QEMU | 1, 5, 6 | Medium |

```mermaid
flowchart LR
    S0["0 Branch"] --> S1["1 Fit 1280×720"]
    S0 --> S2["2 HDMI picture"]
    S0 --> S3["3 Split kernel"]
    S1 --> S2
    S2 & S3 --> S4["4 Run programs"]
    S4 --> S5["5 Files"]
    S4 --> S6["6 Keyboard, mouse"]
    S1 & S5 & S6 --> S7["7 Desktop"]
    S2 -.monitor.-> A["Trial A"]
    S5 -.-> B["Trial B"]
    S6 -.-> C["Trial C"]
    S7 -.-> D["Trial D"]
```

**Continue with steps 0 and 2.** They need no monitor, and they prepare the first board trial for the day one is connected. Step 3 can run beside them.

## What was checked for this plan

| Question | Result on 2026-12-22 |
| --- | --- |
| Do the programs work on ARM? | `desktop`, `msh`, `top`, `hello`, `webserver` and `telnetd` pass the compiler's checks for ARMv6 **without changes**. They have not been linked or run. |
| Can it be tested without the board? | QEMU 10.2.1 has the machine `raspi1ap` and offers a USB keyboard and mouse for it. The [ARM README](../kernel/arm/rust/README.md) describes the tools. |
| Can the branches be combined? | `feature/nightfall-desktop` and `feature/msh-mcp-server` merge without conflicts. `feature/pi-gpio-st7789` conflicts in one file with the first and in five with the second. |
| How much of the kernel is tied to the PC? | About 17 lines in the [scheduler](../kernel/x64/src/sched/mod.rs), 11 in [process memory](../kernel/x64/src/process/), 1 in the file system. None in networking or program start. The page tables themselves are separate PC code. |
| Does the desktop fit 1280×720? | Not when this plan was written; it does now. See [step 1](#step-1--a-desktop-that-fits-1280720). |
| How much is drawn? | At 1280×720, a full repaint fills 1.4 million pixels for the welcome screen and 3.9 million with four windows. |

## Decisions

These are the assumptions of this plan. Each can still be changed.

1. **1280×720 instead of 1920×1080.** It has 56% fewer pixels, which matters on a 700 MHz processor. The desktop uses whatever size the display reports.
2. **HDMI only.** The ST7789 display has 240×240 pixels, room for 30×15 characters. It has the [status display](programs/status.md) instead.
3. **No SD card writes.** The card cannot be replaced. Programs are part of the boot image.
4. **One kernel.** Shared parts move out of `kernel/x64` into `kernel/shared`; they are not copied into `kernel/arm`.

**One decision is still open.** The roadmap allows programs on the board only after native Ethernet works there (WP08), because the network was meant to be the proof of what happens. A picture on a monitor is also such proof. This plan needs the rule to accept either one before trial B.

## Step 0 — One branch

**Done on 2026-12-22,** in `feature/msh-mcp-server` instead of a new branch. The desktop, the SD log, Ethernet and the ST7789 drivers are together.

- The Ethernet work uses the same USB driver, [dwc.rs](../kernel/arm/rust/src/dwc.rs). Agree on who edits that file before step 6.

**Done when** the PC tests, the QEMU regression test and `make arm-check` pass on the merged branch.

## Step 1 — A desktop that fits 1280×720

**Done on the PC on 2026-12-22.** The desktop supports [eleven screen sizes](programs/desktop.md#screen-sizes). The taskbar, the welcome screen and new windows adapt, and each size has its own [wallpaper file](programs/desktop.md#wallpapers).

For the Pi this means:

- The image in step 2 needs the 1280×720 wallpaper, about 70 KB, linked into it. Later it comes from the files in step 5.
- The two new system calls for images and screen sizes belong to step 7.

## Step 2 — A picture over HDMI

A separate ARM image, `mantos-hdmi`, draws the welcome screen and some text. It needs no processes, because the desktop draws through the small `Surface` interface in [canvas.rs](../programs/desktop/src/canvas.rs).

**Work**

1. **Mailbox:** turn the single request in [board.rs](../kernel/arm/rust/src/board.rs) into a general function with a time limit. Then ask the firmware for a 1280×720 screen with 32 bits per pixel. Use the size, address and row length it reports, not the ones requested.
2. **Renderer, done except the mouse pointer:** rectangles, characters and clipping are in [shared](../kernel/shared/src/graphics.rs). The PC keeps its [adapter setup and back buffer](../kernel/x64/src/drivers/framebuffer.rs).
3. **Desktop as a library:** make the drawing modules usable from outside the program, so that the image and the desktop share them.
4. **Image:** an own linker script with a larger window than the present 64 KiB, checked against the memory in the device tree.
5. **Status text:** show each start-up step and any error on the screen. This becomes the Pi's console for all later steps.
6. **Watchdog:** renew it only until a fixed deadline, such as 60 seconds. Then the board resets and Linux returns, as with the SD log images.

**Done when** a QEMU check compares the screen with the picture painted on the PC, pixel by pixel. It must also cover a refused screen request, a different size than requested, and a missing answer. In each case the image must reach its reset.

**Speed:** the processor caches are still off here, so drawing will be slow. Step 4 turns them on. Measure only then.

## Step 3 — Separate the kernel from the PC hardware

Move code in small pieces. After each, all PC tests and the QEMU regression test must pass, so that the PC never stops working.

| Piece | What stays behind for each processor | Status |
| --- | --- | --- |
| [Terminals](../kernel/shared/src/terminal.rs) | None | **Shared** |
| [Scheduler](../kernel/shared/src/sched.rs) | Switching threads, blocking interrupts, waiting for an interrupt: [PC](../kernel/x64/src/sched/mod.rs), [Pi](../kernel/arm/rust/src/sched.rs) | **Shared** |
| [Processes](../kernel/shared/src/process.rs) | [Page tables, address ranges, entering a program](../kernel/x64/src/process/mod.rs) | **Shared** |
| [Keyboard layout](../kernel/shared/src/keyboard_layout.rs) and AltGr codes | Reading the device; the input queue is still in the [PC driver](../kernel/x64/src/drivers/keyboard.rs) | **Shared**, except the queue |
| [Starting and ending programs](../kernel/shared/src/runtime.rs) | Loading, and what a [target provides](../kernel/arm/rust/src/process.rs) | **Shared** |
| [System calls](syscalls.md) | Reading and writing registers | **Shared** for processes and drawing; console, files, terminals and network are open |

ARMv6 has no 64-bit atomic counters. The shared scheduler uses plain counters, read with interrupts blocked.

**Done when** the shared parts also compile for ARMv6, their tests run once on the host, and nothing has changed on the PC.

## Step 4 — Run programs on ARM

Each part gets its own small test image in QEMU before the next begins.

**Done on 2026-12-22 for `hello`, `parent` and `worker`,** in QEMU and [on the board](raspberry-pi-plan.md#kernel-self-test-2026-12-22-passed). `make arm-selftest-check` [tests all five parts](../kernel/arm/rust/README.md#kernel-self-test-threads-and-programs). Open is `msh`, which needs files, a console and input.

1. **Exceptions:** [handlers](../kernel/arm/rust/src/interrupts.rs) for system calls, interrupts and faults. Showing a fault on the screen is open.
2. **Memory protection and caches:** [the kernel in 1 MiB sections, programs in 4 KiB pages](../kernel/arm/rust/src/memory.rs) from all memory that the [device tree](../kernel/arm/rust/src/memory_map.rs) leaves to the kernel. Device registers must never be cached, and the screen memory only be write-combined. After a program is loaded, the instruction cache must be emptied.
3. **Timer:** 100 interrupts per second from the system timer.
4. **Switching:** two threads take turns, one sleeps and wakes, both end.
5. **Programs:** start code and linker script for ARM in the [SDK](programs/sdk.md), then the existing checked [ELF32 loader](../kernel/shared/src/elf.rs).

**Done when** `hello`, `parent`, `worker` and `msh` run in QEMU with output on the screen, a faulting program ends without affecting others, and repeated starts and stops lose no memory.

## Step 5 — Files without touching the SD card

- A build tool packs `/bin`, `/www` and `/keyboard.conf` into one block that is linked into the image.
- The kernel offers it through the [read-only file system](../kernel/shared/src/files.rs) that both targets already share.
- Writing fails with a clear error at first. A small area in memory for new files can follow, so that the editor can save until the next reset.
- Reading the real card works natively already and can be added later, read-only.

**Done when** `ls`, `cat`, starting programs and a refused write behave as documented in QEMU.

## Step 6 — USB keyboard and mouse

The driver only knows high-speed devices, such as the network chip. Keyboards and mice are slower, and on this board they sit behind its hub. That needs *split transactions*, where the hub passes data on in two halves.

1. **HID in QEMU:** recognize a keyboard and a mouse, ask for the simple boot protocol, and read their reports regularly.
2. **Same keys as on the PC:** translate USB key codes to the scancodes that programs already use. Then layouts, umlauts, AltGr, shortcuts and pasting need no changes.
3. **Hub and split transactions:** find devices on all hub ports. QEMU has no copy of the board's hub, so extend the peripheral model in [check_ethernet.py](../kernel/arm/check_ethernet.py) with slow devices, delayed answers and unplugging.
4. **Several users of the driver:** the keyboard, the mouse and the network must not block each other.

The mouse wheel is not part of the boot protocol and comes later.

**Done when** typing and moving work in QEMU, and the model tests cover the hub path including unplugging and errors. Whether it works on the real hub shows only in trial C. **This is the least certain step.**

## Step 7 — The desktop on the Pi

- Connect the drawing, pointer and input system calls to the drivers from steps 2 and 6.
- **Speed:** measure typing, scrolling, dragging and a full repaint on the board. If it is too slow, try in this order: skip covered areas, 16 bits per pixel, a copy function in assembly.
- **Watchdog:** renew it only while the timer runs, threads switch and the desktop still answers. A hang must still end in Linux.

**Done when** the QEMU scenarios of the PC desktop pass on the emulated Pi: open two shells, type, copy and paste, drag, close, leave and start again.

## Board trials

Each trial needs your approval at that time, and follows the [recovery rules](raspberry-pi-plan.md#recovery-rules-for-every-phase): one start through `tryboot`, a pinned image in [pi_launch.py](../tools/pi_launch.py), the watchdog running, no change to the normal Linux start.

| Trial | After | You check | It answers |
| --- | --- | --- | --- |
| **A** | Step 2 | Does the welcome screen appear? Take a photo. | HDMI, colors, screen size |
| **B** | Step 5 | Does the status text show `hello` and `msh` running? | Memory protection, timer, programs |
| **C** | Step 6 | Do typing and the mouse work? | The real USB hub |
| **D** | Step 7 | Is the desktop pleasant to use? | Speed and stability |

If the screen stays dark in trial A, stop and find the cause offline. The timed return to Linux and the light still tell how far it came.

**Have ready:** an HDMI monitor that accepts 1280×720, a cable, and for trials C and D a simple wired USB keyboard and mouse. Linux has reported low voltage on this board during some starts, so use a good power supply.

## Risks

| Risk | What to do |
| --- | --- |
| The real USB hub behaves differently from the model | Compare with the Linux driver's documentation. Trial C reads one keyboard before anything else depends on it. |
| Changes to the shared kernel break the PC | Small moves, all PC tests after each |
| Wrong cache settings cause rare, confusing errors | Tests with caches on and off. QEMU does not model caches, so some errors appear only on the board. |
| Two agents change the same Pi files | Agree on owners in step 0; integrate one change at a time |
| Too slow for daily use | Measure in trial D before optimizing |

## Work suited to subagents

These parts have clear limits and can be tested on the host: the taskbar and logo in step 1, the mailbox messages in step 2, the file packer in step 5, and the key table in step 6. The scheduler, memory protection, caches and USB transfers should stay with one owner.
