# Proprietary firmware

Firmware which MantOS needs for some devices but which is not part of it. This
folder holds the script which fetches it and one description per device; the
downloaded files are a local cache which Git ignores. Do not commit, publish or
redistribute them, nor images which contain them. They remain under their
vendors' licenses; a public download does not grant the right to pass them on.

| Device | Folder |
| --- | --- |
| PC: AVM FRITZ!WLAN USB Stick AC 430 MU-MIMO (QCA9377) | [avm-fritz-wlan-ac-430](avm-fritz-wlan-ac-430/README.md) |
| Raspberry Pi: Realtek RTL8188CUS USB dongle | [rtl8188cus-usb-dongle](rtl8188cus-usb-dongle/README.md) |
| Samsung Galaxy Tab S SM-T805 (BCM4354) | [galaxy-tab-s-sm-t805](galaxy-tab-s-sm-t805/README.md) |

## Fetch

```sh
python3 tools/build/proprietary/fetch_proprietary.py            # all devices
python3 tools/build/proprietary/fetch_proprietary.py tablet     # or pc, pi
python3 tools/build/proprietary/fetch_proprietary.py pc --print-dir
```

From Windows use `py` instead of `python3`. For the PC the script also extracts
the AVM files and builds `firmware.bin` and `board.bin`; `--no-convert` skips
the latter.

The files are always cached in `tools/build/proprietary/<folder>/` of the main
checkout, also when the script runs in a Git worktree. A file with the pinned
size and SHA-256 is used as it is, without any network access; a wrong one is
downloaded again.

`python3 tools/build.py tablet --wifi` fetches and uses the tablet's files on
its own.
