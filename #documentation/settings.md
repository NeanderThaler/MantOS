# Settings

The settings of MantOS are YAML files in `/MantOS/conf`. All of them are optional: without a file, or after an error in it, MantOS uses the defaults.

| File | Used by | Read |
| --- | --- | --- |
| `keyboard.yml` | Kernel | At the start, and with the command `layout` |
| `network.yml` | Kernel | At the start |
| `startup.yml` | Kernel | At the start |
| `desktop.yml` | [Desktop](programs/desktop.md) | When it starts |
| `password.yml` | [Telnetd](programs/telnetd.md), [fileserver](programs/fileserver.md), [passwd](programs/passwd.md) | At startup and for each new login |
| `tunnel.yml`, `tunnel.key` | [Tunnel](programs/tunnel.md) | When it starts |
| `modules.yml` | Kernel | At the start, and after a restart |

On the PC the files are on the disk. `make copystuff` copies the examples from [config](../config/) there, but never over existing files. On the Raspberry Pi they are part of the image and cannot be changed while it runs; `kernel/arm/rust/build.py` writes them.

## Host settings core

The allocation-free crate in [programs/settings](../programs/settings/src/lib.rs) describes scalar settings and the startup/module lists with their name, YAML path, type and allowed values, default, short explanation, and whether they apply immediately or after a restart. Its document editor changes one value while preserving comments, line endings, and unrelated content. Values and the complete resulting file are validated before a storage write. Password and tunnel-key entries are secrets: reads report only whether a nonempty value is present, and this core refuses to change them.

`PcStorage` adapts an existing `mantos_core::files::FileSystem` to the editor's `Files` trait. The caller supplies the mounted PC filesystem; the adapter does not open or write a disk itself. Since filesystem reads are mutable and `read == None` can mean missing, damaged, or too large, the adapter uses `file_size` for oversized inputs and, when no size is available, lists the parent directory to distinguish an absent entry from a read failure. `Files::read` therefore takes `&mut self`.

`Mount` and `MountGuard` provide scoped, injected access to that filesystem. `with_storage` runs a callback with the unchanged `PcStorage`; `Ok(None)` means no mount, `Err(MountError::Failed)` means mount/guard acquisition failed, and `Ok(Some(result))` preserves the operation result. The mock tests cover guard release after operations and errors.

A concrete PC lifecycle adapter is blocked by the current public API: `kernel/x64/src/fs/mod.rs` has `mount` and `file_system`, but no public unmount or reliable public mounted-state query. `file_system()` returns a guard even when no disk is mounted, and the disk accessor is crate-private. The injected interface is therefore implemented and host-tested without claiming a concrete PC backend.

The `command` module provides the host-testable `settings list|info|get|set|reset` frontend. It parses an argument slice, writes command output and errors to a `fmt::Write`, and calls the catalog/editor through the mockable `Files` trait. `get` prints values or defaults and reports secrets only as `set`/`unset`; `set` and `reset` use the validated editor, while `list` and `info` describe the catalog. Invalid syntax, unknown names, invalid values, and backend failures produce errors without exposing secret contents.

## Isolated shell dispatch adapter

[programs/settings/src/shell.rs](../programs/settings/src/shell.rs) provides `dispatch(files, line, output)` for an msh-style `settings` command line. It returns `None` for unrelated commands and `Some(success)` after calling the existing `command::run` frontend with injected `Files` and a `fmt::Write` sink. The allocation-free parser handles quotes, escapes, empty values and the shell's argument limit; malformed settings input receives the frontend's static usage text, and pipeline/redirection operators are not executed implicitly. Output and backend failures return `false` without echoing arguments or secret values.

This adapter is **not wired into `msh`**. The real shell currently uses SDK calls directly and has no injected `Files` backend. Connecting it requires a public PC mount/filesystem lifecycle API: `kernel/x64/src/fs/mod.rs` still lacks a public unmount and reliable mounted-state query. A direct SDK/storage wiring would be an untested detour and was deliberately not implemented. No shell, MCP, storage, mount, kernel, Pi, tablet or disk integration is included in this slice; the mock tests cover dispatch, parsing, errors and output failures only.

## Isolated MCP/control-panel facade

[programs/settings/src/facade.rs](../programs/settings/src/facade.rs) exposes a typed `Request` (`List`, `Info`, `Get`, `Set`, `Reset`) and `dispatch(files, request, output)`. It delegates to the same `command::run` frontend as the shell, so names, types, defaults, validation, output and errors remain identical. Structured `set` requests accept at most 128 values. Secrets are returned only as `set`/`unset` presence, and invalid names/values or backend failures do not echo input or secret contents.

This is an isolated facade, **not a real MCP or control-panel transport**. No network server, authentication, UI, shell, storage, mount, kernel, Pi, tablet or disk integration is included. A concrete integration still needs the blocked public PC mount/filesystem lifecycle API and an explicit output/transport adapter; a direct SDK/storage detour was not implemented. Mock tests cover catalog operations, controlled changes, secret handling, consistent errors and request limits.

