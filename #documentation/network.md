# Networking plan

## Status and scope

**ARP, ping, TCP, UDP, DHCP, DNS configuration and the network calls of programs are in the [shared part](../kernel/shared/src/net/stack.rs) since 2026-12-22.** It takes received frames, keeps the connections, and queues frames to send; it never touches hardware. Each target adds its adapter and passes on the time. The allocation-free [DHCP client](../kernel/shared/src/net/dhcp.rs) implements discovery, request, lease renewal/rebinding, retransmission and hostile-input validation.

- **PC:** [net/mod.rs](../kernel/x64/src/net/mod.rs) moves the frames in the interrupt of the `e1000`.
- **Raspberry Pi:** the network chip hangs on the USB bus, which is slow. A [thread](../kernel/arm/rust/src/network.rs) therefore moves the frames 100 times a second. It also checks the cable every second and starts the adapter again after a failure. The `webserver` of the PC [runs on the board](raspberry-pi.md#web-server-on-the-board-2026-12-22-passed) since 2026-12-22.

A QEMU networking path is implemented in the 64-bit Rust kernel. It includes PCI enumeration, an `e1000` DMA driver with polling and IRQ completion, Ethernet II, IPv4, ARP, UDP datagram sockets, a small TCP connection state machine, nonblocking user socket syscalls, and the `webserver` and `telnetd` processes. UDP parsing validates lengths, fragmentation, TTL, and checksums; received datagrams use bounded per-socket queues. UDP payloads are limited to 1472 bytes so unfragmented IPv4 packets stay within the 1500-byte MTU. Port-zero datagrams and receives on unbound sockets are rejected.

TCP programs can now initiate connections with syscall 67, including retransmission, ARP resolution, MSS negotiation, and distinct refusal, timeout, and route errors.

The 32-bit C++ [pre-kernel/intermediary](pre-kernel.md) (`boot/kernelCpp`) remains the one-way boot loader. The initial NIC driver is built into the 64-bit Rust kernel and does not depend on the experimental module loader.

The [Raspberry Pi Ethernet trial](raspberry-pi.md) shares [Ethernet/ARP/IPv4/UDP encoding](../kernel/shared/src/net/frame.rs) and [checksums](../kernel/shared/src/net/checksum.rs) with the 64-bit Rust kernel. Its separate ARM image uses the B+ USB host and LAN9514, not PCI, QEMU addresses or x86 sockets. Simulator results are not evidence of physical Ethernet operation.

**2026-12-21 Linux-assisted B+ evidence:** run `1538106117` used a nonprivileged ARMv6 ELF and the same `mantos_core::net::diagnostics` codec to send six distinct MANT messages from `192.168.178.36:5001` to the PC at `192.168.178.27:5000` (eth0, 100/full). The PC's random `MWCH0001` challenge and the returning `MWACK001` matched. The ARM encoder ran on the physical B+, while Linux provided UDP/IP/Ethernet/USB and Python replies. This is not proof of native MantOS USB, firmware boot or Ethernet. Seven baseline hashes remained intact on the same Linux boot; no reboot or deployment occurred.

The native trial is separate: after six events it accepts only a peer `MTCH0001` challenge with a big-endian run ID and 20-byte token, then returns `MTACK001`; it has no command channel. The receiver is passive by default, and `--require-ack` opts into the strict port-5000 private-unicast `/24` or loopback check after six events. A local success is not physical ACK proof. Current simulator checks cover ACK plus ARP, HFIR 7499, GUSBCFG, NYET/PING, LAN8700 PHY `0x0007c0c3` power-down/reset, and replay with a sanitized live device tree via `--dtb`; they do not establish a root cause. **On 2026-12-22 the native trial passed on the board**, with a verified reply and an [SD log of each stage](raspberry-pi.md#native-ethernet-trial-2026-12-22-passed). The earlier failures probably came from a USB power timeout that was slightly too short.

## Offline diagnostic records

[kernel/shared/src/log.rs](../kernel/shared/src/log.rs) defines the separate `MLGR` version-1 record format for future serial or storage debugging. It is not the `MANT` UDP wire protocol. Each record has a 31-byte big-endian header: magic, version, payload length, nonzero run ID, 64-bit sequence, stage, 64-bit elapsed microseconds, and 32-bit error code. The UTF-8 payload is limited to 240 bytes and is followed by a two-byte CRC-16/CCITT-FALSE checksum. Encoding and decoding are allocation-free and reject truncation, trailing bytes, invalid metadata, and checksum failures. `LogSink` provides bounded writes and partial-write/error handling; it does not itself open a device or filesystem.

The PC receiver’s optional `--jsonl PATH` writes UTC-stamped event and sequence-gap records as JSON Lines. It refuses to overwrite an existing path, and an export failure is reported without discarding an otherwise valid receiver result. This is PC-side evidence, not a MantOS storage log.

## Implemented QEMU milestone

- PC guest configuration uses DHCP from QEMU's user-network server. The fixed `10.0.2.15/24`, gateway `10.0.2.2` is a fallback after 10 seconds; the serial `DHCP: lease acquired` and `DHCP: address ...` messages identify the source of the address.
- PCI `8086:100e` detection, memory BAR mapping, bus mastering, and low-RAM RX/TX descriptor rings.
- Polling and IRQ-driven packet I/O with checksum validation, bounded buffers, and TX completion handling.
- Twelve TCP sockets with separate listeners and accepted connections, handshake, ordered delivery, retransmission with a limit of about 10 seconds, close handling, and demultiplexing by local port and peer address.
- Flow control for received TCP data: each connection has a buffer of 16 KiB, every segment tells the peer how much is free, and a peer that had to stop is told when half of it is free again.
- Four UDP socket descriptors with bind/connect/send/receive/close operations, source metadata in the Rust kernel API, bounded datagram queues, and connected-socket filtering.
- Syscalls 25–31 for TCP socket creation, bind, listen, accept, send, receive, and close; syscalls 43–48 for UDP socket, bind, connect, send, receive, and close; syscall 63 returns the configured DNS server or zero. Syscalls 64 and 65 send and receive ICMP echo requests for the `ping` program; replies are matched by process, identifier, address, sequence, payload, and checksum.
- The SDK DNS resolver sends recursive A queries over connected UDP sockets, follows bounded CNAME chains, and validates compression pointers and answer counts. The PC fallback DNS server is `10.0.2.3`; a DHCP lease's DNS option takes precedence. Fixed and fallback configurations accept a `dns A.B.C.D` line. The Pi `--dns` option writes that line for fixed addresses.
- Automatic `webserver` startup with static content from `/www`, plus automatic `telnetd` startup with `msh` on guest port 23.

The host-facing acceptance tests are `http://127.0.0.1:8080/` and a telnet connection to `127.0.0.1:2323` when QEMU forwards host ports 8080 and 2323 to guest ports 80 and 23. A temporary SDK UDP client also completed a DNS query/response exchange with QEMU's `10.0.2.3:53` service. The SDK's `udp_recv` currently discards source address metadata; the Rust kernel API retains it for future `recvfrom`-style extensions. See the [webserver guide](programs/webserver.md) and [telnetd guide](programs/telnetd.md) for process and SDK details.

## Reference environment and goals

- Use a QEMU `e1000` PCI NIC as the first hardware target (Intel 82540EM-compatible, commonly PCI ID `8086:100e`). Add other NIC models as separate drivers later.
- Extend the implemented Ethernet II, IPv4, ARP, and UDP path with a general packet-buffer API and additional socket options.
- Use DHCP for the QEMU guest where available, with the documented fixed-address fallback for isolated tests.
- Extend the nonblocking user socket API with blocking waits and safer scheduler integration before general-purpose TCP workloads.
- Validate in QEMU first. Physical-NIC support is a later validation milestone, not something inferred from a successful QEMU test.

## Proposed architecture

```mermaid
flowchart LR
    A[Kernel socket API] --> B[UDP and TCP]
    B --> C[IPv4]
    C --> D[ARP]
    D --> E[Ethernet]
    E --> F[NIC driver]
    F --> G[PCI, DMA, and interrupts]
```

The receive path runs in reverse: NIC RX ring, Ethernet, optional ARP, IPv4, then UDP or TCP socket delivery. Transmit uses the same layers in the opposite direction. Each layer must validate lengths and applicable checksums before passing a packet upward.

### Source layout

```text
kernel/x64/src/
├── drivers/
│   ├── pci.rs          # PCI configuration and device enumeration
│   ├── e1000.rs        # e1000 register, descriptor, RX, and TX support
│   └── port.rs         # existing port-I/O helpers, extended as needed
└── net/
    ├── mod.rs          # network interface registration and initialization
    ├── ethernet.rs     # Ethernet header and EtherType handling
    ├── ipv4.rs         # IPv4 headers, checksums, and protocol dispatch
    ├── arp.rs          # ARP cache, requests, and replies
    ├── udp.rs          # UDP headers and datagram sockets (now in kernel/shared)
    ├── tcp.rs          # TCP connection state and reliable byte stream
    └── socket.rs       # kernel-mode socket API and buffer ownership
```

The [Makefile](../Makefile) includes `kernel/x64/src/net/*.rs` in Rust kernel source discovery. Keep new network sources within that wildcard or update the build explicitly.

## Prerequisites and integration work

| Area | Required work | Reason |
| --- | --- | --- |
| PCI | Extend configuration-mechanism access and enumeration beyond bus 0. | The current NIC path scans bus 0, enables memory/bus-mastering for the e1000, and uses the PCI-reported interrupt line for legacy PIC routing. |
| Wide I/O and MMIO | Extend [port.rs](../kernel/x64/src/drivers/port.rs) with the required wide port operations and add volatile MMIO accessors where the NIC needs them. | Device registers are not all byte-wide or port-mapped. |
| DMA memory | Provide a general physical-page allocator with explicit physical addresses, stable lifetimes, and mapping rules. | The e1000 currently uses fixed low-RAM RX/TX rings and packet buffers; a general DMA allocator remains future work. |
| Interrupts | Add MSI/APIC routing and more general IRQ registration if required by other hardware. | The legacy PIC path now has a NIC IRQ stub, dispatch, PIC unmasking, and slave/master EOI handling in [idt.rs](../kernel/x64/src/arch/x86_64/idt.rs) and [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm). |
| Build and image size | Add new sources to the build and check the Rust kernel image size. | The current pre-kernel reads a fixed 1,024 sectors (512 KiB). If the network stack exceeds that size, update the image padding/truncation and pre-kernel read length together and add a size check. |
| Concurrency | Extend packet-pool ownership and timer-based timeouts for more general workloads. | Socket state and packet queues are protected by interrupt-safe guards; the current IRQ path performs bounded protocol processing without allocation or blocking waits. |

PCI MMIO BARs and DMA memory must be mapped explicitly where required. Do not assume that every BAR or DMA buffer is covered by the existing identity mapping.

## Network interfaces

| Layer | Responsibility |
| --- | --- |
| NIC driver | Initialize the device, read its MAC address, manage RX/TX descriptors, transmit frames, receive frames, and report link/IRQ status. |
| Ethernet | Parse and build Ethernet II headers, validate frame lengths, and dispatch by EtherType. VLAN and jumbo frames are not initial requirements. |
| ARP | Resolve IPv4 addresses to MAC addresses, maintain a small cache, send requests, and process replies. Use the default gateway for off-link destinations. |
| IPv4 | Validate header length, total length, TTL, and checksum; dispatch by protocol; support the default gateway and define fragmentation behavior. |
| UDP | Validate UDP length and its checksum when present, demultiplex by source/destination port, and provide datagram send/receive operations. |
| TCP | Validate TCP headers and checksums, manage connection state and sequence numbers, retransmit lost data, deliver an ordered byte stream, and close connections cleanly. |
| Socket API | Provide `bind`, `connect`, `send`, `recv`, and `close` operations with explicit buffer ownership and error results. |

Use a fixed packet pool or another explicitly managed buffer allocator. A received buffer must not be released until all protocol and socket consumers have finished with it. Transmit buffers must remain alive until the NIC completes the transfer.

## Implementation phases

### 0. Define contracts and the test setup

- Specify the NIC, packet-buffer, network-interface, and socket interfaces before writing protocol code.
- Select the QEMU NIC model and document its PCI identity, BAR type, interrupt behavior, and test addressing.
- Decide how fragmented IPv4 packets are handled. Dropping them with a diagnostic is acceptable for the first small-packet milestones; reassembly is a later phase.
- Add parser/checksum test cases for truncated headers, invalid lengths, and invalid checksums.

Exit criterion: the interfaces and QEMU test setup are documented, and the build includes a kernel-image size check.

### 1. Add PCI and DMA foundations

- Implement PCI configuration access and enumerate the target NIC.
- Decode its BARs, enable bus mastering, and map MMIO if required.
- Allocate and map stable DMA memory for descriptors and packet buffers.
- Add the generic interrupt path needed by the NIC, while retaining polling as a bring-up option.

Exit criterion: PCI detection, BAR decoding, and DMA allocation work in QEMU without corrupting existing drivers.

### 2. Implement the e1000 driver

- Reset and initialize the NIC, read its MAC address, and configure RX/TX rings.
- Implement polling transmit and receive first, then enable IRQ-driven receive when the interrupt path is ready.
- Add bounded RX/TX queues and explicit packet-buffer ownership.
- Disable checksum offload and other optional features until the corresponding software paths are tested.

Exit criterion: the driver sends and receives Ethernet frames in QEMU, including under polling and IRQ operation, without invalid memory access or stale buffer pointers.

### 3. Add Ethernet, IPv4, and ARP

- Configure the interface MAC, static IPv4 address, netmask, and default gateway.
- Implement Ethernet parsing/building, IPv4 header validation and checksums, and ARP request/reply handling with a small cache.
- Send off-link traffic through the gateway and define behavior for unsupported fragmentation.

Exit criterion: MantOS can resolve a test peer's MAC address and exchange IPv4 packets with it. An ICMP ping implementation may be added as a separate diagnostic.

### 4. Add UDP sockets

- Implement UDP header parsing/building, length checks, checksums when present, and port demultiplexing.
- Implement the kernel-mode socket operations and datagram buffer lifetime rules.
- Test send/receive in both directions, including malformed datagrams and unknown ports.

Exit criterion: a UDP echo exchange succeeds between MantOS and a QEMU test peer, and invalid packets are rejected without a kernel panic.

### 5. Add TCP connections

- Implement TCP header/checksum handling and the connection states needed for connect, send/receive, and close.
- Track sequence and acknowledgment numbers, retransmit unacknowledged data using timer ticks, handle reordering, and apply receive-window/flow-control limits.
- Keep blocking and timer waits outside IRQ handlers. Add congestion control and optional TCP features in later hardening work.

Exit criterion: a TCP echo connection completes its handshake, transfers data in both directions, retransmits after a simulated loss, and closes cleanly.

### 6. Harden and extend

- Make IRQ-driven operation the normal path and add diagnostics for dropped packets and queue overflows.
- Add IPv4 fragmentation/reassembly, DHCP if required by the test environment, DNS, and additional NIC drivers only as separate milestones.
- Extend the existing user-mode socket syscalls with blocking waits after the scheduler and buffer-copy interfaces support them safely.
- Validate supported physical hardware separately from QEMU.

## Validation

Build and boot with a forwarded host port:

```sh
qemu-system-x86_64 -hda mantoshdd.img -serial file:serial64.log \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:8080-:80,hostfwd=tcp:127.0.0.1:2323-:23 \
  -device e1000,netdev=net0
```

Then request <http://127.0.0.1:8080/> and connect a telnet client to `127.0.0.1:2323` from the host. The implemented QEMU milestone has been checked for PCI/DMA setup, ARP and IPv4 delivery, TCP handshake and data transfer, repeated static-file responses, `404` handling, concurrent HTTP/telnet sessions, remote shell commands, telnet reconnects, and a UDP DNS query/response exchange. SDK, webserver, telnetd, and path tests cover the ABI and parsing helpers; hardware validation remains QEMU-only.

The following remain validation or implementation work:

- Additional UDP malformed-datagram, queue-overflow, truncation, and TCP loss/reordering cases.
- IPv4 fragmentation/reassembly and more general TCP flow/congestion control.
- Physical NIC validation and broader boot, storage, keyboard, timer, module, and program-execution regression coverage.

Do not claim physical-hardware support until the selected NIC has been tested on that hardware.

## Explicit non-goals for the current milestone

- IPv6, VLANs, jumbo frames, wireless, NAT, and general-purpose routing.
- Checksum offload, advanced TCP options, and production-grade congestion control.
- DHCP configuration and the SDK DNS client are implemented; physical-hardware DNS validation remains separate from QEMU testing.
- Multiple simultaneous NICs, hot-unloading a NIC with active DMA/IRQ users, or general blocking socket semantics.
