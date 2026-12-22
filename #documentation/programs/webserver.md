# Webserver process

`webserver` is a small HTTP server for the PC and the Raspberry Pi. It starts automatically, listens on port 80 and serves files from `/www`; `/` maps to `/www/index.html`. If the port is already in use, for example because the copy started at boot is still running, the program ends with a message.

The repository's [static page](../../www/index.html) is installed as `/www/index.html` by the [Makefile](../../Makefile). The server supports `GET` and `HEAD`, returns `404` for missing files, and rejects paths containing `..` or backslashes.

On the Pi, open the address that the display shows next to `NET`. The page is part of the [system image](../../kernel/arm/rust/README.md#mantos-with-the-status-display).

On the PC, for host access through QEMU user networking, forward a host port to guest port 80:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:8080-:80 \
  -device e1000,netdev=net0
```

Then open <http://127.0.0.1:8080/>. The guest address remains `http://10.0.2.15/` inside the QEMU network.

The SDK exposes nonblocking `socket`, `bind`, `listen`, `accept`, `send`, `recv`, and `close` wrappers. A would-block result is `-2`; callers should yield and retry. `accept` returns a new descriptor for each client while the listener stays open.

The server handles up to four clients at once in one loop, so a slow or idle client does not hold up the others. It drops a client that makes no progress for 10 seconds. Further clients wait in the kernel's [accept queue](../syscalls.md#tcp-sockets).
