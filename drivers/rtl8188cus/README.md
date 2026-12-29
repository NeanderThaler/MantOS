# RTL8188CUS USB bring-up

Standalone, dependency-free `no_std` Rust code for the **RTL8188CUS/RTL8192CU**
USB interface used by USB ID `0bda:8176`. It is not an RTL8851BU driver and
does not implement a generic USB module backend. The power-up, packet-buffer
linked list, receive filters and firmware upload state machines use caller-provided
register I/O. The crate also includes the baseband clock/reset preamble, path-A
RF readback and channel tuning, USB endpoint selection, eFuse reads, a standard
single-chain dongle profile, and passive beacon metadata parsing. No firmware
is included.

The wire layouts were independently implemented from the public RTL8192CU
protocol descriptions in Linux's `rtlwifi` sources. The separate radio profile
documents its FreeBSD references and applicable notices in `src/profile.rs`.

## Supported formats

- **TX:** one 32-byte little-endian descriptor followed by one complete,
  unfragmented, non-QoS 802.11 frame. `TxKind::Management` selects queue
  `0x12`; `TxKind::Eapol` and `TxKind::Ccmp` select best-effort queue `0x00`.
  `TxKind::Ccmp` requests hardware encryption with a caller-supplied CCMP header. Only
  legacy 2.4 GHz rate codes `0x00..=0x0b` are accepted. The encoder sets first/last segment,
  device ownership, fixed-rate selection, 20 MHz/no-HT/no-aggregation fields,
  and the descriptor XOR checksum. All input ranges and the output length are
  checked before writing.
- **RX:** one 24-byte descriptor, optional driver information in 8-byte units,
  the declared shift bytes, and exactly one packet of the declared length.
  `RxPacket` exposes the payload offset, raw driver information, frame slice,
  CRC/ICV error flags, decryption flag, rate/HT metadata, and timestamp. Malformed
  lengths are rejected with checked arithmetic. `parse` requires one exact
  packet; `parse_prefix` also returns unused bytes for padding or aggregation.

`TxParams::rate`, `TxParams::rate_id` and `TxParams::mac_id` are inputs, not
guessed constants. They depend on the initialized firmware and rate-table/station
configuration; the parent driver must supply values from that configuration.
The codec does not program those registers.

## Constraints and remaining gaps

- TX supports basic station management, EAPOL, and an experimental CCMP data
  path. HT, 40 MHz, QoS, fragmentation, aggregation, RTS/CTS, and
  power-save hardware sequencing are intentionally not implemented.
- RX decodes one packet at a time; a transport must iterate `parse_prefix` for
  padding or aggregation. PHY/driver information is exposed as raw bytes, not
  decoded into signal metrics. Frames are not
  decrypted, and FCS interpretation/removal is left to the upper layer. CRC/ICV
  flags are reported rather than turning a structurally valid packet into a
  parser error; the caller must drop bad frames.
- The opt-in Pi diagnostic has verified beacon reception, association, WPA2
  message 3 and CCMP key RAM readback. Protected USB submission has not been
  verified over the air; hardware group decryption and Wi-Fi DHCP did not pass
  the board trials. Module USB ownership and an application data path remain open.

## References

Pinned Linux v6.12 sources used as protocol references:

- [RTL8192CU TX/RX field definitions](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/trx.h)
- [RTL8192CU receive descriptor layout](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/mac.h)
- [Descriptor and dummy-offset sizes](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/base.h)
- [USB receive descriptor size](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/usb.h)
- [Queue identifiers](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192ce/def.h)
- [Legacy rate identifiers](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/wifi.h)
- [USB device ID and rtl8192cu configuration](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/sw.c)
- [Firmware download window and header signatures](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192c/fw_common.h)
- [USB firmware page and block protocol](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/efuse.c)
- [Power state and register reference](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/hw.c)
