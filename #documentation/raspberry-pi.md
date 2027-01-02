# Raspberry Pi

## What runs on the board today

The board is a Raspberry Pi 1 Model B+. Linux is its normal system, and MantOS runs for a limited time.
It has a shell on the small display with a USB keyboard, kernel messages on an HDMI monitor, a web server, a telnet shell, and files over the network with 2 to 4 MB/s. Modules that crash are replaced while it runs. Programs can use about 440 MiB of memory. Not tested on the board: a USB mouse, and unplugging the keyboard or the network cable during a run. See [Results on the board](#results-on-the-board).

The [system image](../kernel/arm/rust/src/system.rs) normally stops after a time limit and lets the watchdog return to Linux. `restart` and `--seconds 0` use the same watchdog. The main thread refreshes it once per second, but only if the USB thread has worked since the last time. So a kernel that hangs, or one that nobody can reach any more, ends in Linux after about 12 seconds. A user program that never ends does not reset the board. The [ARM README](../kernel/arm/rust/README.md) lists all images and build commands.

A USB stick with one FAT32 MBR partition appears at `/usb`; it is not below `/MantOS`, and the Pi's SD card is never used for it.

There is no serial console. Tests use the ACT LED, packets and the SD log. Human-readable kernel text is retained in memory and can be read with `msh`'s `log` or `log -f` command, and on an HDMI monitor. Build and emulate first. A board run needs the rules and the manual procedure below.

## Programs on the SD card

The `mantos-system` and `mantos-desktop` images hold no programs. At boot they read those of `/bin` from partition p3 (FAT32), from `MantOS/programs/<set-id>/`, into memory; paths and startup lists stay the same. A program is larger than the 32 KiB which the block allocator gives at most, so 4 MiB are set aside for these files at boot (`FILE_BYTES` in [memory.rs](../kernel/arm/rust/src/memory.rs)); the builder refuses more than 3 MiB of programs. This has not run on the board: data is read at 10 MHz, and the board has so far only used 400 kHz.

- The builder writes the folder to `card/` beside the images (`builds/pi/system/card` with `tools/build.py pi`). Copy its `MantOS` folder to the root of p3. Other programs get another set ID, so installed, trial and older images each keep their own folder; old ones can be removed.
- The kernel holds the name, size and SHA-256 of each program ([card_programs.rs](../kernel/arm/rust/src/card_programs.rs)). A missing or damaged file leaves out only that program.
- **No rescue set is built in.** Without a card or without the folder the kernel and its network start, answer `ping` and say on the ST7789 that programs are missing, but there is no shell, web server, Telnet or file server. A run without a time limit (`--seconds 0`) then ends after 5 minutes, as it does whenever the watched program or `msh` is missing.
- MantOS only reads the card. No code which writes it is compiled into these images, and the builder refuses an image if it finds some.
- Finding the card and reading the programs get 30 seconds. The watchdog is refreshed only when a further part of a file has arrived, never past this deadline, and once when the card stage is over. The messages start with `programs:` and `sd:` in the `log`.

Copying the files to p3 from Linux writes to the card, which the rules below allow only after asking.

## Modules from the SD card

An image built with `python3 tools/build/arm_build.py --system --sd-modules NAME...` also runs these [modules](modules.md) from `/MantOS/kernel/current` and `/MantOS/kernel/fallback` on p3. It is not tried on the board. Each folder needs a `modules.yml` with version, size and SHA-256 of each module, in the format of the PC's kernel sets; `set.yml` and `kernel.sys` are not needed, as the Pi starts its kernel elsewhere. A folder with a missing or damaged module is not used at all, so the other one serves. Reading both folders gets 4 seconds.

The card is read into memory once at boot, before programs start, and is not used again. No code which writes the card is compiled, and the builder refuses an image if it finds some. The messages start with `sd:` or `programs:` in the `log`. Data is read with 4 bits at 25 MHz, and runs of sectors with CMD18; on the first error it goes on with 1 bit at 10 MHz and CMD17, and the log says why. The [driver](../kernel/arm/rust/src/sdhost.rs) does this for every reader.

A board run needs the program and module files on p3. Putting them there writes to the card, which the rules below allow only after asking.

## How fast the card is read

An image built with `--sd-speed` reads 256 KiB from sector 32768 at several clocks up to 25 MHz, with 1 and 4 data bits, single (CMD17) and multiple blocks (CMD18), twice each, and stops at the first wrong byte. It sends no command which writes, and the builder refuses write code in it. The result is in the `log` in lines which start with `sdspeed:`.

Measured on the board on 2027-01-02, with a core clock of 250 MHz. Both reads of each setting gave the same data:

| Clock and width | Command | Read | Speed |
|---|---|---|---|
| 400 kHz, 1 bit | CMD17 | 32 KiB | 45 KB/s |
| 400 kHz, 1 bit | CMD18 | 32 KiB | 49 KB/s |
| 10 MHz, 1 bit | CMD17 | 256 KiB | 461 KB/s |
| 10 MHz, 1 bit | CMD18 | 256 KiB | 1.2 MB/s |
| 25 MHz, 1 bit | CMD18 | 256 KiB | 2.9 MB/s |
| 25 MHz, 4 bit | CMD17 | 256 KiB | 0.7 MB/s |
| 25 MHz, 4 bit | CMD18 | 256 KiB | 9.9 MB/s |

Reading with CMD18, 4 bits and 25 MHz was 21 times as fast as CMD17 at 10 MHz, so the [module loader](#modules-from-the-sd-card) now uses the former. One card and one run; other cards can differ.

```sh
board_build.sh WORKTREE --address dhcp --sd-speed   # then board_run.ps1 and board_check.py --sd-speed
```

## HDMI kernel console

The `mantos-system` image mirrors the shared 16 KiB kernel text log to HDMI: 120 columns and `height / 16` rows (at most 37) of the 8×16 Spleen font, light grey on black. Row 0 stays fixed and shows the MantOS version, available memory in MB and elapsed ticks; later rows wrap and scroll. The ST7789 status display continues to work independently. Other images do not enable HDMI. Firmware refusals are written to the log, and MantOS continues without an HDMI thread.

QEMU's `raspi1ap` check takes a framebuffer screenshot and reads the header and web-server line with the same font. This checks the mailbox and renderer, not the physical monitor or board timing. On the board, the firmware gave a picture of 960x600 and the text was readable on a monitor on 2026-12-23.

The separate `mantos-desktop` image is built with `make arm-desktop`. It starts `/bin/desktop` and File Explorer on a native-resolution 32-bit RGB HDMI canvas, while other programs can still use the ST7789 display. It does not include the status image's web server, telnet shell or files server. Wi-Fi is reported as unavailable on this image because no wireless driver is embedded. Physical HDMI output and the Galaxy Tab still need a board run; the build and host tests do not prove those devices.

## Recovery rules for every phase

- The only SD card cannot be replaced. It also starts Linux. Damage can make the Pi unusable.
- The operator can power-cycle, but cannot remove or repair the card or use a serial console.
- MantOS writes only to free slots of the verified `/MANTOS.LOG`. It never changes FAT files, directories, boot files or the partition table.
- Linux stays the normal system. Do not replace its kernel, partitions or card contents.
- Start MantOS once through `tryboot` with an exactly pinned image. A new image, log layout or boot ID needs a new review.
- The watchdog returns to Linux. Never use kexec or force a Linux reboot. A `restart` request only stops future refreshes; it never feeds the watchdog or extends its current deadline. A hanging kernel therefore still resets when the already-armed watchdog expires.
- After return, compare boot files, the partition table and card content. For log trials, compare the expected sectors too.
- Runs of the system image take about one minute. Longer runs need a reason.
- The operator has approved such runs in general, also with new images, as long as all rules here are kept. Ask before anything else, such as other writes to the card, formatting, or changes to Linux.
- Power-cycle only if Linux has not returned after about 10 minutes. A power cycle is recovery, not a test pass.

Never feed the watchdog from an unconditional loop, an interrupt, a packet or an idle tick. Arm it in [start.S](../kernel/arm/start.S) before optional setup. Refresh only after verified progress and never past an overall deadline. Stop refreshing on a fault or expired deadline. The timer counter can wrap.

A probe must not refresh the watchdog. The reference timeout is 12 seconds. Keep this separate from device timeouts. Development images may refresh only on real milestones. Later interactive images need evidence that the scheduler and kernel are healthy, not only network traffic. Test a frozen timer, stuck USB and an unplugged cable before extending a run.

Recovery cannot depend on SSH, a second trial, remote cleanup, a card swap or a backup restore. Firmware cannot reset a hung image by itself. If fallback is uncertain, remain offline. FAT is not journaled: never cut power during staging or restoration.

## Hardware and boot architecture

The inspected board has an ARM1176JZF-S ARMv6 CPU, little-endian 32-bit code and 448 MiB of RAM reported by the firmware. Its 512 MB total is not all available to MantOS. Parse and validate the firmware device tree instead of assuming a size.

| Item | Value |
| --- | --- |
| Timer | `0x20003000`, counter at `+4`, 1 MHz |
| Power and watchdog | `0x20100000` |
| GPIO | `0x20200000`; ACT is active-high GPIO47 |
| SD host | `0x20202000`, SDIO/SD mode, not SPI |
| USB OTG | `0x20980000` |
| Wired Ethernet | BCM2835 USB OTG, LAN9514 hub `0424:9514`, SMSC Ethernet `0424:ec00` |
| DMA | Bus `0x80000000` maps to CPU RAM `0x00000000` over `0x20000000` bytes |
| Linux partitions | p1 VFAT at `/boot/firmware`; p2 ext4 root; p3 FAT32 label `MANTOS` |

Check the actual device-tree DMA ranges, memory limits, buffer alignment and cache rules before DMA. The DMA window is not a free-memory map. Linux binding the SD controller does not prove MantOS controller setup.

The Pi firmware boots the normal Linux kernel from `config.txt`. A separate `tryboot.txt` can select one ARMv6 image for the next boot. Linux requests this with the one-shot `reboot 0 tryboot`. The firmware consumes the flag. The next normal reset uses Linux again. Consuming the flag does not restore the alternate file, so the launcher restores it after each trial.

```mermaid
flowchart LR
    P[Power on or reset] --> F[Raspberry Pi firmware]
    F -->|Default config.txt| L[Linux]
    L -->|One-shot reboot| T[Firmware reads tryboot.txt]
    T -->|First test| V[Marked Linux]
    V -->|Normal reboot| F
    T -->|Later test| M[MantOS ARMv6]
    M -->|Watchdog or approved recovery| F
```

Do not use kexec. The old kexec tests did not prove MantOS entry and are not part of the current recovery path. See [Hardware and boot architecture](#hardware-and-boot-architecture) for the file-selection sequence.

## Raspberry Pi Zero W

The board check also accepts the Zero and the Zero W, which have the same BCM2835 as the B+ but no USB hub and no wired network. On 2027-01-02 the system image ran on a Zero W Rev 1.1: started once with `tryboot` from DietPi, it ran for its set time and restarted into Linux. This was told only from the time until Linux started again (74 s with `--seconds 30`, 131 s with `--seconds 90`, 46 s for a plain reboot), as nothing of MantOS can be read there yet: no display, serial adapter or log was used. Nothing shows how far the card reading got. The board has no network in MantOS until there is a [Wi-Fi driver](https://github.com/NeanderThaler/MantOS/issues/378), and its card has no p3, so there are no programs. The rules below are for the B+ and its card.

## The log on the card

`/MANTOS.LOG` is a preallocated MLGR v1 diagnostic file on p3. It is not a firmware boot file and not a normal mounted file system for MantOS. Each slot is exactly 512 bytes. Slot 0 contains the marker written by Linux. Later slots contain one record each, followed by zero padding. Empty slots are zero. A record holds a run ID, sequence, stage, elapsed microseconds, error code, text payload and checksum. The format is in [log.rs](../kernel/shared/src/log.rs).

The operator approved creation from Linux with `mlgr_log_prepare.py create`. The tool refuses to replace an existing file. On this card, p3 starts at sector 13254656 and is 1 GiB. The current log starts at card sector 13258896 and has 64 slots. Linux created the file and marker; MantOS did not create it.

Before a build or run, unmount p3 in Linux. Use the whole-card device to read the layout:

```sh
sudo python3 tools/misc/mlgr_log_prepare.py locate /dev/mmcblk0
```

The output gives `first_lba`, `slots`, `marker_run_id` and `next_slot`. Build with those exact values. The image checks that p3, the file location, contiguous sectors, slot count and marker all match. It writes only the next free slot. After writing, it waits for the card and reads the slot back. It never creates files, changes FAT or directory data, or uses DMA.

After a clean unmount, mount p3 read-only and decode the file:

```sh
sudo mount -o ro /dev/mmcblk0p3 /mnt/mantos-p3
sudo python3 tools/misc/mlgr_slot_decode.py /mnt/mantos-p3/MANTOS.LOG
sudo umount /mnt/mantos-p3
```

The decoder reports each slot, record and damage. `--jsonl` gives JSON lines. Unmount before any later card write.

## How to do a run

All commands here are examples. They do not authorize a board run. Build in WSL from the repository root. See the [ARM build guide](../kernel/arm/rust/README.md) for the pinned toolchain and image-specific commands.

### 1. Preflight and emulation

1. Confirm general approval still covers the exact action. Ask for anything beyond the recovery rules.
2. Build the candidate offline. Run its ARM tests, QEMU checks and host tool tests. Use card and device-tree copies from the board when the check supports them.
3. Record the image size, full SHA-256, run ID and log layout. Never rename an image to match a launcher pin.
4. Check the Linux model, mounts, kernel, services, boot ID, `tryboot=0` and no pending kexec image. Compare all seven Linux boot files with independently trusted hashes: `kernel.img`, `initramfs`, `config.txt`, `cmdline.txt`, `kernelpi.img`, `cmdprobe.txt` and `tryboot.txt`.
5. Run the read-only [preflight](../tools/pi/pi_preflight.py). Supply the local firmware snapshot, a separate candidate and independently supplied hashes. `unavailable` is valid only for a confirmed absent vendor interface. A passing check cannot authorize boot.

Run the offline tool tests without contacting the Pi:

```sh
python3 -m unittest discover -s tools/pi -p 'pi_*_test.py'
python3 tools/misc/mlgr_log_prepare_test.py
python3 tools/misc/mlgr_slot_decode_test.py
```

### 2. Staging

The system images need their [programs](#programs-on-the-sd-card) on p3. The tools below do not copy them.

Use a private root-owned bundle on the Pi with [pi_launch.py](../tools/pi/pi_launch.py), [pi_preflight.py](../tools/pi/pi_preflight.py), [pi_trial.py](../tools/pi/pi_trial.py) and the exact image. Verify all four hashes. Run with `/usr/bin/python3 -EsB`.

The launcher is dry-run by default. `status` only reads. `stage` writes and verifies only the alternate configuration and temporary files. It requires `--apply --boot-id CURRENT_BOOT_ID`. It refuses unexpected paths, symlinks and changed baselines. `pi_trial.py` saves the Linux alternate as `mt3b.bak`, stages `mt3b.img` and `mt3b.new`, syncs and verifies them, then switches `tryboot.txt`.

Do not interrupt power during staging. A recognized `partial` state needs `restore`, not another boot. Unknown bytes or mismatched backups need manual review.

### 3. Launch

Start the packet receiver or other independent observation first. Then run the launcher `test` action once. It accepts only a verified staged set and requests one orderly `reboot 0 tryboot`. It does not install a new image.

Record the start time, run ID, LED or packet evidence and any intervention. Do not automatically retry. Wait for Linux and SSH. Most observed returns took about 3–5 minutes; system-image runs take longer because of their configured runtime.

### 4. Restore and compare

After return, use the new boot ID. Check the changed boot ID, vendor Linux, `tryboot=0`, normal root and command line, and healthy services. Run the launcher `restore` action with `--apply --boot-id NEW_BOOT_ID`. It restores the Linux-only alternate even if application services are down.

Verify readback before removing only known temporary files. Compare all seven boot-file hashes and the partition table. For log runs, compare card sectors too: only the expected free log slots may differ. Check Linux for card, filesystem and voltage errors. Save both failures and successes.

## Results on the board

The RTL8188CUS firmware probe is opt-in. For a local `--usb-diagnosis` build,
set `MANTOS_RTL8188CUS_PROBE_FIRMWARE` to the absolute path of the separately
supplied `rtl8192cufw_TMSC.bin` used by this adapter under Linux
([`fetch_proprietary.py pi`](../tools/build/proprietary/README.md) fetches it). Do not commit
the blob or publish the trial image. Use the board checker with
`--rtl8188cus-firmware` to require the firmware-ready marker, or
`--rtl8188cus-receive` to collect the three-second passive receive result.
Use `--rtl8188cus-beacons` when the run must prove that at least one beacon
was decoded, or `--rtl8188cus-factory` to verify the factory board type from
read-only eFuse access. These checks are passive by default. For the separate
transmit trial, additionally set `MANTOS_RTL8188CUS_ACTIVE_PROBE=1` when building
and run the board checker with `--rtl8188cus-tx`. That image sends one standard
wildcard probe request on channel 6; the check requires a response addressed
to the adapter, not just a successful USB transfer. To test association, also
set `MANTOS_RTL8188CUS_JOIN_SSID_FILE` to a local file containing only the raw
SSID bytes (no trailing newline) and use `--rtl8188cus-join`. This test is
limited to channels 1–11 and WPA2-PSK/CCMP without required management protection.
Use `--rtl8188cus-eapol` to also require receipt of the first WPA2 key message.
The EAPOL diagnostic does not reply to that message. For a separate handshake
trial, build with `MANTOS_RTL8188CUS_TRIAL_KEY_FILE` pointing to a freshly
generated 32-byte random file at `target/rtl8188cus-trial.key`, and run the
checker with `--rtl8188cus-wpa PATH_TO_ENV`. The checker reads `WIFI_NAME` and
`WIFI_PASSWORD` locally and sends a sealed PMK to the diagnostic over wired
Ethernet. Do not share or retain the trial key or distribute the image. This
trial verifies message 3 and submits message 4 only after CCMP key RAM readback
passes. It then attempts DHCP over protected Wi-Fi with an isolated client.
The client allows unicast replies before address configuration so the trial can
test pairwise traffic separately from group decryption. It uses the same DHCP
client and IPv4/UDP codecs as Ethernet, which only carries diagnostics during
the DHCP-only trial. For a short application handoff test, also set
`MANTOS_RTL8188CUS_HTTP_TRIAL=1` and `MANTOS_RTL8188CUS_HTTP_PEER` to the test
host's wired IPv4 address. After logging its lease, the diagnostic gives the
existing network stack to Wi-Fi and pauses Ethernet data service. Run the board
checker with `--rtl8188cus-http` to verify the complete index at the Wi-Fi
address, and add `--rtl8188cus-dns` to require an IPv4 answer from the standard
`nslookup` program using the DHCP-provided resolver. The standard `fetch`
program also requests `/mantos-wifi` on the
peer's TCP port 49184. This bounded test does not renew the lease or establish
production Wi-Fi support.
If an AP accepts association but does not start WPA2 within two seconds,
the probe continues scanning later channels within the original time budget.
The `rtl8188cus key RX` line summarizes nonempty USB reads while waiting for
message 1: malformed descriptors, reads with trailing bytes, and single data
frames addressed to this station from the associated AP (hardware errors,
other clean data, or recognizable EAPOL). It logs no packet contents. A zero
count cannot establish that the AP did not transmit over the air.
The association retry counter counts delivered responses with the retry bit and
the original sequence number. A retry suggests the AP missed the ACK; no
observed retries do not prove that the adapter sent an ACK.
If the image exceeds the 2 MiB limit, set `MANTOS_PI_WIFI_TRIAL_IMAGE=1`
and `CARGO_PROFILE_RELEASE_OPT_LEVEL=z` for the board build. The compact image
omits `/bin/tunnel`; the normal build and firmware size limit are unchanged.

One successful run is not proof for every later build. “Extra offline time” is measured against an ordinary reboot and includes the second firmware load. Image hashes are included only where they help identify a run.

| Date | What was tested | Result | Number that matters |
| --- | --- | --- | --- |
| 2027-01-01 | System image after the builders were refactored, built by `board_build.sh` | **Passed** | `BOARD OK` and `ALL CORRECT`; 201 programs at once; Linux answered after 195 s. Boot files, partition table and p3 unchanged. Image 1,935,616 bytes, `52fbe0e43a98…` |
| 2027-01-01 | Full network and recovery run of the latest-master system image | **Passed** | All checks correct; 201 programs at once; Linux answered after 193 s. Boot files, partition table and p3 unchanged. Image 1,928,856 bytes, `067b0f29d920…` |
| 2026-12-28 | RTL8188CUS USB register probe ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Read passed; Linux and card state restored | `0bda:8176`, hub port 4, `SYS_CFG=0x04400735`; image `cb4fea1af44a…` |
| 2026-12-28 | RTL8188CUS USB port reset and re-enumeration ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Same register value before and after reset; Linux and card state restored | `SYS_CFG=0x04400735` twice; image `7349517185b0…` |
| 2026-12-28 | RTL8188CUS digital power-up and firmware startup ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Firmware ready; Linux and card state restored | Firmware `0x0058` ready at 2.43 s; image `10795dc1afd5…` |
| 2026-12-28 | RTL8188CUS passive USB receive after queue setup ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | LLT and firmware ready; no frames received | 0 packets and 0 beacons in 3 s; image `3895fe52a545…` |
| 2026-12-28 | RTL8188CUS baseband clock/reset preamble ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Preamble completed, but no frames received | Preamble at 2.39 s; 0 beacons in 3 s; image `ad548ad002ae…` |
| 2026-12-28 | RTL8188CUS factory board identification ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Valid factory map, standard USB dongle profile | `Dongle`; image `74856e6ec43e…` |
| 2026-12-28 | RTL8188CUS passive reception with the standard radio profile ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Decoded beacons on channel 6 | 38 of 38 packets were clean beacons in 3 s; image `415f0ac2c56c…` |
| 2026-12-28 | RTL8188CUS over-air management transmit ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | One wildcard request, two responses addressed to the adapter | 42 clean frames in 3 s; image `3153ffae235a…` |
| 2026-12-28 | RTL8188CUS authentication and association ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Access point accepted association; no WPA2 key exchange | 129 clean frames; image `c6eb275b12ff…` |
| 2026-12-28 | RTL8188CUS channel search and first WPA2 key message ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Found the configured AP on channel 1 and received valid EAPOL-Key message 1 | Message 1 at 5.10 s; image `8a3178238948…` |
| 2026-12-28 | RTL8188CUS WPA2 exchange ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Verified message 3 and submitted message 4; did not install data keys | 232 clean frames; image `de7ca97cb18a…` |
| 2026-12-28 | RTL8188CUS CCMP receive key installation ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Group CAM control word readback differed; no protected traffic proven; Linux and card state restored | Group slot 2; image `fa010d8ae3c3…` |
| 2026-12-28 | RTL8188CUS BSSID-matched CCMP keys ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Both keys passed CAM readback; message 4 submitted; no protected payload verified | Group slot 5 independent of key ID; image `53c3b74bac1a…` |
| 2026-12-28 | RTL8188CUS isolated Wi-Fi DHCP ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Protected DHCP submitted over USB, but no verified protected reply or lease; Linux and checked card state restored | First submission at 5.37 s; image `0ae76143bc68…` |
| 2026-12-28 | RTL8188CUS security configuration retest ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Received a protected frame from the AP without verified hardware decryption; no DHCP lease; Linux and checked card state restored | Protected RX at 10.14 s; image `6bfa728012a6…` |
| 2026-12-28 | RTL8188CUS station-mode retest ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | AP group frame arrived with `cipher=0`, `swdec=true`; no verified DHCP reply or lease; Linux and checked card state restored | Protected group RX at 5.12 s; image `1296d06a6a6…` |
| 2026-12-29 | RTL8188CUS unicast DHCP retest ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Emulator passed; board voltage preflight refused to reboot, so no hardware result | Image 2,039,472 bytes; Linux reported `throttled=0x50000` |
| 2026-12-29 | RTL8188CUS unicast DHCP board trial ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Association accepted; WPA2 message 1 timed out before DHCP could run. Linux and checked card state restored | Channel 6; image `5d3e2f19e25b…`; historical power flags allowed |
| 2026-12-29 | RTL8188CUS scan fallback ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Resumed scanning exactly two seconds after channel 6 association; no usable AP found before the deadline. Linux and checked card state restored | 14.35 s association, 16.35 s fallback; image `9d921f305682…` |
| 2026-12-29 | RTL8188CUS EAPOL source-address retest ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Channel 6 accepted association, but no recognized EAPOL arrived before scan fallback. Linux and checked card state restored | 9.30 s association, 11.30 s fallback; image `863efb8adcb8…` |
| 2026-12-29 | RTL8188CUS WPA2 USB receive counters ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | No malformed USB reads, trailing bytes, or data from the associated AP addressed to this station in the key window. No lease. Linux and checked card state restored | 8.46–10.46 s; image `bfa38d90bcd4…` |
| 2026-12-29 | RTL8188CUS adapter receive-filter readback ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Station-mode setup did not change the two sampled registers; no WPA2 message 1 or DHCP. Linux and checked card state restored | RX config `0x00002809`, data map `0xffff` before and after; image `e6b97d22926c…` |
| 2026-12-29 | Linux control test for RTL8188CUS ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Same USB adapter and permanent station MAC connected with WPA2 and acquired IPv4 via DHCP; temporary profile removed and radio restored to disabled | Channel 6 (2437 MHz), −40 dBm; wired defaults unchanged |
| 2026-12-29 | RTL8188CUS association ACK diagnostics ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | AP retried the response in both trials; station-address matching alone did not restore WPA2. Both returned to Linux with checked SD state unchanged | 3 retries with RX config `0x2809`, 1 with `0x280e`; hardware only |
| 2026-12-29 | RTL8188CUS legacy response rates and SIFS ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | WPA2 message 1 received, message 3 verified, message 4 submitted, and hardware-decrypted data received. No DHCP lease; a subsequent group frame was not decrypted. Linux and checked SD state restored | Response mask `0x015f`; SIFS 10 us; image `1b6067ad37a3…`; hardware only |
| 2026-12-29 | RTL8188CUS Wi-Fi DHCP ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Removed an extra eight-byte trim from hardware-decrypted frames. The shared DHCP client accepted a unicast offer and acquired a lease using Wi-Fi only. Group decryption remains unverified; Linux and checked SD state restored | Offer at 10.97 s, lease at 11.02 s; image `59041760644a…`; hardware only |
| 2026-12-29 | RTL8188CUS group-key lookup ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Disabled indexed default-key lookup for group RX. Both trials acquired a Wi-Fi lease; neither produced a validated decrypted group frame. Linux and checked SD state restored | Security config `0x4f`; leases at 11.29 s and 11.12 s; hardware only |
| 2026-12-29 | RTL8188CUS wired broadcast probe ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Wi-Fi DHCP passed. The wired broadcast produced no matching decrypted Wi-Fi frame; whether the AP forwarded it is unknown. Linux and checked SD state restored | Lease at 9.52 s; image `4a17cee53a9a…`; hardware only |
| 2026-12-29 | MantOS application HTTP over RTL8188CUS ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Web server returned the exact index at the Wi-Fi lease address with Ethernet data paused; wired peer also received `fetch`'s GET from the Wi-Fi lease and sent a 200 response. Linux and checked SD state restored | Initial inbound-only trial failed with unresolved ARP; bidirectional test image `9bbf56c2e87d…`; hardware only |
| 2026-12-29 | MantOS application DNS over RTL8188CUS ([#283](https://github.com/NeanderThaler/MantOS/issues/283)) | Full Wi-Fi HTTP page verified again; `nslookup example.com` returned an IPv4 address with Ethernet data paused. Linux and checked SD state restored | DNS check 1.31 s; image `9d3f8adc5bcc…`; hardware only |
| 2026-12-20 | Linux backup | Passed | 92 MiB firmware archive |
| 2026-12-21 | Linux-only `tryboot` rehearsal | Passed twice | SSH returned in about 3 min 10 s |
| 2026-12-21 | Assembly reset probe | Passed | Three slow ACT flashes; Linux in 3 min 16 s |
| 2026-12-21 | First Rust firmware trial | Recovery passed; entry unknown | 368 bytes; no LED observation |
| 2026-12-21 | Second Rust firmware trial | Recovery passed; entry unknown | 368 bytes; no LED observation |
| 2026-12-21 | Ethernet trial, run `1328167070` | No packets | None in 100 s |
| 2026-12-21 | Ethernet trial, run `387019177` | No packets | None in 120 s |
| 2026-12-21 | Linux-assisted ARMv6 codec fixture | Passed; not native MantOS | Six events and challenge reply |
| 2026-12-22 | First read-only SD log probe | Recovery passed; entry unknown | 46,465 bytes; no LED observation |
| 2026-12-22 | Second read-only SD log probe | Passed by timing | 77.3 s offline; 63.7 s extra |
| 2026-12-22 | One-record SD log write | Passed | 77.1 s offline; slot 1 |
| 2026-12-22 | Logged Ethernet, run `1839309123` | Stopped at USB power | 123.4 s extra; timeout at 0.5 s |
| 2026-12-22 | Native Ethernet, run `1733765301` | Passed | Six events and verified reply; 99,118 bytes, `1586dddfcb6f…` |
| 2026-12-22 | Kernel self-test | Passed on second run | 63.3 s extra; first run reset early |
| 2026-12-22 | Status display | Passed twice | 318 s and 318.5 s extra |
| 2026-12-22 | Status display and web server | Passed | 390/390 pages; 388/390 pings |
| 2026-12-22 | Status display and telnet shell | Passed | 182 further sessions plus page loads |
| 2026-12-22 | Memory allocation | Passed twice | 439 MiB filled and checked |
| 2026-12-22 | Dynamic process tables | Passed twice | 1,000 programs in 23.4 s |
| 2026-12-22 | DHCP, DNS, `ping`, `/tmp` and files over the network | Passed twice | Up 733 KB/s, down 27 KB/s |
| 2026-12-22 | Faster sending, `alloc` | Passed | Up 774 KB/s, down 799 KB/s |
| 2026-12-23 | Shell on the display, USB keyboard, new USB thread | **Failed** | The shell appeared, the network did not |
| 2026-12-23 | Network first, password, `fetch`, messages, kernel log, 960x600 picture from the firmware | Passed, except the USB keyboard | Network up after 2.3 s; up 775 KB/s, down 793 KB/s; 201 programs; ports of the keyboard had no power; `ec5054892c64…` |
| 2026-12-23 | The same with powered USB ports, and `restart` | Passed, except the USB keyboard; HDMI text readable | Keyboard seen as a slow device, but asked with packets that are too large; up 763 KB/s, down 789 KB/s; `489be6b90f7f…` |
| 2026-12-23 | USB keyboard (low speed, behind the hub) and shell on the display | **Passed** | Keyboard found after 1.6 s, programs started by typing; up 737 KB/s, but down 552 KB/s while it is polled; `2a04702a6ee3…` |
| 2026-12-23 | Keyboard and empty ports asked less often | Passed | Up 829 KB/s, but still down 524 KB/s: the thread slept until the next clock tick after sending; `894968538598…` |
| 2026-12-23 | Looking for answers at once instead of at the next clock tick | **Passed** | With the keyboard plugged in: up 3,872 KB/s, down 3,341 KB/s; 200 programs over the network in 1.7 s instead of 6.7 s; `f2c49f721d80…` |
| 2026-12-23 | Files with a running clock, protected program memory, random TCP numbers, answer to Ctrl+C | **Passed** | Messages between programs: 0.7 ms for 4 KiB, 90 ms for 1 MiB in shared memory; up 2,602 KB/s, down 3,745 KB/s; `0376463cd3a3…` |
| 2026-12-23 | Module manager; the watchdog notices a USB thread that hangs | **Passed** | A module crashed on purpose, its fallback answered, and a new version replaced it, all in 1.2 s; up 1,937 KB/s, down 3,065 KB/s; `342b748f86f1…` |
| 2026-12-23 | The same, merged with the code for the tablet | **Passed** | Up 2,698 to 2,778 KB/s, down 3,156 to 3,897 KB/s in three rounds; messages: 0.5 ms for a small one, 60 ms for 1 MiB; `ca82761e0ad8…` |
| 2026-12-23 | Milestone 3 so far: clock and date from the internet, kernel of up to 3 MiB, driver for USB sticks (no stick connected) | **Passed** | The date was right to the second; up 2,426 to 2,869 KB/s, down 2,924 to 3,682 KB/s; messages were slower than before: 0.9 ms for a small one, 120 ms for 1 MiB; `6e41c135a219…` |
| 2026-12-24 | Pipes in `msh`; only the programs that an event concerns wake up | **Passed** | Messages: 0.27 ms for a small one (0.94 ms in the run before), 60 ms for 1 MiB (120 ms); 200 programs started in 1.2 s (2.1 s); up 2,605 to 3,142 KB/s, down 3,207 to 3,969 KB/s; `9cbdd12b2f1e…` |
| 2026-12-24 | Files on a USB stick (none connected), HDMI drawn only after changes, image of 1 MiB | **Passed** | Messages: 0.29 ms for a small one, 50 ms for 1 MiB; 200 programs started in 0.9 s; up 2,312 to 2,776 KB/s, down 3,357 to 4,276 KB/s; `908b5973f75e…` |
| 2026-12-24 | Kernel stacks of 32 KiB instead of 16, merged with the sharp tablet desktop | **Passed** | No stack was nearly full; up 2,604 to 3,274 KB/s, down 3,320 to 3,713 KB/s in three rounds; messages: 0.8 ms for a small one, 60 ms for 1 MiB; 201 programs in 2.1 s; `b9fb58fea219…` |
| 2026-12-24 | Milestone 3 with the new loader for programs of any size (no large one started) and larger kernel stacks | **Passed** | No stack was nearly full; messages: 0.27 ms for a small one, 50 ms for 1 MiB; up 2,498 to 3,555 KB/s, down 3,553 to 4,155 KB/s in three rounds; 201 programs in 1.1 s; `bb18722a3475…` |
| 2026-12-24 | A program of 3 MiB with 100 arguments, open files, `cp` and `mv` with a long name in `/tmp`; no USB stick connected | **Passed** | The program was sent, copied, renamed, and ran twice in 0.7 s; 2.2 MB of memory in use instead of 3.1 MB; messages: 0.23 ms for a small one, 110 ms for 1 MiB (50 ms in the run before); up 2,553 to 2,890 KB/s, down 3,223 to 4,039 KB/s; 201 programs in 1.1 s; `fb6a3f8aae4b…` |
| 2026-12-24 | Network frames leave at once, the USB thread looks for answers for 20 ms, appending to a file no longer follows its whole chain | **Passed** | Up 3,047 to 4,057 KB/s, down 3,546 to 4,383 KB/s; a small web page: 0.7 ms to the first byte and 0.8 ms more to the end (Windows itself needs about 14 ms to connect, also to Linux on this board); messages: 0.16 ms for a small one, 50 ms for 1 MiB; 201 programs in 0.6 s; `1b8a90d88eb0…` |
| 2026-12-24 | Folders of any size, the time of files, the reason for the end of a program, an unchanged crate from crates.io | **Passed** | `ls -l` shows the time of a new file; a crash is named; 100 KB compressed and unpacked twice in 0.5 s; up 3,226 to 4,049 KB/s, down 3,532 to 4,320 KB/s; messages: 0.23 ms for a small one, 50 ms for 1 MiB; 201 programs in 0.7 s; `cf983e30eeb9…` |
| 2026-12-24 | Milestone 3 merged with `tunnel`, which was in the image but not configured | **Passed** | Up 3,244 to 3,959 KB/s, down 3,577 to 4,068 KB/s; 2.1 MB of memory in use; messages: 0.16 ms for a small one, 50 ms for 1 MiB; 201 programs in 0.6 s; `7ef0ec5e842e…` |
| 2026-12-22 | Isolated ST7789 test image | First run failed; second passed | All 57,600 pixels in second run |
| 2026-12-25 | Read-only backup of p3 before kernel-set work | Passed | Archive checksum and contents verified; p3 unmounted; no writes |
| 2026-12-28 | Rust `std` on the Pi 1 B+: TLS, stack growth, 200 threads, synchronization, cleanup, unwinding and abort | **Passed** | 13 checks in 1.68 s using RAM only for programs; exit codes 101 and 1. Linux answered after 188 s. Boot files, partition table and p3 unchanged. Image 1,434,848 bytes, `bd3a8509d092…` |

### Read-only SD log probe (2026-12-22; passed)

The final read-only image found the verified log and marker without writing. Linux returned after 77.3 seconds, compared with 13.6 seconds for an ordinary reboot. The extra 63.7 seconds match a pass plus another firmware load. No LED observation was reported. Boot files, partition table and the first 8 MiB of p3 stayed unchanged.

### One-record SD log write (2026-12-22; passed)

The write image appended run ID `1932657331` to slot 1 after 958,784 microseconds. Only card sector 13258897 changed in the first 8 MiB of p3. All seven boot hashes and the partition table stayed unchanged. Linux returned without intervention.

### Logged Ethernet trial (2026-12-22; stopped at the power request)

The log showed that the device tree was accepted. The USB power request then timed out after 0.542 seconds. USB, the hub and the network chip were not touched. The board stayed offline 123.4 seconds longer than an ordinary reboot. Only the two expected log sectors changed.

### Native Ethernet trial (2026-12-22; passed)

The PC received sequences 0 to 5 and verified a random challenge reply. The log shows USB power answered after 527,649 microseconds. The hub and `0424:ec00` were found at address 2. The link ran at 100 Mbit/s full duplex. Eight frames were sent and five received. Only log slots 4 to 11 changed.

### Kernel self-test (2026-12-22; passed)

The second image ran threads and the PC programs in protected memory. It took 63.3 seconds extra, matching a 60-second run plus firmware loading. The first image reset early because idle-thread sleeping delayed the programs. The scheduler was fixed. Program text was not observed on the board.

### Status display on the board (2026-12-22; passed)

The status program ran for five minutes twice while other programs started, computed, failed and ended. The last picture contained the clock at 0:05:11 and `status` running. One picture was read back with `pi_panel.py`; the other was watched live. Extra offline time was 318 and 318.5 seconds.

### Web server on the board (2026-12-22; passed)

The PC loaded 390 of 390 pages and completed 388 of 390 pings. A further 260 loads, including eight at once, all passed. Extra offline time was 619 seconds; 618 were expected. Pulling the cable during a run was not tested.

### Shell over telnet on the board (2026-12-22; passed)

The shell ran for ten minutes beside the web server and display. Commands, process control, two sessions and a refused third session all behaved as expected. A further 182 sessions with page loads passed. Extra offline time was 619 seconds.

### All memory on the board (2026-12-22; passed)

Two one-minute runs used pages from about 440 MiB. The second run also used growing stacks. Programs filled and checked 439 MiB without a wrong byte. Extra offline time was 78.3 and 81.6 seconds. Out-of-memory handling was tested only in the emulator.

### A thousand programs at once on the board (2026-12-22; passed)

Two runs started 300 and then 1,000 sleeping programs. The second took 23.4 seconds. Their stacks and page tables used 55 MiB. The web page and shell stayed responsive, and all programs ended after the shell closed.

### Network services on the board (2026-12-22; passed)

Two runs of one minute with the image `87156e81836f…` (520,308 bytes). The router gave the address, gateway and DNS server. `nslookup` and `ping` reached `example.com` on the internet in 20 to 40 ms. The PC sent a program to `/tmp` with `curl`, and it ran. 300 KB came back unchanged; a wrong password was refused. 200 more programs ran beside this. Extra offline time was 79.7 seconds in the first run. Boot files, partition table and p3 were unchanged.

Sending from the board was slow, because MantOS waited for the confirmation of each segment.

### Faster sending and `alloc` on the board (2026-12-22; passed)

One run of one minute with the image `854db463e3e1` (551,236 bytes), made with the scripts of the [raspberry-pi skill](../.github/skills/raspberry-pi/SKILL.md#run-mantos-on-the-board). MantOS now sends several segments before it waits. 1 MB went to the board with 774 KB/s and came back unchanged with 799 KB/s, instead of 27 KB/s before. The program `worker` used a heap with `alloc`. Name lookup, `ping` to the internet, a program sent over the network and 200 more programs worked too. Linux answered after 245 seconds; its own start takes about 165 of them. Boot files, partition table and p3 were unchanged.

### Shell on the display and the new USB thread (2026-12-23; failed)

One run of one minute with the image `154adce1087b` (642,860 bytes). The shell appeared on the display. MantOS did not appear in the network, although the emulated Pi had passed all checks. The new USB thread serves the network chip and the keyboard, so the keyboard probably did not work either; nobody typed. Linux came back after 246 seconds as usual, and the card was unchanged. The image with the hash `854db463e3e1` is the last one with a working network.

### Card speed on the board (2027-01-02; passed)

One run of one minute with the image `e69eb6e3fd66` (1,973,336 bytes), built with `--sd-speed`. All 7 settings read the same data, and the speeds are in [How fast the card is read](#how-fast-the-card-is-read). Linux answered after 186 seconds. Boot files, partition table and p3 were unchanged.

### Fast reads in the driver on the board (2027-01-02; passed)

One run of one minute with the image `a7eb059f4354` (1,974,496 bytes), built with `--sd-speed`, after the speed test had changed to use the [driver](../kernel/arm/rust/src/sdhost.rs) for all reads. All 7 settings read the same data as in the run before. CMD18 with 4 bits at 25 MHz gave 8.6 MB/s through the driver, against 9.9 MB/s with the test's own code before; the other settings were unchanged. Linux answered after 188 seconds. Boot files, partition table and p3 were unchanged. The module loader itself has not run on the board, as the card holds no module files.

## Lessons

- A GPIO register error selected GPIO49 instead of ACT GPIO47 and used the wrong watchdog clear masks. Check both register address and value.
- USB power took 0.528 seconds. The old 0.5-second limit was too short. The fixed image sends requests separately and allows three seconds.
- kexec did not return in the old tests. It is no longer part of recovery.
- A boot ID change and SSH return prove recovery, not MantOS entry. Use an observed LED, packets or the SD log.
- QEMU has neither the USB hub with the network chip nor transactions through a hub. A change to the USB code is not finished before a run on the board.
- QEMU does not model all watchdog, cache, card timing or real network behavior. Keep a board check for those claims.
- RAM diagnostic buffers do not survive reset. Use the SD log or another independent observation.

## Related documentation

- [ST7789 display](st7789-display.md)
- [ARM images and builds](../kernel/arm/rust/README.md)
- [Shared library](../kernel/shared/README.md)
- [Repository README](../README.md)
- [Raspberry Pi one-shot `tryboot` semantics](https://github.com/raspberrypi/documentation/blob/master/documentation/asciidoc/computers/raspberry-pi/bootflow-eeprom.adoc#fail-safe-os-updates-tryboot)
- [BCM2835 watchdog registers](https://github.com/raspberrypi/linux/blob/16ae2649dcfadf9d81445b1177a3191efa3cb82e/drivers/watchdog/bcm2835_wdt.c#L102)
