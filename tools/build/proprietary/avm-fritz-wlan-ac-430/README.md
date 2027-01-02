# AVM FRITZ!WLAN USB Stick AC 430 (QCA9377)

Firmware for the QCA9377 driver of the MantOS PC. `fetch_proprietary.py pc`
fills this folder ([how](../README.md)):

- `firmware-sdio-5.bin`, from a pinned commit of Linux `linux-firmware`;
- AVM's Windows driver archive
  `avm_fritz!wlanusb_stick_ac430_mu_mimo_x64_english_Build_061221.zip`, from
  `download.avm.de`, and the three `fwuAC430mu_*` files in it;
- `firmware.bin` and `board.bin`, converted from these.

Set `MANTOS_QCA_FIRMWARE` to this folder to put the pair on the PC disk image.
Use a clean build after the pair changed.

The URLs, sizes and hashes are in
[qca9377_firmware.py](../../qca9377_firmware.py); the
[firmware guide](../../../../%23documentation/qca9377-firmware.md) lists them and
explains conversion and license limits.
