# Small display of the Raspberry Pi

The test board has a 240×240 display with an ST7789 controller. The [system image](../kernel/arm/rust/README.md) shows the [status display](programs/status.md) on it.

| Signal | GPIO | Pin |
| --- | --- | --- |
| MOSI | 10 | 19 |
| SCLK | 11 | 23 |
| CS | 8 | 24 |
| D/C | 25 | 22 |
| RESET, active low | 27 | 13 |

Three drivers work together: [gpio.rs](../kernel/arm/rust/src/gpio.rs) for single pins, [spi.rs](../kernel/arm/rust/src/spi.rs) for the transfer, and [st7789.rs](../kernel/arm/rust/src/st7789.rs) for the controller. The kernel sends only the parts of the picture that changed. `make arm-display-check` tests them in an emulator; [pi_panel.py](../tools/pi_panel.py) reads the picture back under Linux.

## What was found on the board

- **Wrong GPIO addresses:** the driver used 0x20 and 0x2c as the first set and clear registers. Those control GPIO32 and up; the right ones are 0x1c and 0x28. It could never have moved D/C, RESET or chip select. The emulator contained the same mistake, so its checks passed.
- **Panel:** the ID `85 85 52` reads back over GPIO10. GPIO9 (MISO) is not connected.
- **SPI:** mode 0 at 4 MHz is right; mode 3 is not needed. Linux showed a picture with the same settings on 2026-12-21.
- **Orientation:** Linux used column mirroring and row/column exchange (`MADCTL` 0x70). The image now uses the matching 90-degree setting (0x60). Inversion is on, and no offsets are needed.
- **RESET must stay high.** The Pi pulls GPIO27 low when nothing drives it, which switches the picture off.
- **GPIO18 no longer drives its output.** Driven high or low, it only follows its weak internal pull resistor, from Linux as well as MantOS. GPIO25 and GPIO27 behave normally in the same test. It also shows almost no external load. The cause is unproven; on 2026-12-21 the user reported a direct GPIO backlight connection and measured 0.4 V on it.
- **Backlight:** it is not controlled by GPIO18. Because the user saw the picture, it must have another supply. Do not connect a backlight LED directly to a GPIO.

## Native display trials, 2026-12-22

| | Trial 1 | Trial 2 |
| --- | --- | --- |
| Image size | 23,709 bytes | 23,613 bytes |
| SHA-256 | `e54b3416caebaa9f8ccafd0fbcc4509601dee932c5b5a19694d3414137172de2` | `32cffe3f65f0a95d5c8d4421ea8fd34489d026f61afb1d108256e2f4e6aab0b4` |
| Offline (CET) | 13:45:49 | 14:01:35 |
| Extra time over a normal reboot | 154 s | 63.3 s |
| Reported result | Stage 3: GPIO18 read low | Passed |
| Visible pixels as predicted | 57,600 of 57,600 | 57,600 of 57,600 |
| Picture on screen, calculated | about 13:46:07 to 13:48:33 | about 14:01:52 to 14:02:48 |

Linux filled the panel with fresh random data before each trial. Afterwards none of it was left in the visible area, and the hidden area was unchanged except for the diagnostic record. Drawing took 0.77 s. Trial 2 differs only in no longer using GPIO18.

After both trials the seven boot files, the partition table and the first 8 MiB of p3 were unchanged, and Linux was healthy. No power cycle was needed.

**Seen by the user:** at about 14:00 or shortly after, the user reported: "i saw the test image on the display from the subagent". Which moment that was is not recorded. Besides the two trials, Linux woke the display for less than a minute between 13:59:00 and 13:59:48 to show the pixels left by trial 1. The picture was the same each time, and MantOS had drawn it. Later the same day, the user confirmed that the [status display](raspberry-pi.md#status-display-on-the-board-2026-12-22-passed) looks right.
