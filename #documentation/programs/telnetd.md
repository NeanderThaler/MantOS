# Telnetd process

`telnetd` lets you use the MantOS shell from another computer, on the PC and on the Raspberry Pi. It starts automatically and listens on port 23. Each client gets a terminal with its own [msh](msh.md), so all commands of the shell work, including its editor.

**Telnet requires the system password and does not encrypt the connection.** Everyone who can reach port 23 can try the password. Use it only in networks you trust.

- **Raspberry Pi:** `telnet 192.168.178.36`, or the address that the display shows next to `NET`.
- **PC in QEMU:** forward a port of the host to port 23, then use `telnet 127.0.0.1 2323`:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:8080-:80,hostfwd=tcp:127.0.0.1:2323-:23 \
  -device e1000,netdev=net0
```

Windows has a telnet client as an optional feature. PuTTY works as well, with the connection type Telnet.

## Behavior

- **Ctrl+C** ends the program that the shell waits for. The arrow keys, Home, End, Page Up, Page Down, Delete and Esc work in the editor.
- **Characters** are typed on the keyboard layout of MantOS, because programs expect keys. Characters that the layout does not have are dropped.
- **Window size:** clients that report it, as most do, get a console of that size.
- **Password:** the server starts with `Password: `. Typed characters are not echoed. Only the correct password starts `msh`. Three wrong passwords close that connection. Five wrong passwords in a row from any client refuse new logins for 10 seconds.
- **Sessions:** two authenticated shell sessions can be open. Unauthenticated login attempts have separate bounded slots and close after 30 seconds, so they cannot occupy a shell forever. A further client gets `Too many sessions`.
- **End:** `exit`, a closed connection, or 10 minutes without input and output end the shell and the program it waits for.

Without a valid `/MantOS/conf/password.yml`, telnetd does not start: it reports `telnetd: no system password; set one with passwd`, or says that the invalid file must be deleted first. Run [passwd](passwd.md) to create it on the PC. On the Pi, rebuild the image with `MANTOS_PASSWORD` because files outside `/tmp` are read-only.

If port 23 is already in use, for example because the copy started at boot is still running, the program ends with a message.

## Source

[keys.rs](../../programs/telnetd/src/keys.rs) turns the bytes of the client into keys and scancodes. [main.rs](../../programs/telnetd/src/main.rs) moves input and output between the connections and the [terminals](../syscalls.md#terminals). One loop serves all sessions without waiting for any of them.
