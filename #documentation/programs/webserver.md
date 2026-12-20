# Webserver process

`webserver` is a small user-mode HTTP server for the 64-bit kernel's QEMU `e1000` network path. The kernel shell starts it automatically when networking is available. It listens on `10.0.2.15:80` and serves files from the FAT32 `/www` directory; `/` maps to `/www/index.html`.

The repository's [static page](../../www/index.html) is installed as `/www/index.html` by the [Makefile](../../Makefile). The server supports `GET` and `HEAD`, returns `404` for missing files, and rejects paths containing `..` or backslashes.

For host access through QEMU user networking, forward a host port to guest port 80:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:8080-:80 \
  -device e1000,netdev=net0
```

Then open <http://127.0.0.1:8080/>. The guest address remains `http://10.0.2.15/` inside the QEMU network.

The SDK exposes nonblocking `socket`, `bind`, `listen`, `accept`, `send`, `recv`, and `close` wrappers. A would-block result is `-2`; callers should yield and retry. The kernel socket table supports four descriptors and demultiplexes connections by port and peer, allowing `webserver` and [telnetd](telnetd.md) to run concurrently. Each listener handles one connection at a time; this is not a general-purpose TCP workload.
