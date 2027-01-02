# Network

The shared network stack in [net/stack.rs](../kernel/shared/src/net/stack.rs)
implements Ethernet, ARP, IPv4, IPv6, ICMP echo, TCP, and UDP. It does not touch a
network card. Each target supplies received frames, the current time, and a way
to send queued frames. Programs use the nonblocking socket calls in
[calls.rs](../kernel/shared/src/net/calls.rs).

```mermaid
flowchart LR
    A[Network card] --> B[Target adapter]
    B --> C[Shared stack]
    C --> D[ARP and IPv4 or NDP and IPv6]
    D --> E[TCP or UDP socket]
    E --> F[Program system call]
    F --> G[Queued outgoing frame]
    G --> B
```

## Packet path

On the PC, the [e1000 driver](../drivers/e1000/src/lib.rs) supports PCI
devices `8086:100e` and `8086:10d3`. It has 16 receive and 16 transmit
descriptors, each with a 2,048-byte buffer. Polling and IRQ completion call
[net/mod.rs](../kernel/x64/src/net/mod.rs), which passes frames to the shared
stack and sends queued frames.

On the Pi, the [network thread](../kernel/arm/rust/src/network.rs) owns the USB
Ethernet adapter. It receives up to 16 frames per burst, polls the stack once
per tick, sends queued frames, and checks the link once per second. It waits two
seconds after a failure before restarting. The default adapter is the SMSC95xx
USB chip. A `serial-network` build can use the second serial port instead for
QEMU.

Frames are at most 1,514 bytes without the Ethernet checksum. The shared output
queue holds 16 frames, and the ARP cache holds eight neighbors.

## Sockets and limits

| Protocol | Current limit or behavior |
| --- | --- |
| TCP descriptors | 12 slots for listeners and connections |
| Pending accepts | 4 per listener |
| TCP send buffer | 16 KiB per connection |
| TCP receive buffer | 16 KiB per connection |
| TCP payload | 1,460 bytes for IPv4, 1,440 for IPv6 |
| UDP sockets | 4 sockets |
| UDP receive queue | 4 datagrams per socket |
| UDP payload | 1,472 bytes for IPv4, 1,452 for IPv6 |
| One socket call | At most 2,048 bytes |

TCP uses sequence numbers, acknowledgments, ordered delivery, and
retransmission. It retransmits after 50 ticks (0.5 seconds at 100 ticks per
second), up to 20 unanswered retransmissions. A closed descriptor can linger for
1,000 ticks (10 seconds).

Several segments are on their way at once, as many as the peer has space for. The
stack starts with four and sends more while confirmations arrive. After three equal
confirmations or half a second without one, it repeats what is missing and slows
down. A peer without space is asked again every half second.

Programs accept connections, or open them with system call 67. A new connection
tells whether it is refused, gets no answer within 10 seconds, or has no route.
A connection to the machine's own address stays inside the stack and takes two
descriptors. Frames from outside that claim to come from this address are
dropped.
The SDK `http` module and `fetch` program provide HTTP/1.0 and HTTP/1.1 downloads.

The receive window advertises free space in the 16 KiB TCP receive buffer. A
window update is sent when free space has grown by at least half the buffer
compared with what the peer knows. UDP keeps the source address and port with
each queued datagram. Port zero and receives on unbound sockets are rejected.

## DHCP and address settings

The allocation-free [DHCP client](../kernel/shared/src/net/dhcp.rs) uses UDP
ports 67 and 68. It requests the address, router, DNS server, lease, and renewal
options. If the server does not supply a lease time, the default is 3,600
seconds. Request retransmissions back off at 4, 8, 16, 32, and then 64 seconds,
with jitter. A request phase makes four attempts before discovery starts again.
The client renews and rebinds using the lease timers.

