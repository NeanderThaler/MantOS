# MantOS Raspberry Pi GPIO and ST7789 driver plan

## Status and scope

- **Status:** native MantOS draws a correct picture into the real display's memory, and the user saw it on 2026-12-22. The [status display](raspberry-pi-plan.md#status-display-on-the-board-2026-12-22-passed) uses the same driver, and the user confirmed that it looks right. See the [trials](#native-display-trials-2026-12-22) and the [ARM README](../kernel/arm/rust/README.md#display-firmware-wp-d5).
- **Date:** 2026-12-21
- **Target:** Raspberry Pi Model B+ Rev 1.2, BCM2835, ARMv6 `kernel/arm` Rust firmware.
- **Scope:** Reusable GPIO and SPI0 drivers, an ST7789 display driver, offline validation, a separate display trial image, and later OS integration.
- **Reference hardware configuration:** 240×240 ST7789; MOSI GPIO10/physical pin 19; SCLK GPIO11/pin 23; CS GPIO8/pin 24; D/C GPIO25/pin 22; RESET GPIO27/pin 13. The backlight was planned on GPIO18/pin 12, which no longer works.
- **Reference behavior:** RESET is active low. Resolution, rotation, offsets, inversion, BGR mode, and backlight polarity must remain configurable because display modules vary.
- **Non-goals for the first bring-up:** touch/input, GPIO interrupts, PWM backlight, a full-frame back buffer, automatic physical deployment, and changes to Linux boot media.

## Board findings, 2026-12-22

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

