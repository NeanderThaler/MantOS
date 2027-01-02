# Galaxy Tab S

## What runs on the tablet today

The tablet is a Samsung Galaxy Tab S 10.5 LTE (SM-T805, codename `chagalllte`). LineageOS is its normal system. MantOS runs for a while (10 minutes unless set otherwise) and then restarts into LineageOS: the desktop, operated by touch and an on-screen keyboard, and in a second view the kernel messages and the picture of the `status` program, while other programs come and go. With the chip's firmware it joins a WPA2 Wi-Fi network and serves the web page and a telnet shell there. The self-test of the ARM kernel also passes. The plan is in [issue #56](https://github.com/NeanderThaler/MantOS/issues/56).

Over the micro-USB cable, the PC sees the log and has a shell, see [USB console](#usb-console). [Buttons and touch](#buttons-and-touch) operate the desktop, and a [microSD card](#microsd-card) appears in `/sd`. The desktop shows the battery from the MAX17050 fuel gauge, scaled as Android does (99 % of the cell counts as full), with a bolt while the cable supplies power. MantOS also reports through the log that LineageOS shows after a restart. Not yet tried on the tablet: exFAT and FAT16 cards, and starting MantOS with the key combination (Home + Volume Up + Power) instead of from the PC.

## Hardware

| Part | Finding |
| --- | --- |
| Processor | Exynos 5420, Cortex-A15, 32-bit ARMv7; MantOS starts in supervisor mode, non-secure |
| Memory | 3 GB from `0x20000000` |
| Start | The bootloader loads an Android boot image at `0x20008000` with MMU and caches on; `r2` points to ATAGs, not a device tree |
| Log | Android's RAM console, 2 MB at `0x40000000`, survives restarts |
| Watchdog | `0x101d0000`, unmasked in the power management unit at `0x10040000` |
| Screen | 2560×1600, the bootloader's picture at `0x67000000`; bit 4 of `0x144201a4` keeps it updating |
| Wi-Fi | Broadcom BCM4354 on the SDIO controller `0x12210000`, enabled by pin GPY7(7), 32 kHz clock from the S2MPS11 power chip |
| USB | DesignWare USB3 controller 2.00a at `0x12000000`, its PHY at `0x12100000`, powered by bit 0 of `0x10040704`; the data lines go through the switch of the MAX77803 (I²C `0x25` on GPB3.6 and 3.7) |
| Buttons | Volume Up GPX0.2, Volume Down GPX0.3, Home GPX0.5, Power GPX2.2, low while pressed |
| Touch | Synaptics (RMI4, function F12) at `0x20` on I2C0, reports 2560×1600, attention on GPX1.6; supplies LDO24 (3.3 V) and LDO32 (1.9 V) |
| microSD | Controller `0x12220000`, card detect GPX2(4), GPY2(0) switches the card, supply LDO19 and signal lines LDO13 of the S2MPS11 |
| 2D accelerator | FIMG2D 4.x at `0x10850000`, clocked with 333 MHz, memory management units at `0x10a60000` and `0x10a70000` |

The tablet's kernel may take the first 4 MiB of RAM, because the Wi-Fi firmware is part of it (if it is in the image; read from the card, it is not). The 16 MiB from `0x20800000` are reserved for the picture of the desktop, and the MiB behind them for the Wi-Fi files from the card.

## 2D accelerator

[g2d.rs](../kernel/arm/rust/src/tab/g2d.rs) drives the 2D accelerator of the processor (FIMG2D 4.x), which fills rectangles and copies images, also scaled. The desktop draws a picture of the screen's size, 2560×1600, which the accelerator copies to the screen.

The desktop itself works with 1280×800: the kernel draws each of its pixels 2×2 and its characters with the 16×32 version of the font, so windows and the taskbar stay large enough for fingers, and text is sharp. The wallpaper has the screen's own size. There is no choice of screen sizes on the tablet.

The test image of the accelerator (below) measures a copy scaled by two:

| 1280×800 to 2560×1600 | Time |
| --- | --- |
| 2D accelerator | 4.2 ms |
| Processor | 160 ms |

- Its clock is bit 3 of `0x10018800`, and bit 7 clocks its two memory management units, which must be off. **Reading its registers while the clock is off hangs the whole system.** LineageOS switches the clock off while the accelerator is idle, so do not read them with `devmem` there.
- It does not see the processor's caches: the cache lines of the source are written back before it starts.
- It does not raise an interrupt here; the driver waits for its flag, at most 0.1 s, and resets it after that.

`tablet_build.py --system --g2d` builds an image that fills the screen, copies a test picture scaled by two and a small part of it, checks every pixel and measures both ways.

Every 30 seconds the log says how long the desktop's drawing calls and the copies to the screen took (`UI: desktop drawn` and `shown`). A first picture of the desktop takes about 6 ms to draw and 4 ms to show; small changes such as the status in the taskbar take well below 1 ms.

`tablet_build.py --system --repaint-timing` also measures each full desktop repaint, including the pointer, and adds `UI: desktop repainted` to the same 30-second report when calls occurred. Elapsed times use the kernel's wrapping microsecond clock; totals saturate instead of overflowing. The option is off by default. When enabled, the timer reads the clock twice per repaint and updates a fixed-size counter, without allocating or logging per repaint. These diagnostics describe kernel timing only; a build or emulator cannot establish real display performance.

## Buttons and touch

The bottom 640 rows of the screen are a keyboard in the system's layout (German at first). It types the scancodes of a PC keyboard into the same queue as the Pi's USB keyboard, so the programs are the same binaries. Shift, Ctrl and AltGr count for the next key; Shift twice locks it. Backspace and the keys with arrows and pages repeat.

Two views share the screen:

- **Desktop view:** the [desktop](programs/desktop.md) of the PC, scaled to the screen. It appears with its first picture and is started again if it ends. It starts shells, the calculator, notepad, Task Manager, Control Panel and Wi-Fi settings itself. The keyboard covers its lower part when asked for. There is no disk to save to: a file saved outside `/tmp`, for example by notepad as `demo`, is kept in memory until the restart (also as `/tmp/demo`).
- **Log view:** the kernel's messages and the picture of `status`, above the keyboard. A crash switches here.

In the desktop view a finger is the mouse ([pointer.rs](../kernel/arm/rust/src/tab/pointer.rs)):

| Gesture | Mouse |
| --- | --- |
| Tap | Left click |
| Finger moves | Drag |
| Resting finger (0.6 s) | Right click |
| Two fingers move | Wheel |

Where a finger comes down decides until it lifts, so a drag over the keyboard types nothing. The kernel turns a touch into the movement from the pointer to the finger, so the desktop is unchanged.

| Button | Effect |
| --- | --- |
| Home, short | Shows or hides the keyboard over the desktop; in the log view, leads to the desktop |
| Home, held 1.5 s | Restarts into LineageOS |
| Volume Down, Power | Switches the view, like the View key |

MantOS returns to LineageOS after Home is held, after 5 minutes without a touch or button, and at the latest after 10 minutes. `tablet_build.py --idle` and `--seconds` change the two times, and 0 turns a limit off:

```sh
python3 tools/build/tablet_build.py --system --seconds 0 --idle 0    # stays until Home is held
```

The command `battery` in a shell or over telnet shows the charge and what flows out of or into the battery, to see what the tablet draws; unplug the cable for that. Telnet does not switch the screen on.

The bootloader lets the charger take 475 mA from the cable, less than the running tablet needs. MantOS raises this and the charge current to the values of Samsung's kernel for a port which offers more (1000 mA) and for a wall charger (1800 mA from the cable, 2100 mA into the battery), and goes back when the cable is pulled or the fuel gauge is at 45 °C or more. The charge voltage is not touched.

While the battery supplies the tablet (negative average current), the screen comes on once at 10 % or less. The warning can come again after a reading of 13 % or more, even without charging. At 2 % or less, or 3.4 V or less, six consecutive discharging readings about 10 seconds apart switch the tablet off; a reading with non-negative current or outside those limits resets the sequence. If the combined battery and flow reading fails, that guard step is skipped. It stays off until Power is pressed or a cable is plugged in, which starts it again. A PC port detected as a plain data port instead of a charging port keeps the bootloader's limit, and the running tablet then drains slowly despite the cable.

The host tests use fake readings and registers; they do not measure physical charging, temperature, or shutdown behavior.

After 30 seconds without a touch or button the screen goes off: MantOS blanks the panel and takes its power ([display.rs](../kernel/arm/rust/src/tab/display.rs)), while programs, Wi-Fi, telnet and the web server go on. A button switches it on again, which takes about 0.4 s, and does nothing else. A touch does not: without power to the panel the touch controller reports no finger. The panel forgets its colours without power, so MantOS sends them again. They are computed for each single panel; read them once in LineageOS and give the file to `tablet_build.py --gamma`, without which the screen stays on:

```powershell
adb root
adb shell "dmesg -c >/dev/null; cat /sys/class/lcd/panel/gamma_table >/dev/null; dmesg" > target\tab\panel\gamma.txt
```

`tablet_build.py --screen-off` sets the time in seconds, and 0 leaves the screen on.

Start such an image with `tools/trials/tablet/trial.py run … --stay`, which does not wait for LineageOS. Not tried for hours: whether the battery charges, and the screen being on. After several hours the log in RAM starts over at its beginning, and a reset by the watchdog or the power button may then start MantOS once more before LineageOS.

[ui.rs](../kernel/arm/rust/src/tab/ui.rs) polls 50 times a second, in the thread which also feeds the watchdog. Its lines in the log start with `UI:`: pin states, supply registers, the controller's identity, the first touches and every change of a button. If the controller does not answer, a bus scan follows and the rest goes on.

## Wi-Fi

The chip needs Samsung's firmware and settings, `bcmdhd_sta.bin` and `nvram_net.txt_4354_a1` from `/system/etc/wifi` of LineageOS. They are not part of the repository: `python3 tools/build.py tablet --wifi` without a folder downloads them into the [firmware cache](../tools/build/proprietary/README.md) and uses them from there. With them, MantOS loads the firmware, lists the networks around and, if the build names a network, joins it. The desktop's **Wi-Fi** window can also scan at runtime, show RSSI/channel/security, and connect to a WPA2-PSK network after password entry. The firmware has no WPA2 login of its own, so [wpa.rs](../kernel/shared/src/net/wpa.rs) does the handshake and runtime PMK derivation. A lost link starts the chip over. The build's network is joined again after a lost link or a scan, until the desktop connects to another one.

```sh
python3 tools/build/tablet_build.py --system --wifi <folder with both files> \
    --env <file with WIFI_NAME and WIFI_PASSWORD> --mac <tablet's address> --seconds 150
```

The optional build-time autostart holds the network's name and the key derived from the password: keep it private. Runtime passwords are used only for the connection request. In **Wi-Fi**, **Scan** or F5 lists networks with RSSI, channel and security; select a WPA2-PSK network, enter its 8–63 byte password and choose **Connect**. Other security types are shown but not accepted yet. Restore TWRP after the test. `adb shell cat /sys/class/net/wlan0/address` gives the address, so that the router hands out the same IP as to LineageOS. Telnet and the file server only start if the file also has `MANTOS_PASSWORD` with 8 to 128 characters; the image holds only its hash. See [settings](settings.md).

### Firmware on the card

On 2027-01-02 an image pushed from memory read both files from the card and started the chip. With `--wifi-from-card` instead of `--wifi <folder>`, the image does not contain the two files; `--env` and `--mac` work as above. Such an image is about 550 KiB smaller, so that `tools/trials/tablet/push.py` can send it ([issue #355](https://github.com/NeanderThaler/MantOS/issues/355)). MantOS reads the files from the [microSD card](#microsd-card) before it starts the chip:

| File on the card | Most bytes |
| --- | --- |
| `MantOS/firmware/bcm4354/bcmdhd_sta.bin` | 768 KiB |
| `MantOS/firmware/bcm4354/nvram_net.txt_4354_a1` | 16 KiB |

Copy them from LineageOS, after the screen was unlocked once; `XXXX-XXXX` is the card's folder. Case does not matter in the folder names.

```sh
adb shell mkdir -p /mnt/media_rw/XXXX-XXXX/MantOS/firmware/bcm4354
adb shell "cp /system/etc/wifi/bcmdhd_sta.bin /system/etc/wifi/nvram_net.txt_4354_a1 /mnt/media_rw/XXXX-XXXX/MantOS/firmware/bcm4354/; sync"
```

Both files are read from one folder. If one is missing, empty, too large or unreadable there, MantOS tries `MantOS/firmware/bcm4354/fallback` for both, for example for the files which worked before. Without a usable pair it logs why and leaves Wi-Fi off. The rule for a [kernel on trial](#kernels-on-the-card) still applies: without a network address within three minutes the installed MantOS takes over, so put the files on the card before the first upload. The card is read once at the start, so restart after changing it. The temporary eMMC runtime trial does not read the card, and the eMMC loader images have no Wi-Fi.

Two things to know about the chip:

- Force its clock on (`0x21` to function 1, register `0x1000e`) before reading anything on its backplane, or it stops answering.
- A scan does not always find every network, even a near one. Joining scans by itself.

## USB console

While MantOS runs, the tablet is a serial port on its micro-USB cable (CDC-ACM with the test IDs `1209:0001` of pid.codes), for which Windows uses its own `usbser.sys`. It shows the whole log from the start, and typed lines go to an `msh` of its own. Start this on the PC before or during the run:

```powershell
py tools\trials\tablet\usb_console.py        # --port COM5 if it does not find the port
```

[usb_console.py](../tools/trials/tablet/usb_console.py) needs only Python. It waits for the port, also again after each restart, and keeps what it shows in `target\tab\logs\usb-<time>.txt`. A line `^c` sends Ctrl+C to the running program; Ctrl+C ends the script.

In MantOS a thread polls the controller, without interrupts:

- [usb_power.rs](../kernel/arm/rust/src/tab/usb_power.rs) logs how the bootloader left the MUIC, power and clocks, then connects the data lines and powers the controller.
- [usb_dwc3.rs](../kernel/arm/rust/src/tab/usb_dwc3.rs) runs the controller as a high speed device, [usb_cdc.rs](../kernel/arm/rust/src/tab/usb_cdc.rs) answers the requests.
- [usb_serial.rs](../kernel/arm/rust/src/tab/usb_serial.rs) sends new text of the RAM console and the shell's output, and turns the PC's bytes into keys as [telnetd](programs/telnetd.md) does. Before a reset, also after a crash, it sends the rest of the log.

The values for the registers are those that LineageOS has while adb works, read with `devmem` and `i2cget`. A good run logs `USB: controller ID 0x5533200a`, some `USB: setup` lines, then `USB: port open` and `USB: shell in terminal 1`. Problems show as `USB: not available`, `the soft reset did not finish` or `command … status`; until the port opens, the link state and MUIC registers follow every 3 seconds.

## Kernels on the card

`kernel install FILE` writes a tablet image to the card and marks it as the one to try only after readback matches the original size and SHA-256 ([kernel_store.rs](../kernel/arm/rust/src/tab/kernel_store.rs)). It refuses while the running card kernel is still on trial. Writing took about 15 s for a 2.2 MB image in the earlier physical test; MantOS does nothing else during the operation. The files keep their size, so MantOS changes neither the FAT nor a directory ([card_files.rs](../kernel/arm/rust/src/tab/card_files.rs)). Make them once from LineageOS:

```powershell
adb root
adb shell "cd /mnt/media_rw/XXXX-XXXX/mantos && mkdir -p kernel && cd kernel && dd if=/dev/zero of=a.img bs=1048576 count=3 && dd if=/dev/zero of=b.img bs=1048576 count=3 && for f in state a.sum b.sum; do dd if=/dev/zero of=$f bs=512 count=1; done; sync"
```

Running this again empties the kernels on the card. Do not use it to prepare a test on an existing card. Before any approved test that writes kernel files, back up all five files and verify the backup against the originals. Keep backups private: the images can contain credentials. Do not run a card-only test if the boot image would also write another prepared file, such as `mantos/log.txt`.

The MantOS in the recovery partition is also the loader: when it boots, it reads the kernel from the card, checks its size and SHA-256 and starts it from memory. With Wi-Fi firmware, a trial needs a network address within three minutes. A build without Wi-Fi firmware instead confirms after a minute of running. If a trial fails, the installed MantOS can take over without starting the card image again in that boot; the next fresh recovery boot selects the previous confirmed image, or runs the installed one if none is usable. A confirmed card kernel is not reset for lack of a network. A kernel started with `kernel reload` or with `tools/trials/tablet/push.py` in its default mode does not select a kernel from the card.

`kernel rollback` verifies the previous card image and selects it as current for the next boot from recovery. It needs two previously confirmed card images and does not restart or change the running kernel. An install reuses the older slot, so there is no previous slot to select until the new trial has been confirmed. `kernel version` (also shown by `kernel status` on the tablet) reports the **running** image's `mantos-XXXXXXXX` build ID, matching the build output and boot log.

There is no automatic restart into recovery from MantOS: `restart` returns to LineageOS. A staged or rolled back kernel is selected only on a fresh boot into a recovery partition that already contains a MantOS loader. If recovery instead contains TWRP, deploying MantOS there is a separate operation and requires separate approval.

[PR #145](https://github.com/NeanderThaler/MantOS/pull/145) verified a physical install, trial, confirmation and fallback after a panic. Host tests cover rejecting a damaged image, a one-shot trial that never confirms, failed or partial install writes, mismatched readback and rollback validation. The entry probe models arming the watchdog and a reset during a trial; it does not run the tablet kernel or exercise the real watchdog, Wi-Fi or card controller. Physical rollback, version reporting, network staging, damaged-image fallback, an early hang, a no-network trial and interruption during install remain unverified for this change.

A kernel image holds the Wi-Fi and system passwords it was built with, so whoever takes the card can read them.

## Uploading a new kernel

By default, the running MantOS can start another tablet image from memory, without LineageOS ([reload.rs](../kernel/arm/rust/src/tab/reload.rs)). `tools/trials/tablet/push.py` sends an image over Wi-Fi, starts it and checks that it, and not the installed one, answers afterwards:

```sh
py tools/trials/tablet/push.py target/tab/tab-system.img TABLET-ADDRESS --env .env
```

If the image contains `MantOS/programs/<set>`, `push.py` first creates `/sd/MantOS/programs/<set>` and uploads every file from the matching `card/MantOS/programs/<set>` folder beside the image. A missing matching folder is an error before anything is sent. An image without this reference is uploaded exactly as before.

In the shell it is `kernel reload FILE [SHA256]`. Without a program reference this RAM-only flow does not write the card. With one, the program files are written before the reload; the kernel image itself remains in RAM. The image lasts until the next restart; then the one in the recovery partition runs again. If a reloaded kernel crashes, hangs or has no network address after 3 minutes, the watchdog resets the tablet and the installed MantOS starts again, whose log of the failed run is in `/tmp/previous.log`. A crash of the installed MantOS still leads to LineageOS. Home held, and `restart`, lead to LineageOS from both.

To upload the same image and stage it on the prepared card instead, add `--install`:

```sh
py tools/trials/tablet/push.py target/tab/tab-system.img TABLET-ADDRESS --env .env --install
```

This runs `kernel install FILE`, which writes the image and reads it back. Any referenced program files are uploaded before the install; a failed program upload prevents it. The successful shell response is `kernel: written to the card. It gets one trial start at the next boot from recovery.`; `push.py` accepts only this tablet confirmation, not the PC response. A rejected, missing or ambiguous response is an error. A successful install stages one trial at the next boot from MantOS recovery. It does not reload the running kernel, restart the tablet or make the new kernel active.

`cat /tmp/previous.log` shows the end of the log of the run before, when no LineageOS ran in between: after a reload. It is not kept once that log has grown beyond 256 KiB and wrapped.

## microSD card

MantOS reads the card in the slot and shows its files in `/sd`, where programs can also start (`/sd/mantos/bin/hello`). It takes FAT32, FAT16 or exFAT behind an MBR, a GPT or no partition table, and names any other file system without touching it. FAT32 files can be created, changed, renamed and deleted normally, including the FAT and directory updates needed for those operations. FAT16 and exFAT remain read-only because their drivers currently implement reads only. Raw sector writes are a separate, guarded operation: they remain limited to the prepared log file `mantos/log.txt` and prepared kernel files in `mantos/kernel` (see below), and those mappings are refreshed after filesystem changes. The log writer still accepts only a file which starts with zeros or its own `MANTOS LOG` line.

The [driver](../kernel/arm/rust/src/tab/sdmmc.rs) reads runs of sectors with CMD18 and clocks the card with up to 25 MHz from the MPLL. After a transfer which fails it goes back to 12 MHz. On the tablet (2027-01-02, loaded with `push.py`, with the fix of [#362](https://github.com/NeanderThaler/MantOS/pull/362)), the card ran at 24181 kHz and copying a file of 13 MB from it to `/tmp` went from 0.6 to 1.27 MB/s with the same checksum. That is far below what the card and four data lines allow; the reason is not known yet. Writing was not tested on its own.

### Programs of the system

The tablet image holds no programs. At boot it reads those of `/bin` from `MantOS/programs/<set-id>/` on the microSD card and checks each against the size and SHA-256 built into the kernel ([card_programs.rs](../kernel/arm/rust/src/card_programs.rs)). The build writes the folder to `card/` beside the image (`target/tab/card`, `builds/tablet/card`). Copy it before the first start of a new image, with LineageOS as below or with the file server of the running MantOS into `/sd`:

```powershell
adb root
adb shell mkdir -p /mnt/media_rw/XXXX-XXXX/MantOS
adb push target\tab\card\MantOS\programs /mnt/media_rw/XXXX-XXXX/MantOS/
```

Each build with other programs has its own folder, so the installed kernel keeps its programs while a new one is tried. A missing or damaged file leaves out only that program; **no rescue set is built in**. A new kernel of which programs are missing is not confirmed, and one without network or with missing programs returns after 3 minutes (a build with Wi-Fi). The internal runtime trial (`--emmc-runtime-trial-sm-t805`) leaves the card alone and therefore runs without programs.

### Other files

Prepare the card from LineageOS with the programs of a tablet build. LineageOS mounts the card only after the screen is unlocked once after a restart. `XXXX-XXXX` is the card's folder, as `adb shell ls /mnt/media_rw` shows it:

```powershell
adb root
adb shell mkdir -p /mnt/media_rw/XXXX-XXXX/mantos/bin
adb push target\tab\programs\hello target\tab\programs\top /mnt/media_rw/XXXX-XXXX/mantos/bin/
adb shell "dd if=/dev/zero of=/mnt/media_rw/XXXX-XXXX/mantos/log.txt bs=1048576 count=1; sync"
```

Programs can be at most 256 KiB, and on FAT32 and FAT16 long names must be written exactly as they are stored. `ls /sd`, `cat` and programs such as `/sd/mantos/bin/top` work in the telnet shell. Whoever has the system password can read the card over the network.

After a run, read the log; it ends at the first zero byte:

```powershell
adb pull /mnt/media_rw/XXXX-XXXX/mantos/log.txt
py -c "print(open('log.txt','rb').read().split(b'\0')[0].decode(errors='replace'))"
```

The log is written once a second and when MantOS finishes. A watchdog reset loses the last second, and a crash report is not written, as memory cannot be trusted then; LineageOS still shows it.


## LineageOS from recovery

The current layout keeps MantOS in `RECOVERY`; `BOOT` still holds the unchanged
LineageOS boot image. Moving MantOS into `BOOT` and LineageOS into `RECOVERY`
is a planned layout, not the current one, and remains tracked in
[#141](https://github.com/NeanderThaler/MantOS/issues/141).

On 2026-12-30 the unchanged LineageOS boot image was started from `RECOVERY` on
the SM-T805 ([#134](https://github.com/NeanderThaler/MantOS/issues/134)). Linux
reported `bootmode=2`, the boot animation finished, and the same `/data` volume
was mounted as on a normal boot. LineageOS joined the saved WPA2 network, got an
IPv4 address on `wlan0`, and received all three replies from the gateway with
ping bound to that interface.

The separate recovery trial in #134 restored the original `RECOVERY` and
verified a normal LineageOS boot. Its full-partition SHA-256 checks matched the
original `BOOT` and `RECOVERY`. This was a recovery trial, not a complete restore
test from the PC backups. The microSD card was removed for the trial.

## Pinned internal boot on the SM-T805

The internal default runtime mounts a present microSD card at `/sd`, with normal FAT32 writes. It does not start a kernel or programs from the card, open the prepared kernel files or write the card log. The temporary runtime trial leaves the card alone. The card mount of the default runtime has not been tried on the tablet.

An owner-approved trial of the `0140e015` loader and slot B pair passed: after full shutdown and USB disconnect, Power alone started MantOS from internal FAT32 (slot B, generation 4). Authenticated Telnet and HTTP answered, and USB serial enumerated. The original TWRP hash was verified after the BOOT write; booting TWRP from that configuration and restoring BOOT through Download Mode were not retested. The earlier `0140e011` temporary RECOVERY trial reached the first UI frame and returned to LineageOS. These are results for the tested images, not a hardware run of this rebased source.

Build privately with `python3 tools/build/tablet_build.py --emmc-default-candidate-sm-t805 PRIVATE_PLAN --out NEW_PRIVATE_DIRECTORY --run-id RUN`. Generate the plan with [make_tablet_bootstrap_plan.py](../tools/misc/make_tablet_bootstrap_plan.py) from independently verified p22 geometry, GPT GUIDs and LBA0 SHA-256. The loader checks both GPT copies before opening FAT32 and only boots an image matching the build-time pin. Its companion runtime belongs at `MantOS/kernel/a.img` or `b.img` on the dedicated volume, with the corresponding `.rec` from [make_tablet_slot_record.py](../tools/misc/make_tablet_slot_record.py). Neither image writes internal sectors. `--wifi FIRMWARE_DIR` and `--env PRIVATE_ENV` apply only to the runtime; keep private plans, firmware and network-enabled images out of Git. The read-only `--emmc-runtime-trial-sm-t805` build is for a separate authorized temporary RECOVERY test and returns to Android; it is not a default loader.

In the running internal runtime, `kernel reload FILE [SHA256]` starts a checked image already accessible to MantOS, in RAM only, after USB DMA stops. It does not update the pinned cold-boot image. An invalid or missing pinned slot, or a warm re-entry after a detected failure, parks without a software reset; use the bootloader's hardware keys for RECOVERY or Download Mode. Do not assume a hung or parked device can always be recovered without a verified independent route. [#140](https://github.com/NeanderThaler/MantOS/issues/140) and [#141](https://github.com/NeanderThaler/MantOS/issues/141) remain open: persistent updates, runtime-health rollback and the remaining recovery and power gates are not delivered here. The one-time BOOT authorization was not standing permission to write it again.

## Rules

- MantOS goes only into the **recovery** partition (10 MB). Never write the bootloader, `EFS` or the boot partition.
- MantOS does not touch the internal storage.
- On the microSD card, normal FAT32 filesystem writes are allowed; FAT16 and exFAT are read-only. Raw sector writes remain limited to the prepared log and kernel files, except for the explicitly confirmed whole-image `SYS_SD_FLASH` operation. That operation streams through a fixed buffer without reload staging, refuses sources on the target card and oversized images, and does not restart MantOS or write BOOT, RECOVERY or eMMC. It is available through the SDK and `msh` as `sd flash FILE SERIAL CAPACITY`. After any attempt that could have written sectors, `/sd` is unmounted and the old FAT volume is discarded; pre-write rejections leave an existing mount intact.
- Keep the TWRP image that was in the recovery partition, and put it back after the tests.
- Every image restarts the tablet itself or arms the watchdog, and follows the two rules below.

**The recovery request is saved.** `adb reboot recovery` makes the bootloader note "recovery" in the `PARAM` partition. Only a software restart with the normal boot mode in the power management unit clears it. After a reset by the watchdog or the power button, the tablet starts MantOS again, forever. So an image first looks whether its own messages are still in the RAM console. If they are, Linux has not run in between, and it restarts through software at once. [entry.S](../kernel/arm/tab/entry.S) does this for every image. For the same reason the kernel stops logging program output before the log is full.

**The RAM console corrects errors.** Linux protects it with Reed-Solomon codes and would undo small changes. MantOS takes the buffer over and spoils the check bytes. LineageOS then shows the text as written and counts "unrecoverable blocks", which is expected.

The Samsung log at `0x26000000` is no use: LineageOS overwrites it within a minute of starting.

## Debugging

- **Live:** the screen shows the kernel's and programs' text while MantOS runs, and the [USB console](#usb-console) shows the whole log on the PC.
- **Afterwards:** everything is also in the RAM console. `tools/trials/tablet/trial.py run` prints it and keeps a copy next to the image in `logs/`. `tools/trials/tablet/trial.py log` reads it again until the next restart of MantOS.
- **Crashes:** a fault or panic of the kernel is written to both, stays on the screen for 10 seconds and restarts the tablet:

```text
MANTOS crashed: data access failed at 0x200089f8, address 0xf0000000, status 0x5, thread 0
```

The first address is the instruction. In WSL, `arm-linux-gnueabihf-addr2line -f -C -e target/tab/cargo/armv7a-none-eabi/release/mantos-tablet 0x200089f8` names its function. `python3 tools/build/tablet_build.py --system --crash fault` (or `panic`) builds an image that crashes on purpose.

## Running a test

LineageOS needs "USB debugging" and "Rooted debugging". Build in WSL, run from Windows:

```sh
make tab-probe-check      # the entry code in an emulated Cortex-A15, needs Unicorn
make tab-probe            # target/tab/probe.img and probe-hang.img
make tab-selftest         # target/tab/tab-selftest.img
make tab-system           # target/tab/tab-system.img
```

```powershell
py tools\trials\tablet\trial.py run target\tab\tab-selftest.img --backup D:\Backup-TabS\partitions
py tools\trials\tablet\trial.py restore D:\Backup-TabS\partitions\recovery-<hash>.img
```

[trial.py](../tools/trials/tablet/trial.py) keeps what was in the recovery partition, writes the image, restarts into it, waits for LineageOS and prints MantOS's part of `/proc/last_kmsg`.

### Download Mode recovery

Keep the saved `BOOT` and original `RECOVERY` images on the PC with their
SHA-256 checksums. Before using a saved image, compare its checksum with the
recorded value and stop if they differ.

If the tablet keeps restarting or stays dark: hold Home + Volume Down + Power until the warning screen, press Volume Up, and only then plug in the cable. In the current layout, restore access to recovery by flashing TWRP from the PC with [samloader](https://github.com/topjohnwu/samloader-rs):

```powershell
samloader flash --partition RECOVERY twrp-3.7.0_9-0-chagalllte.img
```

In [#135](https://github.com/NeanderThaler/MantOS/issues/135), the key sequence
was tested separately and a `RECOVERY` image written through `samloader` was
read back with a matching SHA-256. This verifies the download-mode write path
for `RECOVERY`, not a restore of both backups. No `BOOT` write was performed or
approved; do not use this procedure to write `BOOT`.

## Runs on the tablet

| Date | Image | Result |
| --- | --- | --- |
| 2026-12-23 | probe, log in the Samsung area | Back in LineageOS; no messages left, overwritten by Linux |
| 2026-12-23 | probe, log in the RAM console | Passed |
| 2026-12-23 | probe-hang | Restart loop: the watchdog worked, the saved request started the image again. TWRP restored from Download Mode |
| 2026-12-23 | probe-hang, returns on a second start | Passed: back in LineageOS without a key press |
| 2026-12-23 | tab-selftest | Passed: all stages of the ARM self-test, back in LineageOS |
| 2026-12-23 | tab-system | Passed: text and `status` picture on the screen for 40 seconds, back in LineageOS |
| 2026-12-23 | tab-system with a deliberate fault and panic | Passed: both reported in the log, back in LineageOS |
| 2026-12-23 | tab-selftest, with crash reports | Passed |
| 2026-12-23 | tab-system, Wi-Fi scan | Passed: firmware 7.26.22 started, networks listed |
| 2026-12-23 | tab-system, Wi-Fi network | Passed: WPA2 login, address by DHCP; web page, ping and telnet shell from the PC |
| 2026-12-23 | tab-system, USB serial port | Passed: whole log on the PC, shell commands from the PC, ping from the tablet |
| 2026-12-23 | tab-system, all parts | Wi-Fi did not start: no kernel thread left for it. Touch, keyboard and card worked |
| 2026-12-23 | tab-system, all parts | Passed: touch keyboard and shell, volume and Home buttons, card mounted, program started from it, log file written, Wi-Fi with web page and ping |
| 2026-12-23 | tab-system with `--g2d` | Passed: fill, scaled copy of the whole screen and of a part, every pixel right |
| 2026-12-23 | tab-system, desktop | Passed: desktop by touch, keyboard over it, log view, `ping` typed in a shell, Home, Volume Down and Power. Notepad could not save: only `/tmp` was writable |
