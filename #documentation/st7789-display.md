# ST7789 display on the Raspberry Pi

The test board has a 240×240 ST7789 display. The [system image](../kernel/arm/rust/README.md#mantos-with-the-status-display) shows the [status program](programs/status.md) on it.

| Signal | GPIO | Physical pin |
| --- | --- | --- |
| MOSI | 10 | 19 |
| SCLK | 11 | 23 |
| CS | 8 | 24 |
| D/C | 25 | 22 |
| RESET, active low | 27 | 13 |

The drivers are [gpio.rs](../kernel/arm/rust/src/gpio.rs), [spi.rs](../kernel/arm/rust/src/spi.rs) and [st7789.rs](../kernel/arm/rust/src/st7789.rs). [screen.rs](../kernel/arm/rust/src/screen.rs) keeps the picture in memory and sends only changed pixels. `make arm-display-check` tests the drivers in an emulator. [pi_panel.py](../tools/pi/pi_panel.py) reads the picture from Linux.

## Working settings

- SPI mode 0 works at about 4 MHz. Mode 3 is not needed. The ARM code uses divider 64 from a 250 MHz clock.
- The panel answers ID `85 85 52` on MOSI, GPIO10. MISO, GPIO9, is not connected.
- Use column mirroring and row/column exchange for 90-degree rotation (`MADCTL` `0x60`). Inversion is on. No offsets are needed.
- GPIO25 and GPIO27 work. RESET must be driven high; the Pi pulls GPIO27 low when nothing drives it, which turns the picture off.
- The kernel does not control the backlight. Do not connect a backlight LED directly to a GPIO.

## Board findings 2026-12-22

- **GPIO register addresses:** the first driver used offsets `0x20` and `0x2c` as the first set and clear registers. Those select GPIO32 and above. GPIO0–31 use `0x1c` and `0x28`. The old emulator repeated the mistake, so its tests passed.
- **GPIO18 is defective on this board.** Driving it high or low only follows its weak internal pull resistor, in Linux and MantOS. GPIO25 and GPIO27 work in the same test. The cause is unknown. The backlight is not controlled by GPIO18 and needs its own supply.
- **Native picture test:** the first image stopped at the GPIO18 check. The second removed that check and passed. Linux read back all 57,600 visible pixels correctly. Drawing took 0.77 seconds.
- **System display:** the status program ran for five minutes twice. One picture was read back; the other was watched live. It showed the clock, address, frame rate and processor use correctly.

Both native picture trials returned to healthy Linux without a power cycle. Boot files, the partition table and the first 8 MiB of p3 stayed unchanged. The second image was 23,613 bytes with SHA-256 `32cffe3f65f0a95d5c8d4421ea8fd34489d026f61afb1d108256e2f4e6aab0b4`.

See [Raspberry Pi results](raspberry-pi.md#results-on-the-board) for the run summary and [the recovery rules](raspberry-pi.md#recovery-rules-for-every-phase) before any board trial.
