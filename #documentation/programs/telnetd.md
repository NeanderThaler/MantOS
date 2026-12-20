# Telnetd process

`telnetd` is a basic user-mode telnet server for the 64-bit kernel's QEMU `e1000` network path. The kernel shell starts it automatically alongside `webserver` when networking is available. It listens on `10.0.2.15:23` and provides a remote `mantos>` shell.

The server supports basic telnet negotiation, line editing with backspace, CRLF input, and one interactive session at a time. Its shell commands are `help`, `exit`, `ls [path]`, `cat <path>`, `cd [path]`, `pwd`, `ps`, `spawn <executable>`, `wait <pid>`, and direct executable names with optional whitespace-separated arguments, such as `mrustc /compiler/hello.rs /bin/hello`. It is intentionally smaller than the console `msh` shell: it does not provide the editor, keyboard-layout commands, or a full terminal emulator.

For host access through QEMU user networking, forward a host port to guest port 23:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:8080-:80,hostfwd=tcp:127.0.0.1:2323-:23 \
  -device e1000,netdev=net0
```

Then connect with a telnet client, for example `telnet 127.0.0.1 2323`, or use a raw TCP client that filters telnet negotiation bytes. The guest address is `10.0.2.15:23`. The [webserver](webserver.md) remains available at <http://127.0.0.1:8080/> when both forwards are configured.

The implementation uses the SDK's nonblocking socket wrappers. The kernel socket table supports four descriptors and demultiplexes connections by local port and peer address, so HTTP and telnet listeners can run concurrently. This is a basic remote-shell service without authentication or encryption; it is intended for the local QEMU environment.