The `lists` module validates the existing list-valued `startup.yml` and `modules.yml` formats with the allocation-free YAML reader. Startup commands need an absolute path, no control characters, and must fit the kernel's argument count and byte limits. Module names contain 1–31 lowercase ASCII letters, digits or `-`; duplicates and more than eight modules are refused. Empty `programs:` and `modules:` lists are allowed. Errors contain only a line and category, never a command or module value; secrets are never rendered.

Startup programs and modules are integrated into the catalog and editor. `ListChange::Set` accepts a complete list and `ListChange::Reset` removes it; an explicitly empty list keeps its YAML header and reads as `[]`. The editor preserves comments and unrelated source content, including CRLF line endings, and validates the complete result before writing. The command frontend accepts comma-separated module names with `settings set modules one,two`. For startup, each `VALUE` is one complete command, for example `settings set startup /bin/webserver "/bin/top 5"`; `settings set startup ""` sets an empty list, and `settings reset startup` removes it. Startup commands can contain arguments, but validation errors never include their values.

The `tunnel.yml` entries are `tunnel.server`, `tunnel.user`, `tunnel.host_key`, `tunnel.port`, `tunnel.remote_port`, and `tunnel.local_port`. The first three are required and have no defaults; `host_key` must be an Ed25519 SSH public-key line. The ports are nonzero `u16` values and default to `22`, `2323`, and `23`. All apply when the tunnel program starts. The tunnel program reads at most 511 bytes of `tunnel.yml`; larger documents are refused before reading or writing. Resetting an optional port removes its YAML entry and restores that default; resetting a required value is refused because it would make the file invalid. `tunnel.key` remains a separate secret setting and is not changed by this slice.

## Host transaction core

[programs/settings/src/transaction.rs](../programs/settings/src/transaction.rs) provides an allocation-free `no_std` transaction and recovery API over an injected `TransactionBackend`. A transaction stores both the old and new complete documents in redundant, checksummed journals, writes and syncs a temporary document, atomically renames it, and syncs the directory. Cleanup removes recovery records newest-first with directory syncs. Recovery accepts only a complete old or new document matching a valid journal; repeated recovery is supported. If both journals are damaged or disagree, recovery refuses to change files rather than guessing.

`atomic_rename` and file/directory `sync` are **backend requirements, not MantOS primitives provided by this crate**. The in-memory tests simulate crashes and damaged journals; they do not establish durability on a real filesystem. A concrete backend must implement atomic replacement rename and durable file/directory synchronization, or this API cannot claim power-loss safety. No concrete PC/Pi adapter or real disk is included.

## Desktop screen-size adapter

`load_desktop` and `save_desktop` connect the paired `desktop.screen.width` and `desktop.screen.height` catalog entries through an injected `Files` implementation. Modern `desktop.yml` is read once with the existing 4096-byte limit; a missing modern file falls back to `/DESKTOP.CFG` and `/desktop.cfg`. Reading preserves the existing desktop behavior: both values must be present and numeric `u32` values, including values outside the new catalog ranges. Saving validates the pair against the catalog ranges and calls the shared editor once, preserving comments, CRLF and unrelated content. Existing incomplete or malformed modern files are refused rather than silently repaired.

The desktop's private `settings` module now adapts `mantos_sdk` to the injected `Files` interface and delegates to `load_desktop`/`save_desktop`; its existing `load()`/`save()` call sites remain unchanged. The SDK adapter uses file status and, when necessary, a parent-directory listing to distinguish absent files from read failures. Saving creates the desktop folders when needed and performs one editor write, but does **not** claim atomic replacement or power-loss safety. Power-loss safety requires an explicit transactional backend implementing the separate transaction API requirements. Host tests use a simulated platform; no real UI or disk integration was run.

This is not yet a completed shell command or storage service. The following remain open for #123/#102:

- connecting the command frontend to `msh` and the typed facade to real MCP/control-panel transports after a public PC mount/filesystem lifecycle API and explicit transport/output adapters exist;
- validating the desktop SDK adapter in QEMU and on physical hardware (no real UI/disk integration was run here);
- implementing the concrete PC `Mount` adapter after a public mounted-state/unmount API exists, and read-only Pi/tablet backends (Pi/tablet storage is not implemented here);
- implementing a concrete transaction backend with atomic replacement rename and durable file/directory synchronization;
- applying network and other restart-dependent changes without a restart.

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

## Startup programs

```yaml
programs:
  - /bin/webserver
  - /bin/telnetd
  - /bin/top 5
```

These programs start in the background after boot, in this order. Each entry is the full path followed by up to 128 arguments, separated by spaces; the arguments together may occupy at most 64 KiB including their separating spaces. If one cannot be started, the others still are. `programs:` with nothing below starts none. Without the file, the web server starts and telnet starts only when a valid system password exists; on the Raspberry Pi `status` also starts.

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
