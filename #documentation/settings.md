# Settings

The settings of MantOS are YAML files in `/MantOS/conf`. All of them are optional: without a file, or after an error in it, MantOS uses the defaults.

| File | Used by | Read |
| --- | --- | --- |
| `keyboard.yml` | Kernel | At the start, and with the command `layout` |
| `network.yml` | Kernel | At the start |
| `startup.yml` | Kernel | At the start |
| `desktop.yml` | [Desktop](programs/desktop.md) | When it starts |
| `password.yml` | [Telnetd](programs/telnetd.md), [fileserver](programs/fileserver.md), [passwd](programs/passwd.md) | At startup and for each new login |

On the PC the files are on the disk. `make copystuff` copies the examples from [config](../config/) there, but never over existing files. On the Raspberry Pi they are part of the image and cannot be changed while it runs; `kernel/arm/rust/build.py` writes them.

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
```

With `dhcp`, the router gives the address, gateway and name server. The other lines are optional and only used if no router answers within ten seconds. A fixed address looks like this:

```yaml
address: 192.168.178.36/24
gateway: 192.168.178.1
dns: 192.168.178.1
```

The number after `/` is the length of the network part, from 1 to 30. The gateway must be in the same network. More about this is in the [network guide](network.md).

## Startup programs

```yaml
programs:
  - /bin/webserver
  - /bin/telnetd
  - /bin/top 5
```

These programs start in the background after boot, in this order. Each entry is the full path and up to four arguments, separated by spaces. If one cannot be started, the others still are. `programs:` with nothing below starts none. Without the file, the web server starts and telnet starts only when a valid system password exists; on the Raspberry Pi `status` also starts.

## Desktop

```yaml
screen:
  width: 1920
  height: 1080
```

The desktop writes this file when you choose another **Screen size** in the menu. It changes only the two numbers. If the file has an error, it stays as it is, and the size is not saved. Without this file, the older `/DESKTOP.CFG` with `resolution=1920x1080` is still read.

## System password

`/MantOS/conf/password.yml` contains exactly four lines: `algorithm: pbkdf2-sha256`, `iterations: 20000`, a 32-hex-digit `salt`, and a 64-hex-digit `hash`. The password itself is never stored as text. Accepted iteration counts are 1000 through 1000000. A missing, malformed, or unreadable file never grants access; delete an invalid file before running [passwd](programs/passwd.md).

On the PC and other writable filesystems, every program can read and replace this file. On the Raspberry Pi image it is read-only; use `MANTOS_PASSWORD` when building a new image. Telnet and HTTP Basic authentication do not encrypt the password or the connection. The web server and the local kernel shell do not use this password.

## Format

MantOS understands a small part of YAML:

- `name: value`, and names below a name, indented with spaces, up to three levels
- Lists of single values with `- value`
- Values in `'single'` or `"double"` quotes, but without quotes or `\` inside
- Comments after `#`

Everything else is an error. The kernel writes the file and the line to its log, which is the serial port, and does not use any part of the file. A name that is not known is an error too, so that typing mistakes are noticed. A file can have 4096 bytes, and `keyboard.yml` 512.

## Folders

`mkdir` in the [shell](programs/msh.md) creates a folder. New names have at most eight characters, and three after a dot. `/tmp` has no folders.
