# ARMv6 Rust images

These images run on the Raspberry Pi 1 Model B+; the same kernel also [builds for the Galaxy Tab S](#galaxy-tab-s). The source is in [src](src), the shared rules are in [kernel/shared](../../shared), and the board procedure is in [Raspberry Pi](../../../%23documentation/raspberry-pi.md#recovery-rules-for-every-phase).

Every command below builds locally. It does not stage a file or reboot the Pi. A board run needs the exact reviewed image and the manual launcher.

## Images

| Image | Purpose | Main check |
| --- | --- | --- |
| `smoke.o`, `smoke.elf` | Two C ABI functions for toolchain tests | `make arm-check` |
| `mantos-arm.bin` | Early Rust entry and two long ACT flashes | `make arm-check` |
| `mantos-log-probe.bin`, `mantos-log-write.bin` | Read-only log probe; `WRITE=1` appends one record | `make arm-native-log-check` |
| `mantos-display.bin` | Draw and read back an ST7789 test picture | `make arm-display-check` |
| `mantos-hid.bin` | Enumerate USB HID devices and fill input queues | Build only; a USB model is needed next |
| `mantos-ethernet.bin` | USB Ethernet diagnostic with a configured peer | `make arm-ethernet-check` |
| `mantos-ethernet-log.bin` | Ethernet diagnostic with up to ten SD log records | `make arm-ethernet-log-check` |
| `mantos-selftest.bin` | Threads, memory protection and the PC test programs | `make arm-selftest-check` |
| `mantos-system.bin` | Status display, web server, telnet shell and other programs | `make arm-system-check` |

The binary names come from [Cargo.toml](Cargo.toml). [build.py](build.py) selects the entry point, features, output directory and image size limit. The root [Makefile](../../../Makefile) exposes the commands.

## Prerequisites

Use Linux or WSL with Python 3.10+, GNU Make, `rustup`, `cargo`, GNU `readelf`, `arm-linux-gnueabihf` binutils and a host C linker. Put user-local tools and Python packages on `PATH`, `LD_LIBRARY_PATH` and `PYTHONPATH` as needed.

Install the pinned compiler and its sources:

```sh
rustup toolchain install nightly-2026-12-01 --profile minimal --component rust-src
```

The target is `armv6-none-eabi` with CPU `arm1176jzf-s` and the soft-float ABI. The build uses `-Zbuild-std=core`, so `rust-src` is required. The [shared library](../../shared) is an in-tree path dependency. No external Rust crate is required.

`arm-check` also needs Python Unicorn 2.1.4 and `sha256sum`. QEMU checks need `qemu-system-arm`. The native-log and logged-Ethernet card checks need `dosfstools`. With dependencies cached, `CARGO_NET_OFFLINE=true` prevents downloads.

## Smoke object and early LED image

From the repository root:

```sh
make arm-build
make arm-check
```

`arm-build` extracts `smoke.o` from the exact Cargo archive and links `smoke.elf`. It checks ELF32 little-endian ARM1176 attributes and calls to `__aeabi_fmul` and `__aeabi_fadd`. The linked executable must be EABI5 soft-float. A relocatable object does not carry the executable's float ABI flag.

`arm-check` runs the two functions in Unicorn with arguments and results in `r0`. It also checks the assembly reference, the Rust firmware and the host tool tests. `smoke.elf` has no firmware entry, watchdog or startup stack. **Never boot it.**

`mantos-arm.bin` is the separate early kernel. Its [entry assembly](../start.S) arms a 12-second watchdog before optional setup. [kernel.rs](src/kernel.rs) saves the firmware device-tree pointer, shows two long ACT flashes and deliberately stalls. Panic and an unexpected return never refresh the watchdog. It initializes no storage, USB or network device.

## Firmware layout and code organization

The firmware enters at physical address `0x8000` in ARM state. Both linker scripts reserve a 16 KiB stack. [kernel.ld](../kernel.ld) limits the early image, BSS and stack to 64 KiB. [native-log.ld](../native-log.ld) gives self-test and system images a 3 MiB limit; native-log, HID and logged-Ethernet images have a 256 KiB limit. [build.rs](build.rs) selects the script and limit.

- [board.rs](src/board.rs) and [mmio.rs](src/mmio.rs): device tree, watchdog and registers.
- [gpio.rs](src/gpio.rs), [spi.rs](src/spi.rs) and [st7789.rs](src/st7789.rs): display drivers.
- [card.rs](src/card.rs), [sdhost.rs](src/sdhost.rs), [native_card.rs](src/native_card.rs), [native_log.rs](src/native_log.rs) and [preallocated_log.rs](src/preallocated_log.rs): verified SD log access.
- [dwc.rs](src/dwc.rs), [usb.rs](src/usb.rs), [discovery.rs](src/discovery.rs), [enumerate.rs](src/enumerate.rs) and [smsc95xx.rs](src/smsc95xx.rs): USB and Ethernet.
- [interrupts.rs](src/interrupts.rs), [sched.rs](src/sched.rs), [memory.rs](src/memory.rs), [memory_map.rs](src/memory_map.rs), [process.rs](src/process.rs), [network.rs](src/network.rs), [screen.rs](src/screen.rs) and [hdmi.rs](src/hdmi.rs): kernel runtime and target devices. The system image alone enables the HDMI feature; the hardware-independent text cells and tests are in `kernel/shared/src/hdmi_text.rs`, and the shared kernel log is in `kernel/shared/src/text_log.rs`.
- [cpu.rs](src/cpu.rs) and [platform](src/platform/mod.rs): [processor and board code](#processor-and-board-code).

The assembly preserves the firmware arguments, sets the stack, clears BSS and calls Rust. The device-tree pointer arrives in `r0`. The MMU and data cache are off at entry. Do not remove the ARMv6 write-buffer drain before peripheral changes.

For the full kernel, programs start at virtual address `0x400000`. Their stacks start at `0x700000`, below `0x800000`, and grow on demand. Extra memory is mapped from virtual `0x40000000`. The kernel keeps the first 8 MiB of RAM; on the Pi, programs cannot see it. Physical memory comes from the validated device tree; the Pi currently offers about 440 MiB. Device memory is not cached.

## Reloading a Pi kernel

`kernel reload FILE [SHA256]` uses syscall 96 to stage a raw Pi kernel from `/tmp` or `/usb` and start it without a reset or SD-card write. The file must start with the ARMv6 `cpsid if` entry instruction used by `start.S`; an optional SHA-256 is checked before the handoff. While the MMU is on, the image occupies the kernel-only, uncached window at virtual `0x21000000`, backed by physical RAM `0x00500000` (2 MiB). The handoff translates that window back to the physical address after disabling the MMU and preserves the firmware DTB in `r2`.

If the replacement kernel crashes or hangs, stopping watchdog refreshes lets the existing watchdog reset the board to the normal system. `make arm-system-check` includes reload tests for both `/usb` and `/tmp`; they verify the image, DTB and unchanged USB stick in QEMU, but are not evidence for physical hardware. Every real-Pi run follows the recovery rules and requires separate approval.

## Processor and board code

[cpu.rs](src/cpu.rs) holds what differs between the ARM1176 (ARMv6) and the Cortex-A15 (ARMv7-A): barriers, wait for interrupt, cache and translation maintenance. [build.rs](build.rs) sets `cfg(armv7)` from the target. [platform](src/platform/mod.rs) holds what differs between the boards: the memory layout, and in [pi.rs](src/platform/pi.rs) or [tab.rs](src/platform/tab.rs) the console, interrupt controller, tick, time, watchdog and report. The feature `tab` selects the tablet. The other drivers in `src` are still those of the Pi; `mantos-system` does not run on the tablet.

## Galaxy Tab S

The library builds with:

```sh
cargo +nightly-2026-12-01 build --manifest-path kernel/arm/rust/Cargo.toml --lib --release --locked --target armv7a-none-eabi -Zbuild-std=core --features tab
```

[tab.rs](src/platform/tab.rs) lists the `mantos_tab_*` functions that the kernel needs from the drivers in [src/tab](src/tab/mod.rs); [board.rs](src/tab/board.rs) defines them.

The only tablet image so far is the self-test, built with `make tab-selftest` and linked at `0x20008000`. Its `_start` comes from [entry.S](../tab/entry.S), which turns off the MMU and data cache, clears `.bss` and calls `mantos_arm_entry`. How to run it on the tablet is in [Galaxy Tab S](../../../%23documentation/galaxy-tab.md).

| Memory of the tablet | Kernel address | Mapping |
| --- | --- | --- |
| RAM `0x20000000`–`0x40000000` | same | cached; the first 8 MiB are the kernel's |
| `0x20200000`–`0x20300000`, for DMA | same | not cached |
| `0x25F00000`–`0x26500000`, logs that survive a restart | same | not cached, never handed out |
| Devices `0x10000000`–`0x15000000` | same | device memory |
| Screen, physical `0x67000000`–`0x68000000` | `0x18000000` | not cached |
| ram_console, physical `0x40000000`–`0x40200000` | `0x1A000000` | not cached |

All of it is closed to programs, and only the first MiB of RAM is executable. The last two addresses work only while the MMU is on; `platform::window_address` returns the right one.

## Native SD log images

[Linux creates and locates the log](../../../%23documentation/raspberry-pi.md#the-log-on-the-card). Unmount p3 before reading its layout. Then build with a new run ID and the exact location:

```sh
make arm-native-log RUN_ID=1 LOG_LBA=<first_lba> LOG_SLOTS=<slots> MARKER_RUN_ID=<marker_run_id>
make arm-native-log WRITE=1 RUN_ID=2 LOG_LBA=<first_lba> LOG_SLOTS=<slots> MARKER_RUN_ID=<marker_run_id>
```

The default image is `mantos-log-probe.bin`. It contains no SD write code, and the build fails if one appears. `WRITE=1` produces `mantos-log-write.bin` and appends one record. Both check the partition, contiguous file, sector, slot count and marker before writing. Only the next free slot is allowed.

Test both images on QEMU with a generated card:

```sh
make arm-native-log-check
make arm-native-log-check DTB=board.dtb
```

The check compares the whole card after each boot. Add `--mbr` and `--p3` through `check_native_log.py` to use copies of the real layout. QEMU does not model card busy time, torn writes or watchdog delay.

Both images show one long entry flash on ACT GPIO47 and an optional LED on GPIO13, physical pin 33, with a series resistor. The result uses the common report table below.

| ACT result | Reset after | Stage meanings |
| --- | --- | --- |
| Steady | 60 s | Passed |
| 1 group | 90 s | Device tree, timer, preemption, display setup or memory map, depending on image |
| 2 groups | 120 s | SD controller, registers, drawing or display setup |
| 3 groups | 150 s | Card, sleep, panel status or `status` updates |
| 4 groups | 180 s | Log layout, wake-ups or wrong pixels |
| 5 groups | 210 s | Marker, thread reuse or Ethernet NIC setup |
| 6 groups | 240 s | Write/readback, thread/programs or Ethernet frame I/O |
| 7 groups | 270 s | Self-test memory or unusable Ethernet log |
| 8 groups | 300 s | Self-test programs |
| Dark | about 12 s | Crashed or stuck |

A group repeats with a pause. Refreshing stops 12 seconds before the listed reset. Native-log stages 1–6 are device tree, SD controller, card, log layout, marker and write/readback. Logged Ethernet stages 1–6 are device tree, mailbox, USB host, hub/NIC, NIC setup and frame I/O.

## Standalone display image

```sh
make arm-display
make arm-display-check
```

The image resets and initializes the 240×240 panel, draws the test picture, reads status and every eighth pixel row, and writes a diagnostic record outside the visible area. It has no SD card code and does not use GPIO18. See the [display facts](../../../%23documentation/st7789-display.md#board-findings-2026-12-22).

`arm-display-check` compares every modeled pixel, the record, pin modes and reset time. It injects a stopped timer, stuck SPI, silent panel and wrong pixels. The model cannot prove the backlight or physical SPI connection.

Use the common report table above: steady means pass, and one to four groups mean initialization, drawing, panel status or pixels.

To verify a later approved run from Linux, [pi_panel.py](../../../tools/pi_panel.py) fills the panel, reads it back and can show the last picture without writing pixels. [check_display.py](../check_display.py) saves the pixels predicted by the emulator.

## USB HID diagnostic

```sh
make arm-hid
```

This builds `mantos-hid.bin` under `target/hid/`. It enumerates a root device or the B+ hub, polls boot keyboard and mouse reports, and fills the bounded input queues in [input.rs](src/input.rs). It does not start the scheduler or install input system calls. It is not an end-to-end input service.

`build.py --hid --check` is intentionally unsupported. A USB peripheral model is required before adding that check. The image writes `HID_RESULT` for inspection and then stalls, so the watchdog resets it after about 12 seconds. No physical USB input pass is claimed here.

## Ethernet diagnostics

Run the offline tests from the repository root:

```sh
make arm-ethernet-check
make arm-ethernet-log-check
```

The first target runs shared and Rust tests plus the Unicorn model in [check_ethernet.py](../check_ethernet.py). The model supplies a device tree, mailbox, DWC controller, LAN9514 hub, Ethernet chip and a temporary loopback receiver. It cannot prove PHY timing, power, DMA coherency or delivery on the wire.

Build a configured image with distinct on-link addresses, the receiver MAC and a fresh nonzero run ID:

```sh
make arm-ethernet LOCAL_IP=192.0.2.1 PEER_IP=192.0.2.2 PEER_MAC=02:00:00:00:00:02 RUN_ID=16909060
```

The output is `target/ethernet/armv6-none-eabi/mantos-ethernet.bin`, with its own `network.bin`. The example uses documentation addresses and is not a board authorization. Build the logged variant directly with the log layout from the board page:

```sh
python3 kernel/arm/rust/build.py --ethernet --sd-log --local-ip 192.0.2.1 --peer-ip 192.0.2.2 --peer-mac 02:00:00:00:00:02 --run-id 16909060 --log-lba <first_lba> --log-slots <slots> --marker-run-id <marker_run_id>
```

This produces `mantos-ethernet-log.bin` in the logged-Ethernet output directory.

The plain image shows groups of ACT flashes for stages 1–6: device tree, mailbox, USB host, hub/NIC, NIC setup and frame I/O. Steady light means the local stage completed. The watchdog still resets it after about 12 seconds. The logged image uses the long-entry-flash report table above, with pass at 60 seconds and failure at 60 + 30 × stage seconds.

The logged image opens the verified log before USB and requires ten free slots. It saves at most ten records. A card failure stops logging but does not stop the network test. Each record restarts the watchdog only after a verified write. See [the log format](../../../%23documentation/raspberry-pi.md#the-log-on-the-card).

## Kernel self-test: threads and programs

`mantos-selftest` runs the shared scheduler and process rules with ARM threads, caches and protected memory. It embeds `demo`, `hello`, `parent` and `worker` from the same sources as the PC. It uses no storage, USB or network.

```sh
make arm-selftest
make arm-selftest-check
python3 kernel/arm/check_selftest.py --show
```

The check covers timer speed, preemption, registers, sleep, wake-ups, thread reuse, memory protection and programs. QEMU does not model caches, so a missing cache operation needs a board check. The board result is in [Kernel self-test](../../../%23documentation/raspberry-pi.md#kernel-self-test-2026-12-22-passed). Use the common report table above for the eight stages.

## MantOS with the status display

The environment variable `MANTOS_PASSWORD` sets the [system password](../../../%23documentation/settings.md#system-password) of the image, which contains only its hash. A `--system` build refuses to run without it, because `telnetd` and `fileserver` need it. The script for the board takes the variable from the `.env` file of the main folder, or makes up a password for each image.

`MANTOS_TUNNEL` and `MANTOS_TUNNEL_KEY` add the [SSH tunnel](../../../%23documentation/programs/tunnel.md#raspberry-pi) with its settings and key.

`mantos-system` starts the programs of its [startup list](../../../%23documentation/settings.md#startup-programs): [status](../../../%23documentation/programs/status.md) on the ST7789, [webserver](../../../%23documentation/programs/webserver.md), [telnetd](../../../%23documentation/programs/telnetd.md) and [fileserver](../../../%23documentation/programs/fileserver.md), plus scheduled demonstration programs. Files, [settings](../../../%23documentation/settings.md) and the web page are part of the image; only `/tmp` in memory is writable. The image has no SD card code.

```sh
make arm-system
make arm-system-check
python3 kernel/arm/check_system.py --pictures pictures
```

The root target uses a 60-second limit and the default network settings. For explicit options, call the builder directly:

```sh
python3 kernel/arm/rust/build.py --system --seconds 60 --address 192.168.178.36/24 --gateway 192.168.178.1 --dns 192.168.178.1
```

Use `--address dhcp` for automatic configuration. The allowed run time is 10 to 86400 seconds. Explicitly passing `--seconds 0` with `--system` removes the time limit and runs until `restart`; the watchdog is still refreshed only by working code, and a restart request does not extend its deadline. The board scripts keep the 60-second default.

QEMU uses the `serial-network` feature to send frames over the second serial port. The normal image must also work without the network chip. QEMU has no ST7789, so it checks the drawing commands, not the physical panel. The same check also takes an HDMI `screendump` and verifies the fixed header and web-server text; a patched run refuses HDMI and must continue normally. Real HDMI output, firmware-specific pitch/depth and board timing still need a separate approved board run.

The ACT report uses the same long-entry-flash format. One group and 90 seconds means a bad memory map; two groups and 120 seconds means display setup failed; three groups and 150 seconds means `status` stopped or did not update for five seconds. A pass ends after the configured run time, then the watchdog returns to Linux about 12 seconds later. See the [board results](../../../%23documentation/raspberry-pi.md#results-on-the-board).