**Seen by the user:** at about 14:00 or shortly after, the user reported: "i saw the test image on the display from the subagent". Which moment that was is not recorded. Besides the two trials, Linux woke the display for less than a minute between 13:59:00 and 13:59:48 to show the pixels left by trial 1. The picture was the same each time, and MantOS had drawn it. Later the same day, the user confirmed that the [status display](raspberry-pi-plan.md#status-display-on-the-board-2026-12-22-passed) looks right.

## Architectural findings

1. `kernel/arm/rust/src/kernel.rs` currently provides only the ACT GPIO47 demonstration and a deliberate stall. It is not a general driver framework.
2. `kernel/arm/rust/src/mmio.rs` provides checked register-window arithmetic and an ARM volatile-MMIO adapter. `sdhost.rs` and `sd.rs` provide useful mockable I/O and transport patterns.
3. `kernel/arm/rust/src/ethernet.rs` demonstrates firmware initialization, bounded operations, checkpoints, and watchdog-safe failure handling.
4. The x86-64 driver registry and framebuffer implementation are architecture-specific references. They must not be copied directly into the ARMv6 kernel.
5. The early ARM image, BSS, and stack are limited to 64 KiB by `kernel/arm/kernel.ld`. A 240×240 RGB565 framebuffer requires 115,200 bytes and therefore cannot be added to that image unchanged.
6. The existing Raspberry Pi plan defers graphics until later phases and requires exact-image approval, watchdog-safe recovery, and independent physical observation for hardware trials.

## Recommended layering

```mermaid
flowchart LR
    GPIO[BCM2835 GPIO driver] --> SPI[SPI0 controller driver]
    SPI --> ST7789[ST7789 protocol driver]
    ST7789 --> DEMO[Streaming display demo]
    DEMO --> OS[Later driver registry and user-space APIs]
```

The ST7789 driver must depend on SPI and GPIO abstractions, not directly on fixed MMIO addresses. A bit-banged SPI adapter may be used as a temporary bring-up fallback, but native SPI0 is the intended implementation.

## Work packages

### WP-D0 — Requirements, hardware baseline, and recovery boundaries

**Objective:** Freeze the hardware contract and prevent unsafe deployment.

**Tasks**

- Confirm the B+ board model, peripheral bases, pin assignments, voltage levels, and display variant.
- Record the known-good Linux/Python display setup as a reference, not as firmware code.
- Define the separate display trial image and preserve existing ARM and Ethernet images.
- Review watchdog, ACT signaling, Linux baseline hashes, backup, one-shot `tryboot`, and power-cycle recovery requirements.
- Decide that initial rendering is streaming; defer a full framebuffer until the memory layout is redesigned.

**Deliverables**

- Hardware/configuration record.
- Recovery and approval checklist.
- Initial streaming-render decision.

**Milestone M0 — Baseline approved:** The hardware configuration and recovery boundary are documented, and no physical trial is authorized by this plan alone.

**Dependencies:** None.

### WP-D1 — Driver contracts and offline test harness

**Objective:** Establish mockable interfaces before writing hardware code.

**Tasks**

- Define GPIO pin/mode/read/write contracts and configuration errors.
- Define SPI transfer, chip-select, mode, clock, and timeout contracts.
- Define a delay/clock contract with wrap-safe elapsed-time handling.
- Define ST7789 configuration: dimensions, rotation, offsets, inversion, BGR, reset, and backlight.
- Add host-side mock GPIO, SPI, clock, and delay implementations.
- Reuse checked register-window arithmetic without changing the existing SD-host behavior.

**Suggested files**

- New `kernel/arm/rust/src/gpio.rs`, `spi.rs`, and `st7789.rs` modules.
- Exports in `kernel/arm/rust/src/lib.rs`.
- New host tests under `kernel/arm/rust/tests/` and focused inline unit tests.

**Milestone M1 — Contracts ready:** The interfaces compile for host and ARM targets, and mock-based contract tests pass without MMIO access.

**Dependencies:** WP-D0.

### WP-D2 — BCM2835 GPIO driver

**Objective:** Provide safe, testable GPIO access for the display and later drivers.

**Tasks**

- Implement validated pin numbers and register offsets for the BCM2835 GPIO block.
- Implement input, output, and alternate-function selection using three-bit `GPFSEL` fields.
- Implement `GPSET`, `GPCLR`, and `GPLEV` operations with read-modify-write preservation of neighboring pins.
- Preload output latches before changing direction.
- Add the ARM identity-mapped volatile adapter with documented safety requirements.
- Add bounded delay and write-barrier integration.
- Preserve existing ACT GPIO47 behavior and define exclusive pin ownership.

**Milestone M2 — GPIO verified offline:** Host tests cover pin validation, mode changes, output/input behavior, neighboring-bit preservation, invalid pins, and error paths. ARM emulation verifies the generated register sequence.

**Dependencies:** WP-D1.

### WP-D3 — BCM2835 SPI0 controller driver

**Objective:** Provide the transport required by ST7789.

**Tasks**

- Verify the SPI0 register map against the BCM2835 documentation and the Raspberry Pi Linux driver before implementation.
- Configure GPIO8–11 for SPI0 alternate functions without disturbing unrelated pins.
- Implement hardware CE0 or explicit GPIO chip-select handling.
- Implement SPI mode 0, MSB-first, 8-bit transfers and configurable clock speed.
- Implement bounded FIFO/status polling and timeout/error handling.
- Provide a mock SPI transport for protocol tests and an optional bit-banged fallback for early bring-up.

**Milestone M3 — SPI verified offline:** Mock tests verify transfer bytes, chip-select transitions, mode/clock configuration, short transfers, busy states, and timeouts. ARM emulation verifies pinmux and register accesses.

**Dependencies:** WP-D1 and WP-D2.

### WP-D4 — ST7789 protocol and rendering driver

**Objective:** Implement the display controller independently of a particular firmware entry point.

**Tasks**

- Implement hardware reset and software reset sequencing.
- Implement the validated initialization sequence, including sleep-out and display-on.
- Implement 16-bit RGB565 conversion and correct byte order.
- Implement column/row address windows and `RAMWR` transfers.
- Implement D/C command/data switching and bounded chunked writes.
- Support configurable resolution, rotation, offsets, inversion, BGR mode, and backlight polarity.
- Provide streaming full-frame and dirty-rectangle writes without a large back buffer.
- Add clipping and drawing helpers for later framebuffer integration.

**Milestone M4 — Protocol verified offline:** Mock tests verify initialization order, reset/backlight behavior, address windows, RGB565 bytes, chunk boundaries, clipping, invalid configurations, and I/O failures.

**Dependencies:** WP-D2 and WP-D3.

### WP-D5 — Separate display firmware and build integration

**Objective:** Produce an isolated display trial image without destabilizing existing boot images.

**Tasks**

- Add a separate `mantos-display` firmware binary and entry point.
- Initialize only the required board, GPIO, SPI, timer, and display resources.
- Render a white screen first, then color bars, then the MantOS mantis test image.
- Keep initialization bounded and leave watchdog recovery independent of display progress.
- Update `kernel/arm/rust/Cargo.toml`, `kernel/arm/rust/build.py`, and the root `Makefile` with a separate `arm-display` and `arm-display-check` flow.
- Keep the early image within the existing 64 KiB budget by streaming pixels.
- Document the new modules and build commands in `kernel/arm/rust/README.md` and the Raspberry Pi plan when implementation begins.

**Milestone M5 — Display image builds offline:** The separate image builds with the pinned ARMv6 soft-float toolchain, has the expected entry layout, has no unexpected relocations, and remains within the memory budget.

**Dependencies:** WP-D4.

### WP-D6 — Offline regression and failure testing

**Objective:** Establish repeatable offline evidence before any physical trial.

**Tasks**

- Run the new GPIO, SPI, and ST7789 host tests.
- Run ARM1176 emulation for register writes, pinmux, transfer chunking, delays, and timeout behavior.
- Run the existing `make arm-check` regression suite.
- Run x86-64 regression checks only if shared code is changed.
- Inject reset, backlight, SPI, timeout, and invalid-configuration failures and verify safe error returns.
- Verify that no test or build command accesses the Pi or changes boot files.

**Milestone M6 — Offline acceptance:** All new and existing offline checks pass, and the exact display image hash and size are recorded for possible later approval.

**Dependencies:** WP-D5.

### WP-D7 — Approved physical bring-up and recovery

**Objective:** Prove the native driver on the B+ without weakening recovery.

**Tasks**

- Obtain separate approval for the exact image, boot changes, and physical observation method.
- Verify the Linux baseline, backups, watchdog state, and power-cycle recovery before staging.
- Use the existing one-shot trial process; never change the normal Linux configuration or write the SD card from MantOS.
- Confirm the test picture with frame, corner mark, text and color bars, then the mantis image.
- Verify RESET and backlight behavior and check for pixel/data errors.
- Inject a controlled initialization failure and verify ACT/watchdog recovery without an automatic retry.
- Restore and verify the Linux-only configuration after the trial.

**Milestone M7 — Physical acceptance:** The native MantOS image displays the expected image and returns to a verified healthy Linux state after success and induced failure tests. No physical milestone is claimed from emulation alone.

**Progress:** drawing, readback, recovery and Linux restoration passed. Still open: the mantis image, and a deliberately induced failure on the board. Trial 1 did show that a reported failure recovers by itself.

**Dependencies:** WP-D6 plus explicit operator approval and recovery access.

### WP-D8 — Later OS and user-space integration

**Objective:** Turn the bring-up drivers into OS services after the ARM runtime is ready.

**Tasks**

- Integrate with the later ARM driver registry and reference-counted device ownership.
- Define protected GPIO and display interfaces for user programs.
- Reuse architecture-neutral traits in shared code only where both architectures benefit.
- Design a framebuffer/back-buffer memory layout separately, including device-tree reservations and linker limits.
- Add optional dirty-region presentation and backlight control after the basic driver is stable.
- Update architecture and driver documentation.

**Milestone M8 — OS integration accepted:** GPIO and display devices are accessible through the ARM OS interfaces, with memory safety, recovery, and regression tests passing. This milestone depends on the later ARM scheduling/user-program work and is not required for WP-D7.

**Dependencies:** WP-D7 and the ARM scheduling/user-program milestones.

## Milestone summary

| Milestone | Exit condition | Depends on |
| --- | --- | --- |
| M0 | Hardware contract and recovery boundaries approved | — |
| M1 | Mockable driver contracts compile and pass host tests | WP-D0 |
| M2 | GPIO behavior verified by host and ARM-emulation tests | WP-D1 |
| M3 | SPI0 transfers and timeouts verified offline | WP-D1, WP-D2 |
| M4 | ST7789 protocol and rendering verified offline | WP-D2, WP-D3 |
| M5 | Separate display image builds within the memory budget | WP-D4 |
| M6 | Complete offline regression and failure-injection evidence | WP-D5 |
| M7 | Physical display and recovery accepted after explicit approval | WP-D6 and hardware authorization |
| M8 | GPIO/display OS and user-space integration accepted | WP-D7 and later ARM runtime work |

## Validation commands for implementation

Run the smallest relevant checks first:

```sh
cargo +nightly-2026-12-01 test --manifest-path kernel/arm/rust/Cargo.toml --locked
make arm-check
make arm-display-check
```

Run x86-64 regression checks only if shared code is modified. Physical trials are never part of a build or test command.

## Acceptance criteria

- GPIO pin validation, mode changes, neighboring-bit preservation, and error handling pass offline tests.
- SPI0 mode, chip-select, transfer ordering, and timeout behavior pass mock and emulation tests.
- ST7789 initialization, reset, RGB565 output, address windows, and chunked writes pass protocol tests.
- The separate display image builds within the existing memory budget.
- A physical white screen and the MantOS mantis image are observed only after explicit approval.
- Induced failures preserve watchdog and Linux recovery behavior.
- Documentation and the Raspberry Pi phase plan are updated without rewriting the unrelated x86-64 plan.

## Principal risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Black pixels from CS, pinmux, or SPI configuration errors | Host register traces, mock transfers, conservative clock, and a white-screen physical checkpoint |
| Reset or backlight polarity differences between modules | Explicit configuration flags and hardware verification |
| Full-frame buffer exceeding the 64 KiB early-image budget | Stream initially; redesign memory separately before adding a back buffer |
| GPIO ownership conflicts with ACT or SPI pins | Explicit ownership rules and preservation of existing ACT behavior |
| Unsafe physical reboot or lost recovery | Exact-image approval, backups, one-shot trial process, watchdog independence, and verified Linux restoration |
| Unknown ST7789 variant behavior | Configurable rotation, offsets, inversion, BGR, and backlight polarity |
