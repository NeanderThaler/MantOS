# ARMv6 Rust smoke object and early kernel

The `no_std` library exports two C ABI functions for validating the toolchain. Only the separate [kernel binary](src/kernel.rs) is intended for a firmware trial. Both are local builds; neither command below stages or executes an image on the Pi.

## USB HID foundation and diagnostic

[src/hid.rs](src/hid.rs) selects the HID boot protocol and converts boot keyboard and mouse reports through the shared `mantos_core::hid` decoder. The shared parser handles composite configurations and the DWC layer has direct and hub-routed control/interrupt-IN paths with bounded retries and data toggles. [discovery.rs](src/discovery.rs) implements EP0 negotiation, address assignment, configuration discovery, and hub-port reset/enumeration. Host tests cover these paths with scripted transfers and a test-only hub-backed interrupt model with delayed NAK/NYET and disconnects; the existing high-speed Ethernet path remains separate. [input.rs](src/input.rs) provides bounded keyboard/mouse queues, and the ARM self-test syscall handlers expose them.

`make arm-hid` cross-builds the standalone `mantos-hid` diagnostic. It can enumerate a root device or the B+ hub, poll boot HID reports, and feed decoded events into the input queues. It does **not** start the scheduler or provide an end-to-end input service. A USB peripheral model and physical validation are still required before this is a validated input driver. Report descriptors, mouse wheel reports, Print Screen, and Pause remain later work.

## Driver contracts (WP-D1)

The `driver`, `gpio`, `spi`, and `st7789` modules define hardware-independent contracts and configuration validation for the planned Raspberry Pi display work. Host mocks in `src/driver_contracts.rs` and the SPI tests verify the contracts with `cargo test --lib`.

## GPIO driver (WP-D2)

`gpio::GpioDriver` implements validated pin mode, input, and output operations over a mockable register transport. The ARM adapter is available as `mmio::Mmio::gpio()` and uses checked, identity-mapped volatile register access. Tests cover neighboring-bit preservation, alternate-function mapping, output/level banks, invalid pins, and I/O errors.

## SPI0 driver (WP-D3)

`spi::SpiDriver` implements mode/clock configuration, GPIO chip select, bounded 64-byte-FIFO polling transfers, write-only draining, and full-duplex transfers over a mockable register transport. `configure_spi0_pins` selects ALT0 for GPIO9/10/11 (MISO/MOSI/SCLK) and configures GPIO8 as a software chip-select output. The ARM adapter is available as `mmio::Mmio::spi()`; there is no DMA or native chip select. It drove the real display on 2026-12-22 with the same register values as Linux: mode 0, chip select 3, divider 64 (about 3.9 MHz). Transfers larger than the 16-bit DLEN field are rejected and must be chunked by the display layer.

## ST7789 protocol (WP-D4)

`st7789::St7789Driver` implements reset and initialization sequencing, D/C command/data switching, configurable rotation/offsets/inversion/BGR (90°/270° restricted to square panels), RGB565 big-endian conversion, address windows, clipping, and chunked streaming pixel writes. It uses the `SpiBus`, `Gpio`, and `TimeSource` contracts and keeps a fixed 4 KiB pixel block rather than allocating a full frame buffer. Host tests cover initialization, reset/backlight polarity, address windows, RGB565 output, chunk boundaries, clipping, and I/O failure cleanup.

`St7789Driver::read` reads registers and pixel memory. The display's MISO pin is not connected, but the panel answers on its data input, GPIO10. The driver therefore clocks GPIO10 and GPIO11 as plain pins during a read and then returns them to SPI0.

## Display firmware (WP-D5)

From the repository root, `make arm-display` builds the isolated ST7789 image. It contains no SD card code. The image:

1. resets and initializes the 240x240 panel and draws the test picture;
2. reads back the panel ID, power mode, orientation, color format and every eighth line of pixels;
3. writes a 12-word diagnostic record into panel memory outside the visible area;
4. shows the result on both LEDs until a fixed deadline, then lets the watchdog reset the board.

