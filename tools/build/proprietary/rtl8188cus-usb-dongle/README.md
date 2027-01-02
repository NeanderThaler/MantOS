# RTL8188CUS USB dongle

Firmware for the Realtek RTL8188CUS/RTL8192CU USB Wi-Fi dongle (USB ID
`0bda:8176`) of the Raspberry Pi. `fetch_proprietary.py pi` fetches
`rtl8192cufw_TMSC.bin` from Linux `linux-firmware` into this folder
([how](../README.md)).

For the opt-in probe build, set `MANTOS_RTL8188CUS_PROBE_FIRMWARE` to the
absolute path of the file; see the
[Raspberry Pi guide](../../../../%23documentation/raspberry-pi.md). Do not publish
images which contain it.
