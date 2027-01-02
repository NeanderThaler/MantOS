# Network module

**Decision of 2026-12-24:** the network stays in the kernel for now, because it is faster
there and needs less memory. The branch `agent/netmod` keeps this module complete and
working. To take it up again, merge the present state into it and run
`tools/qemu_regression.py` with `--module-network` and `kernel/arm/check_system.py` with
`--network-module`.

The adapter driver stays in the kernel. The `netstack` user module owns the shared
TCP/IP stack; the kernel fallback uses the same `mantos-core` sources.

## Data path

- Nine shared pages contain two rings with eight frames each, listener records, dead-PID
  records, the MAC and clock initialization data.
- The kernel adapter receives frames into `to_module`; the module returns frames in
  `to_kernel`. Transmission is peek/confirm so a full adapter queue does not drop a frame.
- Existing socket, DNS, ping and connect syscalls keep their numbers. The kernel forwards
  them to `netstack`; blocking programs wait on their ordinary events, with a bounded
  forwarded-message wait. Syscall 96 (`SYS_NET_MODULE_RING`) attaches the ring; with
  handle 0 it exchanges waiting frames at once instead of at the next tick.
- The module waits with `wait_event_kind` for `EVENT_FRAMES` and messages. Programs are
  not woken by each frame, only by news of the stack. It does not spin or wait
  forever; module readiness and heartbeat use the module-manager service protocol.

- The module tells in the ring which of its listeners have a connection waiting. The
  kernel answers every other `accept` itself, without a message.
- Frames which find the ring full wait in the kernel. The thread of the adapter and the
  call of the module both move them, with the interrupts off for each frame.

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
modes, including forced module recovery with open connections, and so do the scenarios
of the emulated Pi. Both modes also ran on the real Pi.

## Speed

Measured on 2026-12-24 with the same sources, once with each network. On the real Pi:

| | Kernel | Module |
| --- | --- | --- |
| 1 MiB to the Pi | 3,047 to 4,057 KB/s | 1,352 to 1,551 KB/s |
| 1 MiB from the Pi | 3,546 to 4,383 KB/s | 1,487 to 1,639 KB/s |
| Small web page after connecting | 1.5 ms | 3.8 ms |
| Memory in use | 2.1 MB | 3.0 MB |

On the emulated PC (`tools/net_measure.py`), 1 MiB from the disk takes 0.9 s with the
kernel and 1.2 s with the module, 1 MiB from `/tmp` 0.13 s and 0.38 s, and 1 MiB to the
PC 0.09 s and 0.2 s.

Each piece of 2 KiB that a program sends or receives costs the module one message and its
answer. That is most of the difference. Data in shared memory between the programs and
the module would be the next step.
