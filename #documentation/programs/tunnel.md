# Tunnel

`tunnel` makes a port of MantOS reachable through an SSH server, like `ssh -N -R`. MantOS connects to the server, so it works behind a router that lets nothing in, and no second computer is needed next to it.

```mermaid
flowchart LR
    A[Your computer] -->|SSH login| B[Server, port 2323 on 127.0.0.1]
    M[tunnel on MantOS] -->|SSH connection from MantOS| B
    M -->|port 23| T[telnetd]
```

The server listens only on its own loopback address. To use the port you need a login on the server and then the [system password](../settings.md#system-password). The way from your computer to MantOS is encrypted by SSH.

It needs hardware random numbers: a PC processor with `RDRAND`, or the Raspberry Pi. In QEMU add `-cpu qemu64,+rdrand`. The Galaxy Tab has none, so `tunnel` is not part of it.

## Set it up

1. **On the server**, make a user that can do nothing but offer this port:

```sh
sudo useradd --create-home --shell /usr/sbin/nologin mantos-tunnel
sudo install -d -m 700 -o mantos-tunnel -g mantos-tunnel /home/mantos-tunnel/.ssh
cat /etc/ssh/ssh_host_ed25519_key.pub
```

A MantOS that loses power or network does not close its connection. The server may then keep the port for hours, and MantOS cannot get it back. To prevent this, write `/etc/ssh/sshd_config.d/mantos-tunnel.conf`:

```text
Match User mantos-tunnel
    ClientAliveInterval 30
    ClientAliveCountMax 3
```

Then check the settings with `sudo sshd -t` and reload the SSH service (`sudo systemctl reload ssh` on Debian and Ubuntu). Keep your current login open until a new one has worked.

2. **On MantOS**, write `/MantOS/conf/tunnel.yml`. `host_key` is the line that `cat` has printed:

```yaml
server: example.org
user: mantos-tunnel
host_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI...
```

| Name | Default | Meaning |
| --- | --- | --- |
| `server` | | Name or address of the SSH server |
| `port` | 22 | Port of the SSH server |
| `user` | | User on the server |
| `host_key` | | Ed25519 host key of the server. Another key is refused. |
| `remote_port` | 2323 | Port that the server listens on |
| `local_port` | 23 | Port of MantOS that connections go to |

3. **On MantOS**, run `tunnel key`. The first time it makes a key in `/MantOS/conf/tunnel.key`, then it prints the public line.

4. **On the server**, add that line to `/home/mantos-tunnel/.ssh/authorized_keys`, with these limits in front of it:

```text
restrict,port-forwarding,permitlisten="127.0.0.1:2323",permitopen="127.0.0.1:2323" ssh-ed25519 AAAA... mantos
```

5. **On MantOS**, run `tunnel`, or add `/bin/tunnel` to the [startup programs](../settings.md#startup-programs). It needs a running [telnetd](telnetd.md), so set a password with [passwd](passwd.md) first.

6. **On your computer**:

```sh
ssh -t you@example.org telnet 127.0.0.1 2323
```

Or forward the port to your computer with `ssh -L 2323:127.0.0.1:2323 you@example.org` and connect to `127.0.0.1:2323`.

### Raspberry Pi

The Pi cannot save files, so the settings and the key are part of the image. Make the key on the computer that builds it, and give the build both files:

```sh
ssh-keygen -t ed25519 -N '' -f tunnel_key
MANTOS_PASSWORD=... MANTOS_TUNNEL=tunnel.yml MANTOS_TUNNEL_KEY=tunnel_key \
  python3 kernel/arm/rust/build.py --system
```

Add the line of `tunnel_key.pub` to the server as in step 4. Keep the key and the image out of the repository. The image starts `tunnel` by itself.

## Behavior

- **Connections:** four at once. `telnetd` itself allows two sessions. Each connection takes two of the [12 TCP slots](../network.md#sockets-and-limits) of MantOS.
- **End of a connection:** when the server closes its side, MantOS keeps the connection for five more seconds, so that a late answer still arrives.
- **Lost connection:** `tunnel` connects again, after 5 seconds and then at most every 60 seconds.
- **Silent server:** after 90 seconds without an answer the connection counts as lost. The server may still hold the port for the old connection until its `ClientAliveInterval` limit from step 1 ends it. Connections to the port in the meantime can put that limit off, so do not let a monitor probe it every few seconds.
- **Ctrl+C** ends `tunnel` if you started it in a shell.
- **The key** is not encrypted. Every program on MantOS can read it, so limit what it can do on the server, as in step 4.

Messages start with `tunnel:`. For a program started at boot, the `log` command of the [shell](msh.md) shows them.

## Source

[session.rs](../../programs/tunnel/src/session.rs) runs one SSH connection and [config.rs](../../programs/tunnel/src/config.rs) reads the settings. SSH comes from the [sunset](https://github.com/mkj/sunset) library, for now from [a fork](https://github.com/NeanderThaler/sunset) with changes that are not merged there yet.
