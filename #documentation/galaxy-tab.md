# Galaxy Tab S

## What runs on the tablet today

The tablet is a Samsung Galaxy Tab S 10.5 LTE (SM-T805, codename `chagalllte`). LineageOS is its normal system. MantOS runs for 40 seconds and then restarts into LineageOS: kernel messages on the left of the screen, the picture of the `status` program on the right, while other programs come and go. The self-test of the ARM kernel also passes. The plan is in [issue #56](https://github.com/NeanderThaler/MantOS/issues/56); Wi-Fi comes next.

There is no input and no serial cable yet. MantOS also reports through the log that LineageOS shows after a restart.

## Hardware

| Part | Finding |
| --- | --- |
| Processor | Exynos 5420, Cortex-A15, 32-bit ARMv7; MantOS starts in supervisor mode, non-secure |
| Memory | 3 GB from `0x20000000` |
| Start | The bootloader loads an Android boot image at `0x20008000` with MMU and caches on; `r2` points to ATAGs, not a device tree |
| Log | Android's RAM console, 2 MB at `0x40000000`, survives restarts |
| Watchdog | `0x101d0000`, unmasked in the power management unit at `0x10040000` |
| Screen | 2560×1600, the bootloader's picture at `0x67000000`; bit 4 of `0x144201a4` keeps it updating |

## Rules

- MantOS goes only into the **recovery** partition (10 MB). Never write the bootloader, `EFS` or the boot partition.
- MantOS does not touch the internal storage.
- Keep the TWRP image that was in the recovery partition, and put it back after the tests.
- Every image restarts the tablet itself or arms the watchdog, and follows the two rules below.

**The recovery request is saved.** `adb reboot recovery` makes the bootloader note "recovery" in the `PARAM` partition. Only a software restart with the normal boot mode in the power management unit clears it. After a reset by the watchdog or the power button, the tablet starts MantOS again, forever. So an image first looks whether its own messages are still in the RAM console. If they are, Linux has not run in between, and it restarts through software at once. [entry.S](../kernel/arm/tab/entry.S) does this for every image. For the same reason the kernel stops logging program output before the log is full.

**The RAM console corrects errors.** Linux protects it with Reed-Solomon codes and would undo small changes. MantOS takes the buffer over and spoils the check bytes. LineageOS then shows the text as written and counts "unrecoverable blocks", which is expected.

The Samsung log at `0x26000000` is no use: LineageOS overwrites it within a minute of starting.

## Debugging

- **Live:** the screen shows the kernel's and programs' text while MantOS runs.
- **Afterwards:** everything is also in the RAM console. `trial.py run` prints it and keeps a copy next to the image in `logs/`. `trial.py log` reads it again until the next restart of MantOS.
- **Crashes:** a fault or panic of the kernel is written to both, stays on the screen for 10 seconds and restarts the tablet:

```text
MANTOS crashed: data access failed at 0x200089f8, address 0xf0000000, status 0x5, thread 0
```

The first address is the instruction. In WSL, `arm-linux-gnueabihf-addr2line -f -C -e target/tab/cargo/armv7a-none-eabi/release/mantos-tablet 0x200089f8` names its function. `python3 kernel/arm/tab/build.py --system --crash fault` (or `panic`) builds an image that crashes on purpose.

## Running a test

LineageOS needs "USB debugging" and "Rooted debugging". Build in WSL, run from Windows:

```sh
make tab-probe-check      # the entry code in an emulated Cortex-A15, needs Unicorn
make tab-probe            # target/tab/probe.img and probe-hang.img
make tab-selftest         # target/tab/tab-selftest.img
make tab-system           # target/tab/tab-system.img
```

```powershell
py kernel\arm\tab\trial.py run target\tab\tab-selftest.img --backup D:\Backup-TabS\partitions
py kernel\arm\tab\trial.py restore D:\Backup-TabS\partitions\recovery-<hash>.img
```

[trial.py](../kernel/arm/tab/trial.py) keeps what was in the recovery partition, writes the image, restarts into it, waits for LineageOS and prints MantOS's part of `/proc/last_kmsg`.

If the tablet keeps restarting or stays dark: hold Home + Volume Down + Power until the warning screen, press Volume Up, and only then plug in the cable. Flash TWRP from the PC with [samloader](https://github.com/topjohnwu/samloader-rs):

```powershell
samloader flash --partition RECOVERY twrp-3.7.0_9-0-chagalllte.img
```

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
