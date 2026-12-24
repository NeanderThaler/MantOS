# Network module

The adapter driver stays in the kernel. The `netstack` user module owns the shared
TCP/IP stack; the kernel fallback uses the same `mantos-core` sources.

## Data path

- A single shared page contains two bounded frame rings, listener records, dead-PID
  records, the MAC and clock initialization data. It fits in one page.
- The kernel adapter receives frames into `to_module`; the module returns frames in
  `to_kernel`. Transmission is peek/confirm so a full adapter queue does not drop a frame.
- Existing socket, DNS, ping and connect syscalls keep their numbers. The kernel forwards
  them to `netstack`; blocking programs wait on their ordinary events, with a bounded
  forwarded-message wait. Syscall 96 attaches the ring (`SYS_NET_MODULE_RING`).
- The module waits with `wait_event_kind` for network events. It does not spin or wait
  forever; module readiness and heartbeat use the module-manager service protocol.

## Ownership and recovery

- The kernel adapter owns the MAC. The module reads `/MantOS/conf/network.yml` and owns
  the active DHCP lease and protocol state. The tablet retains its kernel network path.
- On module loss the kernel marks old connections lost, queues bounded TCP resets for
  tracked connections, and restores listening descriptors. Programs receive errors;
  they never wait forever for a dead module. Listeners can be reopened by their servers.
- `modules.yml` selects `netstack` only when the module is explicitly enabled; current and
  fallback images are installed separately. A failed module launches its fallback
  automatically. The default PC, Pi and tablet configurations use the kernel stack.
  On the PC, `tools/qemu_regression.py --module-network` opts in; on the Pi, build with
  `--network-module`.

## Validation status

The kernel network remains the default. `tools/qemu_regression.py` passes in both
kernel and module modes, including forced module recovery with open connections.
The emulated Pi scenario `status shows programs and the network` also passes with
`--network-module`; these are emulator results, not physical-Pi evidence.

The following are wall-clock measurements from three QEMU rounds per mode, in the
order round 1, round 2, round 3. They are emulator values, not hardware benchmarks.
The ping column is the host time for 200 pings through telnet.

| Network path | 1 MiB down (s) | 1 MiB up (s) | Small web page (s) | 200 pings (s) |
| --- | --- | --- | --- | --- |
| Kernel | 1.153, 1.051, 1.030 | 0.091, 0.101, 0.091 | 0.010, 0.010, 0.010 | 202.636, 202.666, 202.666 |
| Module | 10.736, 10.699, 10.709 | 7.359, 7.359, 7.389 | 0.070, 0.080, 0.070 | 206.746, 207.736, 207.766 |

The module works in these checks, but the file-transfer and web timings are substantially
slower. Keep the network in the kernel unless a later optimization justifies the module.
