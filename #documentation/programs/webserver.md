# Webserver process

`webserver` is a small HTTP server for the PC and the Raspberry Pi. It starts automatically, listens on port 80 and serves files from `/www`; `/` maps to `/www/index.html`. If the port is already in use, for example because the copy started at boot is still running, the program ends with a message.

The [Nightfall homepage](../../www/index.html) is installed as `/www/index.html` by the [Makefile](../../Makefile). The server supports `GET` and `HEAD`, returns `404` for missing files, and rejects paths containing `..` or backslashes.

## Website routes

- `/` and `/status/` load the same page from `/www/index.html`. The status view fetches `/api/status` every five seconds while visible. The server shares one snapshot across all connections for 500 ticks (five seconds), including failed readings. CPU usage is the change in non-idle ticks divided by elapsed ticks, so the first reading needs another sample. The browser keeps up to one minute of observations; it does not invent data before the page opened. Missing counters are shown as unavailable.
- The model identifies the build platform (PC, Pi 1 B+ or Galaxy Tab S), not a PC chassis identifier. The PC reports its processor brand and base frequency when CPUID provides them. Memory and process figures come from the kernel.
- `/docs/` opens the same viewer as the [local documentation service](../index.md). `/docs/<path>.md` returns the original Markdown, including nested program guides. Only catalogued Markdown files are published there; repository links open on GitHub. No directory listing or repository file server runs on MantOS.
- When building `webserver`, Python 3 packages the catalog, rendered pages and viewer assets into the executable. Search runs in the browser. Rebuild and reinstall the program after documentation changes. The catalog and PC diagram library use HTTP gzip encoding. ARM also compresses Markdown sources and shows diagram source instead of bundling Mermaid to fit the boot image.

## Opening the website

On the Pi, open the address that the display shows next to `NET`. The page is part of the [system image](../../kernel/arm/rust/README.md#mantos-with-the-status-display).

On the PC, for host access through QEMU user networking, forward a host port to guest port 80:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:8080-:80 \
  -device e1000,netdev=net0
```

Then open <http://127.0.0.1:8080/>. The guest address remains `http://10.0.2.15/` inside the QEMU network.

The SDK exposes nonblocking `socket`, `bind`, `listen`, `accept`, `send`, `recv`, and `close` wrappers. A would-block result is `-2`; callers should yield and retry. `accept` returns a new descriptor for each client while the listener stays open.

For local TLS termination in front of this HTTP server, see the [reverse proxy guide](reverseproxy.md). The proxy forwards to the webserver's guest address; it does not change the HTTP server's port or file-serving behavior.

The server handles up to four clients at once in one loop, so a slow or idle client does not hold up the others. It drops a client that makes no progress for 10 seconds. Further clients wait in the kernel's [accept queue](../syscalls.md#tcp-sockets).
