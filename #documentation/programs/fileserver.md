# Fileserver process

`fileserver` is an HTTP file server for the PC and, after the Pi image integration described below, the Raspberry Pi. It is started manually and is **not** started automatically. The default port is 8080. Start it with a password of at least eight characters:

```text
fileserver testpassword
```

The optional second argument selects another port. Alternatively, put the password on the first line of `/fileserver.conf` and start `fileserver` without arguments. The user name is always `mantos`. Never print or share the password.

> **Security:** HTTP Basic authentication does not encrypt the password or the file contents. Use this server only in your own trusted network, never on an untrusted network or the public internet.

## Upload and download with curl

On Windows, use `curl.exe` (or a current PowerShell with curl installed):

```bat
curl.exe -u mantos:testpassword -T hello.txt http://192.168.1.50:8080/hello.txt
curl.exe -u mantos:testpassword http://192.168.1.50:8080/hello.txt --output downloaded.txt
```

On Linux or in WSL:

```sh
curl -u mantos:testpassword -T hello.txt http://192.168.1.50:8080/hello.txt
curl -u mantos:testpassword http://192.168.1.50:8080/hello.txt --output downloaded.txt
```

A new upload returns `201 Created`; replacing an existing file returns `204 No Content`. `GET` downloads a file, `HEAD` returns its headers without its body, and `GET` on a folder returns its entries as plain text, one per line. Other methods return `405` with an `Allow` header. The server uses `Connection: close` and supports curl's `Expect: 100-continue` handshake.

For QEMU user networking, forward a free host port to the guest port on which `fileserver` listens. For example, with guest port 8080:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:18080-:8080 \
  -device e1000,netdev=net0
```

Then use `http://127.0.0.1:18080/hello.txt` from the host. Choose a different free host port when other QEMU tests are running. Inside the guest, the QEMU address is normally `10.0.2.15`.

## Limits and behavior

- Uploads are limited to 16 MiB and require `Content-Length`; chunked transfer encoding is refused. The complete body is mapped into memory and written once, so a disconnected upload does not replace the old file. Only one upload runs at a time; downloads continue meanwhile. **Current PC kernel limitation:** TCP uploads larger than about 16 KiB can stall because the kernel drains its 4 KiB receive queue without sending a window-update ACK. Small uploads work; large-upload support needs a kernel networking fix.
- Downloads use ranged reads and work for files larger than the 64 KiB read-call buffer. The server first determines the length, sends `Content-Length`, and closes early if a later read fails.
- A new FAT32 file needs an 8.3 name (at most eight base-name bytes and three extension bytes). The server cannot create folders. Existing long-name files can be replaced.
- Paths are percent-decoded and limited to 511 bytes. Traversal, empty or dot components, backslashes, control characters, NUL, and invalid UTF-8 are refused. The current kernel syscall path buffer effectively accepts at most 510 path bytes; see the report for this kernel limit.
- Headers are limited to 4 KiB, with a 10-second header timeout and a 30-second transfer idle timeout. At most four connections are handled by this process. The kernel has 12 TCP sockets for the whole system, including listeners, and a 2,048-byte maximum per socket syscall.
- Five wrong passwords in a row cause `429` responses for 10 seconds. Authentication failures return `401` with `WWW-Authenticate`.
- Each finished transfer is logged as method, path, bytes, and result. Passwords are never logged.

## Raspberry Pi image integration

The PC Makefile does not modify the Pi kernel. To include the program in the Pi image, add `"fileserver"` to the program tuple in `kernel/arm/rust/build.py` (`build_programs`, currently the tuple containing `demo`, `hello`, `load`, `msh`, `parent`, `status`, `telnetd`, `webserver`, and `worker`). Add `program!("fileserver")` to the `bin` entries in `kernel/arm/rust/src/system.rs`. Do **not** add a `runtime::start` call for fileserver; it must remain manual. These two kernel-file edits are intentionally not made by this program change.

See also [Webserver](webserver.md) for the nonblocking socket template and [TCP sockets](../syscalls.md#tcp-sockets) for kernel socket limits.
