# Settings

The settings of MantOS are YAML files in `/MantOS/conf`. All of them are optional: without a file, or after an error in it, MantOS uses the defaults. The hardware-independent parsers and configuration records are shared by the kernel and user programs through `mantos-abi`; the settings program does not depend on kernel implementation files.

| File | Used by | Read |
| --- | --- | --- |
| `keyboard.yml` | Kernel | At the start, and with the command `layout` |
| `network.yml` | Kernel | At the start |
| `startup.yml` | Kernel | At the start |
| `devices.yml` | Kernel of the PC ([Wi-Fi module](qca9377-firmware.md#the-driver-as-a-module-pc)) | When it takes over the USB controller |
| `usb.yml` | Kernel of the PC | At the start |
| `desktop.yml` | [Desktop](programs/desktop.md) | When it starts |
| `password.yml` | [Telnetd](programs/telnetd.md), [fileserver](programs/fileserver.md), [passwd](programs/passwd.md) | At startup and for each new login |
| `tunnel.yml`, `tunnel.key` | [Tunnel](programs/tunnel.md) | When it starts |

On the PC the files are on the disk. `make copystuff` copies the examples from [config](../config/) there, but never over existing files. On the Raspberry Pi they are part of the image and cannot be changed while it runs; `tools/build/arm_build.py` writes them.

## Change settings

The [Control Panel](programs/control-panel.md) shows the same catalog in a searchable graphical window and currently edits only `keyboard.layout`; its other settings stay read-only there. The [shell](programs/msh.md) knows every setting by a name, which is the file and the names in it:

```text
settings                                      all settings
settings info network.time                    what it means and which values it takes
settings get network.time                     only the value
settings set network.time none
settings set startup.programs "/bin/webserver, /bin/top 5"
settings reset network.time                   back to the default
```

- **Wrong values are refused** with a reason, and the file stays as it is. The complete file is checked with the rules of the kernel before it is saved.
- **Settings that depend on each other** are changed in one command. A fixed address cannot have a fallback, for example, so remove that first:

```text
settings reset network.fallback network.gateway network.dns
settings set network.address 192.168.178.36/24 network.gateway 192.168.178.1 network.dns 192.168.178.1
```

- **Comments and everything else in the file stay.** Only if `reset` removes the last value, the file is deleted, because an empty file can mean something else than none.
- **A power loss** leaves the old or the new file on a FAT32 disk.
- **Secrets** (`password`, `tunnel.key`) are only shown as set or not set. Change them with [passwd](programs/passwd.md) and [tunnel](programs/tunnel.md).
- The keyboard layout applies at once. The command says for each other setting when it applies.
- On the Raspberry Pi and the Galaxy Tab S the files are part of the image, so settings can be read there but not saved.

Settings that are still only in the older files `/keyboard.conf` and `/DESKTOP.CFG` are not shown.

Programs use the library [programs/settings](../programs/settings/src/lib.rs) for this. Its [table](../programs/settings/src/table.rs) describes each setting once; a new setting belongs there, too.

## Keyboard

```yaml
layout: de
```

`de` is German and the default, `en` is English. Without this file, MantOS still reads the older `/keyboard.conf` with `layout=de`.

## Network

```yaml
address: dhcp
fallback: 10.0.2.15/24
gateway: 10.0.2.2
dns: 10.0.2.3
time: pool.ntp.org
```

With `dhcp`, the router gives the address, gateway and name server. The other lines are optional and only used if no router answers within ten seconds. A fixed address looks like this:

```yaml
address: 192.168.178.36/24
gateway: 192.168.178.1
dns: 192.168.178.1
```

The number after `/` is the length of the network part, from 1 to 30. The gateway must be in the same network. The optional `time:` line names the SNTP server; the default is `pool.ntp.org`. A numeric IPv4 address can be used instead of a name, and `time: none` disables SNTP. More about this is in the [network guide](network.md).

## USB

```yaml
driver: on
```

`on` is the default: the PC takes over its USB 3 controller at the start and drives keyboards, mice and a stick itself ([drivers](drivers.md#usb-on-the-pc-xhci)). `off` leaves it to the BIOS, for example for a keyboard behind a hub, which the driver does not reach. Then there is no `/usb`.

Supported FAT32 USB volumes are writable without a setting. An old `write` key is ignored; `driver` still controls xHCI startup.

## Startup programs

```yaml
programs:
  - /bin/webserver
  - /bin/telnetd
  - /bin/top 5
```

These programs start in the background after boot, in this order. Each entry is the full path and up to four arguments, separated by spaces. If one cannot be started, the others still are. `programs:` with nothing below starts none. Without the file, the web server starts and telnet starts only when a valid system password exists; on the Raspberry Pi `status` also starts.

If a startup program ends within 10 seconds of its start, the kernel writes one
line to its log, including the command, elapsed seconds, and exit status. A CPU
fault is reported the same way. Programs started later by a user are not
reported. An ended startup process may remain visible in `ps` until the next
program starts, when the existing orphan reaper removes it.

## Desktop

```yaml
screen:
  width: 1920
  height: 1080
```

The desktop writes this file when you choose another **Screen size** in the menu. It changes only the two numbers. If the file has an error, it stays as it is, and the size is not saved. Without this file, the older `/DESKTOP.CFG` with `resolution=1920x1080` is still read.

## System password

One password protects every way into MantOS over the network: the shell with [telnetd](programs/telnetd.md) and the files with [fileserver](programs/fileserver.md). Without it, both do not start. The web server and the keyboard need no password.

- **PC:** set or change it with [passwd](programs/passwd.md).
- **Raspberry Pi:** the password is part of the image. Set `MANTOS_PASSWORD` when you [build it](../kernel/arm/rust/README.md#mantos-with-the-status-display).

`password.yml` contains only a hash, from which nobody can read the password:

```yaml
algorithm: pbkdf2-sha256
iterations: 20000
salt: 32 hexadecimal digits
hash: 64 hexadecimal digits
```

If the file is damaged, nobody gets in. Delete it and set a new password.

**What it does not protect:** telnet and HTTP send the password without encryption, so use them only in your own network. MantOS has no users, so every program on the machine can read and replace the file.

## Format

MantOS understands a small part of YAML:

- `name: value`, and names below a name, indented with spaces, up to three levels
- Lists of single values with `- value`
- Values in `'single'` or `"double"` quotes, but without quotes or `\` inside
- Comments after `#`

Everything else is an error. The kernel writes the file and the line to its log, which is the serial port, and does not use any part of the file. A name that is not known is an error too, so that typing mistakes are noticed. A file can have 4096 bytes, and `keyboard.yml` 512.

## Kernel sets

`/MantOS/kernel/current` and `/MantOS/kernel/fallback` each contain `kernel.sys` and a `set.yml`:

```yaml
version: 1
kernel: kernel.sys
size: 140336
sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
```

The version is at most 40 printable characters. The pre-kernel checks the size and SHA-256 before starting the kernel. `tools/kernel_set.py` writes and verifies these lists; `make copystuff` promotes a valid old `current` to `fallback` before installing the new `current`.

## Folders

`mkdir` in the [shell](programs/msh.md) creates a folder. New names have at most eight characters, and three after a dot. `/tmp` has no folders.