Both machines read [`network.yml`](settings.md#network). Without it, the PC uses
DHCP, and after 10 seconds without a lease `10.0.2.15/24`, gateway `10.0.2.2`,
and DNS server `10.0.2.3`. A later lease replaces these settings.

On the Pi the file is part of the image. The
[system build](../tools/build/arm_build.py) writes it from `--address`,
`--gateway`, and `--dns`, by default `192.168.178.36/24` with gateway and DNS
server `192.168.178.1`.

## IPv6 from a normal PC QEMU boot

`make runMant` and `make runDebug` enable both IP families on the e1000 user network.
The guest keeps IPv4 DHCP and its automatic link-local IPv6 address. Leave `address6`
unset for this setup. Existing disk images keep their network settings when updated.
The guest sees QEMU's host as `10.0.2.2` and `fd42:6::2`. QEMU advertises
`fd42:6::/64`. Once `ip` shows an address in that prefix, try `fetch -6 http://example.com/`.
Public HTTP requires working IPv6 **on the host running QEMU** and DNS over IPv4.
In WSL, check the distribution's IPv6 route, not just Windows connectivity.

For a manual test, start a server in a separate terminal **on the machine running QEMU**
(in the same WSL distribution when using WSL). Serve only a temporary directory:

```sh
dir=$(mktemp -d)
echo 'Hello over IPv6' > "$dir/hello.txt"
python3 -m http.server 8000 --bind ::1 --directory "$dir"
```

At the `K>` prompt, enter `msh`, then:

```text
ip
ping -c 1 10.0.2.2
ping -c 1 fd42:6::2
fetch http://[fd42:6::2]:8000/hello.txt
```

The last command should print `Hello over IPv6`. Stop the host server with Ctrl+C.
`make qemu-ipv6-check` builds or updates the PC image as usual, then tests a copy
with temporary shell credentials and an IPv6-only host HTTP server on a free port.
It checks both pings and a fresh response body without needing an external network.

Run `python3 tools/std/ipv6.py --disk mantoshdd.img` for an isolated PC check.
A simulated router answers router solicitation and advertises a prefix. The test
checks duplicate address detection, AAAA lookup and an HTTP exchange addressed to
`2001:db8:42::80` via the router's Ethernet address. No public network is used.

## IPv6 host routing

The shared [IPv6 path](../kernel/shared/src/net/ipv6.rs) runs alongside IPv4,
even while DHCP is waiting. The default is `fe80::/64` with a modified EUI-64
interface ID from the adapter MAC. Add `address6: fd42::1/64` to the usual
`network.yml` for a fixed unicast address instead of SLAAC. Use a unique address
on each machine. The host solicits a router and tracks one default route and
one advertised on-link /64. For an autonomous /64 it probes the new address for
duplicates before use. Link-local and static addresses are not probed. The
router, on-link prefix and SLAAC address have separate lifetimes. Without a
router, only directly connected destinations are reachable. MantOS does not
forward packets or support extension headers, fragmentation, general multicast
sockets or `::1` loopback. Use the interface's own
address for local delivery. TCP and UDP port reservations are shared with IPv4.

The SDK returns `core::net::Ipv6Addr` from `address6()`. Use `bind6` with a TCP
or UDP descriptor, then the existing listen/accept or `udp_connect6` path.
`connect6` starts or polls TCP. Existing send/receive calls transfer payloads;
`peer6` and `udp_recv_from6` also report endpoints. `ping_send6` shares the
existing ping receive queue. `dns::resolve6` accepts literals and requests AAAA
records over the configured IPv4 DNS transport. No IPv4-mapped addresses are used.

For isolated guest checks, build [std](std.md) and run `python3 tools/std/ipv6.py
PATH_TO_STDTEST --disk FRESH_PC_IMAGE` in a Linux build copy. Omit `--disk` and
supply the ARMv6 stdtest binary to build and run the Pi serial-network image.
The peer checks the wire checksums, echo data, UDP and both TCP directions.

## DNS

The kernel stores the configured DNS server and returns it through system call
63, or zero if none is known. A lease DNS server takes precedence over the fixed
or fallback setting.

The allocation-free DNS codec is shared by the SDK and the kernel's SNTP client.
SNTP DNS transaction IDs come from the target's random source. The SDK resolver
sends UDP A queries, follows at most eight CNAME steps, and
limits compression-pointer jumps to 16. Its packet buffer is 512 bytes. The
[nslookup program](../programs/nslookup/) uses this resolver.

## Date and SNTP

The PC reads its CMOS clock at startup and assumes UTC. Both machines use SNTP
UDP port 123 when a network address is available. The server comes from the
optional `time:` key in `network.yml`, defaulting to `pool.ntp.org`; `time: none` disables it. A reply is
accepted only from the expected server and port, in server mode, with nonzero
stratum and the random originate timestamp that was sent. Errors are retried
with growing pauses; a successful server is asked again once a day. While the
server or gateway does not answer ARP, it is asked twice a second at most. The date
is unknown until CMOS or SNTP supplies it. No test needs internet access.

## Ping

The stack answers pings, and programs can send them with system calls 64 and 65.
Eight programs can do so at once, each with up to 16 open requests. A reply only
counts if its address, numbers, content and checksum are right. See the
[ping guide](programs/ping.md).

## Diagnostics

The shared [diagnostics codec](../kernel/shared/src/net/diagnostics.rs) encodes
MANT events in packets of at most 512 bytes. The PC has an optional QEMU UDP
diagnostic path on ports 5001 to 5000. The Pi trial records and their receivers
are described in [raspberry-pi.md](raspberry-pi.md#results-on-the-board).

## Known limits

- IP fragmentation and reassembly are not implemented. VLANs and
  jumbo frames are not supported.
- Socket calls are nonblocking. There are no blocking ones.
- The PC drives the e1000 and Realtek adapters (RTL8168/8111, RTL8139C+); the Pi its USB and serial adapters.
- Board and physical-NIC results are recorded in
  [raspberry-pi.md](raspberry-pi.md), not inferred from QEMU tests.
- For later work, see [roadmap.md](roadmap.md).