| Reset after entry | Meaning |
| --- | --- |
| 60 s | Passed |
| 90 s | Initialization failed |
| 120 s | Drawing failed |
| 150 s | Wrong panel status, or no answer |
| 180 s | Wrong pixels in panel memory |
| about 12 s | Crash or hang |

**The picture:** black background with a two-pixel white frame on the outermost pixels. A small red square marks the top left corner. "MantOS" stands in large white letters, "native on Pi 1" below it. The lower part has six vertical bars, from left to right red, green, blue, yellow, cyan and magenta, labeled R G B Y C M.

**Backlight:** the image does not use GPIO18. That pin's output no longer works on this board; see the [display plan](../../../%23documentation/mantos-display-driver-plan.md#board-findings-2026-12-22).

**Board result, 2026-12-22:** 23,613 bytes, SHA-256 `32cffe3f65f0a95d5c8d4421ea8fd34489d026f61afb1d108256e2f4e6aab0b4`, passed. See the [trial record](../../../%23documentation/mantos-display-driver-plan.md#native-display-trials-2026-12-22).

[pi_launch.py](../../../tools/pi_launch.py) `--display` accepts only this image and only during the Linux boot it was reviewed for. A new trial needs a new pin.

### Checking a trial from Linux

The panel keeps its pixels through a board reset. [pi_panel.py](../../../tools/pi_panel.py) reads them on the Pi, so a trial can be verified without watching it:

1. Before the trial, `pi_panel.py fill SEED FILE` overwrites all pixels with random data.
2. On the PC, `check_display.py IMAGE --kernel-elf ELF --memory EXPECTED` saves the picture the emulator predicts.
3. After the trial, `pi_panel.py dump FILE EXPECTED` compares every visible pixel.

`pi_panel.py show` wakes the display without writing pixels, so the last picture can be viewed from Linux; `off` returns it to reset.

## Offline display checks (WP-D6)

`make arm-display-check` runs the image on an emulated ARM1176 with a model of the board and panel. It compares every pixel, the diagnostic record, the pin modes and the reset time. Four failures must end safely: a stopped timer, a stuck SPI controller, a silent panel and a wrong pixel. The model cannot show whether the backlight is lit.

## USB HID diagnostic build

From the repository root, `make arm-hid` builds [src/hid_input.rs](src/hid_input.rs) as a separate image under `target/hid/`. The diagnostic feeds decoded reports into the bounded input queues and reports a result code after bounded enumeration and polling. It deliberately does not start the ARM scheduler or process syscalls, so it is not an end-to-end input-service image. Use a USB model before attempting a board trial; no physical USB test has been performed by this change.

## Prerequisites

- Linux or WSL with Python 3.10+, GNU Make, `rustup`, `cargo`, GNU `readelf`, `arm-linux-gnueabihf` binutils and a working host C linker. The cross-binutils prefix does not select the Rust ABI. If `cc` is not available, configure Cargo's host linker (for example `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER` on x86-64). The host linker builds Cargo build scripts only.
- For `arm-check`, use Python with Unicorn 2.1.4 and GNU `sha256sum`. Put user-local tools, shared libraries and Python packages on `PATH`, `LD_LIBRARY_PATH` and `PYTHONPATH` as needed. No machine-specific paths are built in.
- The pinned toolchain and its Rust sources, installed without changing the default:

  ```sh
  rustup toolchain install nightly-2026-12-01 --profile minimal --component rust-src
  ```

The pinned compiler is `rustc 1.102.0-nightly (75a3786af 2026-11-30)`. The target is `armv6-none-eabi`; the build explicitly selects `arm1176jzf-s`. `-Zbuild-std=core` builds `core` from the pinned `rust-src`, so no target standard-library package is needed. The crate uses the in-tree [`mantos-core`](../../shared) path dependency; no external crates are required.

## Build and inspect

From the repository root, with the pinned toolchain available through `rustup`:

```sh
make arm-build
make arm-check
```

The [build driver](build.py) extracts `target/armv6-none-eabi/smoke.o` from the exact Cargo archive and links `smoke.elf` with the matching compiler builtins. The output root defaults to this crate's `target` directory; set `CARGO_TARGET_DIR` to choose another. The first build may need Cargo registry access to prepare `core`. With the dependencies cached, `CARGO_NET_OFFLINE=true make arm-check` runs without external downloads.

`arm-check` verifies the independent assembly reference image and executes the two linked Rust functions under an ARM1176 emulator with arguments and results in `r0`. It also checks the raw Rust firmware and runs the host preflight, staging, launcher and receiver tests. The smoke ELF has no firmware entry, watchdog or startup stack; **never boot it**.

## Firmware trial boundary

The firmware candidate is `target/armv6-none-eabi/mantos-arm.bin`. The [build script](build.rs) assembles the Rust variant of [start.S](../start.S); the [kernel linker script](../kernel.ld) fixes the entry at `0x8000` and limits the early RAM footprint including BSS and a 16 KiB stack to 64 KiB. The assembly-only reference remains position-independent and separately tested.

The watchdog is armed before BSS initialization. Rust records but does not dereference the firmware DT pointer. GPIO47 shows two long flashes (one second off, 2.5 seconds on, twice), then stays off. The kernel deliberately stalls until the 12-second watchdog expires. Panic, a frozen timer, or an unexpected return must never refresh it. No storage, USB or network device is initialized. See the [Raspberry Pi plan](../../../%23documentation/raspberry-pi-plan.md) for the separate hardware gate.

## Separate native SD logging images

`mantos-native-log` is separate from the LED and Ethernet firmware. **Both passed on the board on 2026-12-22, once each with their final images.** The Pi's card cannot be replaced, so the trial has two images:

| Image | What it does |
| --- | --- |
| `mantos-log-probe.bin` (default) | Starts the card, finds `/MANTOS.LOG` and checks its marker. Contains no SD write code; the build fails if it does. |
| `mantos-log-write.bin` (`WRITE=1`) | Does the same, then appends one record. |

### Prepare and build

[mlgr_log_prepare.py](../../../tools/mlgr_log_prepare.py) creates the file from Linux and reports where it is on the card. Both steps on the Pi need separate operator approval.

```sh
python3 tools/mlgr_log_prepare.py create /mnt/mantos-p3/MANTOS.LOG --marker-run-id 1297830449
# unmount p3 first
sudo python3 tools/mlgr_log_prepare.py locate /dev/mmcblk0
make arm-native-log RUN_ID=1 LOG_LBA=<first_lba> LOG_SLOTS=<slots> MARKER_RUN_ID=<marker_run_id>
```

The location, slot count and marker are built into the image. **It stops before writing unless all of these match the card:**

- The file is in MBR partition 3, contiguous, 2 to 64 slots long, and at the recorded sector.
- Slot 0 holds the marker that Linux wrote.
- The write goes to the next free slot. The SD driver refuses every other sector.

After the write, the image polls CMD13 until the card has finished programming, then reads the slot back. It never creates files, changes FAT or directory data, or uses DMA.

### Read the result

The green ACT LED and an optional LED on GPIO13 (physical pin 33, with a series resistor) show the same signal. Every run starts with one long flash (1.5 seconds), which means Rust is running. The time from entry to the reset carries the same result, so it can also be measured from the network by comparing with an ordinary reboot.

| Light after the long flash | Reset after | Meaning |
| --- | --- | --- |
| Steady | 60 s | Passed |
| Groups of 1 flash | 90 s | Device tree not accepted |
| Groups of 2 | 120 s | SD controller setup failed |
| Groups of 3 | 150 s | Card not detected or not supported |
| Groups of 4 | 180 s | Log missing, moved, fragmented or full |
| Groups of 5 | 210 s | Marker missing or different |
| Groups of 6 | 240 s | Write or readback failed |
| Dark | 12 s | Crashed or stuck |

The image refreshes the watchdog only while it shows a result, and stops 12 seconds before the listed time.

### Check in QEMU

```sh
make arm-native-log-check                      # needs qemu-system-arm and dosfstools
make arm-native-log-check DTB=board.dtb        # use a device tree captured from the board
```

[check_native_log.py](../check_native_log.py) runs both images on QEMU's `raspi1ap` machine with an 8 GiB card laid out like the real one, and compares the whole card after each boot. It also checks both LEDs and the reset time. QEMU does not model card busy time, torn writes or the watchdog delay. The [pipeline tests](tests/native_log_pipeline.rs) cover the first two with a mock. See [the Raspberry Pi plan](../../../%23documentation/raspberry-pi-plan.md) before any board trial.

## Kernel self-test: threads and programs

`mantos-selftest` holds the parts of the kernel that run programs on the Pi. The rules come from [kernel/shared](../../shared/README.md) and are the same as on the PC. **It passed on the board on 2026-12-22;** see the [trial record](../../../%23documentation/raspberry-pi-plan.md#kernel-self-test-2026-12-22-passed).

| File | What it does |
| --- | --- |
| [interrupts.rs](src/interrupts.rs), [interrupts.S](src/interrupts.S) | Timer tick, faults, system calls and switching between threads |
| [sched.rs](src/sched.rs) | Threads for the [shared scheduler](../../shared/src/sched.rs) |
| [memory.rs](src/memory.rs) | Address spaces and caches |
| [process.rs](src/process.rs) | Programs and their system calls |
| [console.rs](src/console.rs) | Text output on the serial port |

- **Threads:** channel 3 of the system timer interrupts 100 times per second. All other interrupt sources are off. Each thread has a 16 KiB kernel stack. If one was overrun, the kernel stops at the next switch.
- **Memory:** a program sees itself at `0x400000` and its 1 MiB stack below `0x800000`, like on the PC. Unlike there, its code is read-only and its data cannot be executed. The kernel and device registers are closed to it.
- **Limits:** the board has 448 MiB for the processor. The kernel uses the first 32 MiB: 1 MiB for itself, and from 16 MiB a fixed 2 MiB for each of the eight processes.
- **Faults:** a fault in a program ends only that program, with status 139. One in the kernel is saved in `KERNEL_FAULT`, and the watchdog resets the board.
- **System calls:** starting, waiting for and stopping programs, arguments, writing text, reading a file, sleeping and yielding. Handlers also read raw keyboard, layout-translation and mouse events from bounded input queues; the self-test does not exercise USB input. The separate HID diagnostic can feed those queues but does not start the syscall service. All others return `-1`. See [Syscalls](../../../%23documentation/syscalls.md).

`make arm-selftest` builds the image. It cross-builds `hello`, `parent` and `worker` from the same sources as for the PC and puts them into the image as files. It uses no storage, USB or network. The lights and reset time work as for the SD images:

| Groups of flashes | Reset after | Failed check |
| --- | --- | --- |
| None, steady light | 60 s | None |
| 1 | 90 s | The timer has the right speed |
| 2 | 120 s | Two threads that never give way take turns |
| 3 | 150 s | They keep their registers and flags |
| 4 | 180 s | A thread sleeps for the requested time |
| 5 | 210 s | Events and wake-ups reach the right thread |
| 6 | 240 s | Threads end, and 100 others take their place |
| 7 | 270 s | The firmware leaves the needed memory free, and the processor protects it |
| 8 | 300 s | `hello`, `parent` and three `worker` at once run, one of them is stopped |

```sh
make arm-selftest-check                          # needs qemu-system-arm
python3 kernel/arm/check_selftest.py --show      # also print what the programs wrote
```

[check_selftest.py](../check_selftest.py) runs the image in QEMU. It also checks that a dead timer is reported, that a fault in the kernel is recorded, and that the programs finish before the watchdog would reset the board. **QEMU does not model caches,** so a missing cache operation would show only on the board.

## MantOS with the status display

`mantos-system` is the first image that keeps running: the kernel starts [status](../../../%23documentation/programs/status.md) on the ST7789 display, and [webserver](../../../%23documentation/programs/webserver.md) and [telnetd](../../../%23documentation/programs/telnetd.md) on the network, while other programs come and go. It uses no storage. **It passed on the board on 2026-12-22;** see the trial records for the [display](../../../%23documentation/raspberry-pi-plan.md#status-display-on-the-board-2026-12-22-passed), the [web server](../../../%23documentation/raspberry-pi-plan.md#web-server-on-the-board-2026-12-22-passed) and the [shell](../../../%23documentation/raspberry-pi-plan.md#shell-over-telnet-on-the-board-2026-12-22-passed).

- **Display:** [screen.rs](src/screen.rs) keeps the picture in memory and sends only pixels that changed, because a full picture takes a quarter of a second. Interrupts can happen after each row. One program at a time has the screen.
- **Network:** [network.rs](src/network.rs) connects USB, the hub and the network chip to the [shared network](../../shared/src/net/stack.rs). The default address is fixed; use `build.py --system --address 192.168.178.36/24 --gateway 192.168.178.1`, or `--address dhcp` for automatic configuration. Without a cable or a chip everything else goes on.
- **Memory:** [memory.rs](src/memory.rs) gives programs single pages from all memory that the [device tree](src/memory_map.rs) leaves to the kernel, about 440 MiB. The first 8 MiB belong to the kernel. `demo worker 1 2 100000000` in the shell requests, fills and checks 200 MB.
- **Shell:** `telnet` to the address of the Pi. It has no password. Files are part of the image and cannot be changed.
- **Time limit:** nothing can end it yet, so it stops after 60 seconds, or as many as `build.py --system --seconds` says. The watchdog then resets the board 12 seconds later, and Linux starts.
- **Watchdog:** it is renewed only while threads run and `status` brings a new picture at least every 5 seconds. A failure before the end shows in the lights and the reset time: 1 flash and 90 s for the memory map, 2 and 120 s for the display. If `status` stops, the lights flash 3 times, and the reset comes at 150 s or within 12 seconds after that.

```sh
make arm-system
make arm-system-check                                      # needs qemu-system-arm
python3 kernel/arm/check_system.py --pictures pictures     # also save a picture every 30 seconds
```

[check_system.py](../check_system.py) watches the whole minute in QEMU and reads the text on the display with the same font. QEMU does not have the network chip either. A second image (`--serial-network`) therefore sends its frames over a serial port, where the check pings it, opens the web page and uses the shell again and again. The normal image must keep working without the chip. It also checks a display that does not start and one that stops working. QEMU has no ST7789, so it checks what the kernel sends, not the connection.

## ABI checks

The ELF32 little-endian ARMv6 object identifies `arm1176jzf-s` and calls `__aeabi_fmul` and `__aeabi_fadd`. [Arm's ELF specification](https://github.com/ARM-software/abi-aa/blob/main/aaelf32/aaelf32.rst) defines `EF_ARM_ABI_FLOAT_SOFT` for executables and shared objects, not relocatable objects. The object flag `0x05000000` is therefore not a failure. Check the GNU-linked ELF for `0x05000200` (EABI5, soft-float) and reject VFP register argument passing. The execution test verifies the base calling convention on this sample, not a complete kernel.

## Ethernet trial with an SD log

`--ethernet --sd-log` builds `mantos-ethernet-log.bin`: the Ethernet experiment below, plus up to ten records in the verified SD log. **It passed on the board on 2026-12-22:** the PC received all six events and a verified reply. It opens the log before touching USB and stops if the log is unusable or has fewer than ten free slots. The SD driver refuses every sector except those ten slots.

| Record stage | Saved after | Diagnostic values |
| --- | --- | --- |
| 1 | Device tree accepted | Device tree address |
| 2 | Each firmware request: revision, MAC address, USB power | Raw reply, mailbox status, response codes and time in microseconds (hexadecimal) |
| 3 | USB host setup | Controller ID, features, reset, interrupt and port registers |
| 4 | Hub and network chip found | Endpoints, port state, last USB request and its result |
| 5 | Network chip setup | Chip, FIFO, MAC and PHY registers |
| 6 | Frame exchange | The same, plus frames sent and received |

`error_code` is zero, or `0x100` plus the [USB error number](src/usb.rs). A missing record means the board hung in that step. If the card fails, logging stops and the network trial continues. The watchdog restarts after each record, so a hang still resets the board within about 12 seconds. The LEDs and reset time work as for the SD images: steady for success, stages 2 to 6 as above, and seven flashes for an unusable log.

```sh
make arm-ethernet-log-check               # needs qemu-system-arm, dosfstools and Unicorn
python3 kernel/arm/check_ethernet_log.py --show   # also print every record
```

[check_ethernet_log.py](../check_ethernet_log.py) runs the image on the Ethernet simulator with an SD card model, covering success and each network fault. It then runs the image on QEMU's SD controller. It compares the whole card every time.

## Separate Ethernet experiment

Run `make arm-ethernet-check` from the repository root to exercise the USB and network code locally. The [Unicorn model](../check_ethernet.py) supplies a simulated B+ device tree, power mailbox, DWC controller, LAN9514 hub and Ethernet function. It inspects raw bulk transfers and delivers decoded UDP payloads only to a temporary loopback socket. It cannot establish real PHY timing, power, DMA coherency or packet delivery on the wire.

The current WP06 slice covers MANT event encoding and SMSC adapter work alongside the shared E1000 path; it is not full platform initialization, a shared socket runtime, or a new physical pass. The [WP03 offline harness](../../../%23documentation/immediate-next-steps.md#reproduce-the-offline-checks) records the exact command and evidence limits. WP02 remains blocked: there is no guaranteed RAM retention after reset and no safe physical checkpoint observation.

`make arm-ethernet LOCAL_IP=192.0.2.1 PEER_IP=192.0.2.2 PEER_MAC=02:00:00:00:00:02 RUN_ID=16909060` is a build-only example with documentation addresses. For any later isolated-LAN trial, reserve an unused source address and supply the actual on-link receiver IPv4 address and unicast MAC, plus a new nonzero 32-bit run ID. The firmware gets its own MAC from the board. Destination UDP port is 5000, source 5001. The configured image is `target/ethernet/armv6-none-eabi/mantos-ethernet.bin`; tests use `target/ethernet-test/` instead.

This is not the LED candidate. Never rename it to bypass the launcher's pinned hash. The two builds do not change the boot volume or initiate a reboot.

### Linux-assisted wire fixture

The [payload source](../../../tools/pi_wire_payload.rs) and [test driver](../../../tools/pi_wire_test.py) are a Linux-assisted fixture, not a firmware image. On 2026-12-21, run `1538106117` on the real B+ used a nonprivileged ARMv6 ELF from fresh `/dev/shm` tmpfs, linked to the same `mantos_core::net::diagnostics` codec. Six distinct MANT messages and the random `MWCH0001`/`MWACK001` exchange matched over `192.168.178.36:5001` (eth0 100/full) to PC `192.168.178.27:5000` and back. Linux supplied UDP/IP/Ethernet/USB and Python replies; this is not native MantOS USB, firmware boot or Ethernet proof. The payload uses only Linux EABI `write` and `exit`; it does not access MMIO. All seven baseline hashes stayed intact on the same Linux boot, with no reboot or deployment.

From the repository root on ARM Linux, use a fresh target directory and build the shared libraries and payload from the same release artifacts. The commands below create no upload or deployment script:

```sh
set -eu
export CARGO_TARGET_DIR="$PWD/kernel/arm/rust/target/wire-fixture"
test ! -e "$CARGO_TARGET_DIR"  # choose a new suffix when repeating
make arm-ethernet-check
release="$CARGO_TARGET_DIR/ethernet-test/armv6-none-eabi/release/build"
core=$(find "$release/core" -path '*/out/libcore-*.rlib' -print -quit)
builtins=$(find "$release/compiler_builtins" -path '*/out/libcompiler_builtins-*.rlib' -print -quit)
mantos=$(find "$release/mantos-core" -path '*/out/libmantos_core-*.rlib' -print -quit)
test -n "$core" && test -n "$builtins" && test -n "$mantos"
out="$CARGO_TARGET_DIR/payload"
mkdir -p "$out"
export MANTOS_WIRE_RUN=20261221  # new local fixture ID; replace all three uses when repeating
rustc +nightly-2026-12-01 --edition=2021 --target armv6-none-eabi \
  -Ctarget-cpu=arm1176jzf-s -Cpanic=abort -Copt-level=1 --emit=obj \
  --extern core="$core" --extern compiler_builtins="$builtins" \
  --extern mantos_core="$mantos" \
  -L "dependency=${core%/*}" -L "dependency=${builtins%/*}" \
  -L "dependency=${mantos%/*}" \
  -o "$out/pi_wire_payload.o" tools/pi_wire_payload.rs
lld=$(find "$(rustc +nightly-2026-12-01 --print sysroot)/lib/rustlib" -path '*/bin/rust-lld' -print -quit)
test -n "$lld"
"$lld" -flavor gnu -e _start -o "$out/pi_wire_payload.elf" \
  --image-base=0x10000 --gc-sections --no-relax "$out/pi_wire_payload.o" \
  "$core" "$builtins" "$mantos"
readelf -h -l "$out/pi_wire_payload.elf"
```

Do not mix libraries from different target directories or toolchains. The ELF must be a regular, executable, non-setuid file. For an isolated test, use two reserved addresses in the same private `/24`; the following loopback pair is an offline-only alternative. Start the receiver in one terminal, then run the sender in another. The sender executes the supplied ELF and checks all six records before exchanging one random `MWCH0001` challenge and one `MWACK001` reply:

```sh
# Receiver terminal (offline loopback example):
python3 tools/pi_wire_test.py receive --local 127.0.0.1 --peer 127.0.0.2 \
  --run-id 20261221 --timeout 60

# Sender terminal on the same ARM Linux host:
out="$PWD/kernel/arm/rust/target/wire-fixture/payload"
python3 tools/pi_wire_test.py send --local 127.0.0.2 --peer 127.0.0.1 \
  --run-id 20261221 --payload "$out/pi_wire_payload.elf" --timeout 60
```

For a separately approved isolated-LAN run, replace both ends with the reserved local/peer addresses and use the same fresh run ID. To reproduce the tmpfs launch property, use a fresh temporary path in the sender terminal and remove it after the bounded test:

```sh
out="$PWD/kernel/arm/rust/target/wire-fixture/payload"
tmp_payload=/dev/shm/pi_wire_payload.elf
install -m 0755 "$out/pi_wire_payload.elf" "$tmp_payload"
python3 tools/pi_wire_test.py send --local 127.0.0.2 --peer 127.0.0.1 \
  --run-id 20261221 --payload "$tmp_payload" --timeout 60
status=$?
rm -f "$tmp_payload"
test "$status" -eq 0
```

No command in this fixture stages boot files, uploads firmware, or requests a reboot. A loopback pass is not physical wire or native MantOS evidence.

### Replay the exact configured image offline

From the repository root in WSL after `make arm-ethernet`, keep the ELF, raw image and 18-byte `network.bin` from the same build:

```sh
out="${CARGO_TARGET_DIR:-kernel/arm/rust/target}/ethernet"
python3 kernel/arm/check_ethernet.py "$out/armv6-none-eabi/mantos-ethernet.bin" \
    --kernel-elf "$out/armv6-none-eabi/release/mantos-ethernet" \
    --network "$out/network.bin"
```

The fixture specifies local and peer IPv4 addresses, peer MAC and run ID. The simulator validates the generated frame headers against those values but uses loopback only for the six diagnostic events. Physical delivery and automatic recovery are separate tests.

### Export and inspect Ethernet checkpoints

After `make arm-ethernet-check`, run from the repository root using a new output directory:

```sh
out="${CARGO_TARGET_DIR:-kernel/arm/rust/target}/ethernet-test"
python3 kernel/arm/check_ethernet.py "$out/armv6-none-eabi/mantos-ethernet.bin" \
    --kernel-elf "$out/armv6-none-eabi/release/mantos-ethernet" \
    --network "$out/network.bin" --trace-dir "$out/traces-1"
python3 tools/pi_boot_trace.py "$out/traces-1/sim-16909060-link-up.bin" --expect-run 16909060 --all
```

The emulator reads the linked `MANTOS_TRACE` symbol, validates the ARM-generated checkpoints with the host decoder and exports one 512-byte snapshot per scenario. Use a fresh directory to avoid overwriting previous evidence. The `link-down` example reports a stage 5 link error and exits 1 as intended. No snapshot is written by the Pi to the SD card; the buffer has no guaranteed retention after reset.

## WP02 observation

**Result: blocked; no physical run was attempted and no capture tooling was added.** The existing decoder tests pass (`py tools\pi_boot_trace_test.py`: 8 tests). This is an offline decoder result only.

### Evidence and blockers

- `MANTOS_TRACE` is a 512-byte BSS buffer. It is readable by Unicorn during emulation, but ordinary RAM has no guaranteed retention after watchdog reset. There is no physical snapshot from either Ethernet trial, no SD access, and no confirmed persistent pstore/ramoops region. Reading it after Linux returns would not prove anything about the trial.
- The only currently implemented independent signal is the B+ ACT LED on GPIO47. It is not a header pin, the operator cannot observe it reliably, and its stage pattern contains no run ID. A camera or logic analyzer would require new, unapproved hardware and a safe connection; even then it could establish only a stage pattern, not a run-specific checkpoint.
- There is no serial console or UART capture path. Adding UART output would require a firmware change, which is outside WP02 and this task.
- No JTAG probe, debug connection, host debugger, pinout, or validated non-intrusive ARM1176 memory-capture procedure is present in the repository or hardware record. Supplying one would require coordinator approval. Emulation, UDP silence, host timestamps, Linux boot IDs, reset status, and SSH recovery are not substitutes for physical checkpoint evidence.
- Any physical trial still needs separate exact-image authorization, one-shot `tryboot`, power-cycle recovery, and all existing preflight checks. This section does not authorize a third blind reboot, boot changes, SD writes, RAM reservation, kexec, or device access.

### Actionable acquisition protocol after new approval and hardware

A possible future route is **non-intrusive external JTAG capture of `MANTOS_TRACE` while the exact trial image is running**, before USB enumeration and before watchdog reset. This is a conditional acquisition plan, not evidence that such a probe or connection is available. The coordinator must first provide and approve the probe, B+ debug wiring/pinout, host software, and a validated capture method that does not halt the CPU, write memory, alter the watchdog, or change boot media. If any of those cannot be established, stop here; do not improvise a connection or boot.

1. From the exact reviewed ELF, record the `MANTOS_TRACE` address and verify that the ELF, raw image, and size match the separately approved trial. Choose a fresh nonzero 32-bit run ID. Do not infer an address from a different build.
2. Before the separately approved one-shot reboot, start continuous JTAG capture and verify that it can read the complete 512-byte buffer without stopping the CPU. Capture must include the selected reset, BSS clearing, Rust entry, and the first checkpoint. A capture started only after reset or after USB success is not acceptable.
3. Accept evidence only if the uninterrupted capture shows `MANTOS_TRACE` becoming all zero after the selected reset and then obtaining a valid checkpoint with the expected fresh run ID. Require at least two identical, complete reads of that snapshot, or an equivalent debugger-validated coherent read. Export the bytes as a regular local file; do not pass a JTAG or other device path to `pi_boot_trace.py`.
4. Decode offline with the expected run ID, for example `python3 tools/pi_boot_trace.py capture.bin --expect-run RUN_ID --all`. Exit 2 means invalid/stale evidence. Exit 1 can mean a valid partial or failed prefix, so preserve the raw bytes and inspect the reported stage rather than treating every nonzero exit as corruption. Stage 0 is sufficient for Rust-entry evidence; later stages must not be inferred from an absent packet.
5. Reject the capture if there is any gap between the zero transition and the new snapshot, the buffer was already nonzero without an observed reset/clear, reads differ or tear, CRC/format validation fails, run IDs are zero, stale, or mixed, stage/sequence order is invalid, or the expected run ID is absent. A repeated old run ID, a single unverified read, or a valid-looking record without the observed zero transition is ambiguous and must not be promoted.
6. Stop hardware work on any missing probe/capture prerequisite, capture gap, ambiguous evidence, need to halt or modify the target, unexpected boot/storage change, or loss of approved power-cycle recovery. Make no retry. Follow the coordinator's approved recovery procedure; afterwards verify Linux and file hashes, but do not present recovery, timestamps, or boot IDs as checkpoint proof.
