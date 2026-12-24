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

The kernel network is the default and passes the PC regression. The experimental module
path is not yet validated: the module-enabled PC regression still fails `messages test`
with a 16 KiB memory-accounting difference, and the forced-crash recovery check has not
passed. The three-round kernel-versus-module measurements (1 MiB up/down, web, UDP/DNS,
CPU, PC and emulated Pi) are not complete, so no performance comparison is claimed yet.
The next improvement is to fix request/shared-page ownership and memory accounting before
running those measurements.
