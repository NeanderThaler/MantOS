# Settings

MantOS reads configuration from `/MantOS/conf`. The current settings are `keyboard.yml`, `desktop.yml`, `network.yml`, and `startup.yml`. The [shell guide](programs/msh.md), [desktop guide](programs/desktop.md), [driver guide](drivers.md), and [network guide](network.md) describe how each setting is used.

## YAML subset and errors

These files use a small, indentation-based YAML subset:

- Mappings use `name: value`; nested mappings use spaces and can be three levels deep.
- Lists contain single values with `- value`. The dash may be indented below the name or at the same indentation, as YAML allows.
- Empty lines, CRLF, an optional first `---`, and comments beginning with `#` or following a space are allowed.
- Values may be plain text, `'single'`, or `"double"` quoted. Double quotes support only `\"` and `\\`; single quotes use `''` for one quote. Callers convert text to numbers.
- Names are case-sensitive and may not be repeated in one mapping.

Tabs for indentation, flow collections, anchors, aliases, tags, `|` and `>` block scalars, multiple documents, and mappings inside lists are errors. Every error includes the file's line number; the whole file is rejected rather than partially applied. Unknown keys, missing required values, invalid numbers or addresses, and unreadable or oversized files are also errors. A rejected file keeps the feature's built-in default or missing-file fallback. An invalid new file does **not** activate a legacy file.

## Keyboard

`/MantOS/conf/keyboard.yml` selects the keyboard layout:

```yaml
layout: de
```

Use `layout: en` for English or `layout: de` for German QWERTZ. German QWERTZ is the built-in default when the file or a valid `layout` value is absent. An unsupported layout is an error and leaves the current layout unchanged.

Only when `keyboard.yml` is **missing**, MantOS can fall back to legacy `/keyboard.conf`, which uses `layout=de` or `layout=en`. If `keyboard.yml` exists but cannot be read or parsed, MantOS does not use `/keyboard.conf`.

## Desktop

`/MantOS/conf/desktop.yml` sets the initial screen dimensions:

```yaml
screen:
  width: 1920
  height: 1080
```

`width` and `height` are decimal pixel counts below `screen:`. Both are required, and the requested mode must be supported by the display. The built-in default is 1920×1080. Changing the menu's screen size saves the selection. The desktop creates missing `/MantOS` and `/MantOS/conf` directories. It changes only the two values in an existing valid file, preserving other names and comments; invalid or oversized existing content is not overwritten.

Only when `desktop.yml` is **missing**, MantOS can fall back to legacy `/DESKTOP.CFG`, which contains one line such as `resolution=1280x720`. An existing but invalid `desktop.yml` does not trigger that fallback.

## Network

`/MantOS/conf/network.yml` configures DHCP, a fixed address, and optional fixed-address fallback and name-service settings. For example, the PC guest can use DHCP with a fixed fallback after DHCP fails or loses its lease:

```yaml
address: dhcp
fallback: 10.0.2.15/24
gateway: 10.0.2.2
dns: 10.0.2.3
```

`address` is either `dhcp` or one IPv4 address with a CIDR prefix, such as `192.168.178.36/24`. `fallback` is also an IPv4/CIDR pair and is valid only with `address: dhcp`. A fixed `address` cannot also have `fallback`.

For a fixed address, use `gateway` and optionally `dns`:

```yaml
address: 192.168.178.36/24
gateway: 192.168.178.1
dns: 192.168.178.1
```

The gateway must be a usable address on the same subnet. CIDR prefixes from 1 through 30 are accepted, but network and broadcast addresses are not valid host addresses. Loopback, multicast, unspecified, and broadcast addresses are rejected where applicable. Duplicate keys and unknown keys invalidate the file.

A DHCP lease supplies its own gateway and DNS server. The configured `dns` server is used for a fixed or fallback address when DHCP does not supply one. If DHCP fails or loses its lease, the fallback address is used after ten seconds. Without `network.yml`, each platform keeps its built-in network configuration; an invalid file does not silently substitute the PC defaults on another platform.

## Startup programs

`/MantOS/conf/startup.yml` lists programs to start at boot. Each list item contains a program path followed by zero or more space-separated arguments:

```yaml
programs:
  - /bin/webserver
  - /bin/telnetd
  - /bin/top refresh
```

Each item is a program path followed by zero to four space-separated arguments; there is no quoting syntax for arguments containing spaces. The file is limited to **4096 bytes (4 KiB)** and **32 programs**. Exceeding either limit, an empty command, or a malformed list item is reported; entries are not silently truncated. A failed program is reported by name and the remaining programs still start. Without a valid `startup.yml`, MantOS keeps its built-in startup behavior; an empty valid file starts nothing. The PC kernel shell always starts. On the Pi, a missing or failed `status` program leaves at least `MantOS runs` on the display until the fixed-time shutdown.

## Storage and directory creation

On the Raspberry Pi, the image contains `/MantOS/conf` in its read-only RAM image; `/tmp` is the writable memory filesystem and has no folders. Changes to the image settings are **lost at restart** and are not written to the SD card. On the PC, the settings reside on the FAT32 disk. `copystuff` adds commented examples from `config/` only when the corresponding files do not already exist, so user settings are never overwritten.

Automatic creation of `/MantOS/conf` requires its parent directory and uses **short 8.3 directory names**. The current FAT code stores newly created short names in uppercase, such as `MANTOS` and `CONF`; short names are limited to the 8.3 form. Short-name lookup is ASCII case-insensitive, but long-name directory creation is not supported. Create `/MantOS` before creating `/MantOS/conf` if the caller cannot create both levels itself.
