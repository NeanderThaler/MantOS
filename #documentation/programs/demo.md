# Memory Lab demo

`demo` is a standalone visual benchmark for MantOS’s dynamic memory and process scheduler. It uses original procedural graphics: an animated plasma/star field and live panels for three worker processes and system memory usage.

## Run

Build and install it with `make demo_image`, then use `spawn /bin/demo` from the kernel shell (or `run /bin/demo` to wait for it). Close the desktop first because MantOS currently grants framebuffer access to one process at a time. The demo acquires that access itself and releases it when the process exits.

The controller starts three instances of `/bin/demo` with the `worker` argument. Each worker repeatedly:

1. maps two anonymous buffers,
2. fills them with deterministic patterns,
3. yields so the scheduler can preempt it,
4. verifies both buffers after scheduling,
5. frees one buffer, maps a replacement, and frees the remaining buffers.

The controller displays per-process memory and CPU samples, a system-memory graph, and visual effects. **Space** cycles the effect, number keys **1–3** select it directly, and **Escape** stops the workers and exits.

For a non-visual worker test, run:

```text
/bin/demo worker 1 100 262144
```

The arguments are seed, cycle count (`0` means unlimited), and bytes per mapping. A worker exits with status `0` after a successful run or a nonzero status on allocation, verification, or unmap failure. The kernel does not impose a fixed allocation-size ceiling; physical RAM, the canonical user address space, and integer overflow checks determine whether a request succeeds.

See [Syscalls](../syscalls.md) for the `SYS_MEMORY_MAP`/`SYS_MEMORY_UNMAP` contract and [Processes](../process.md) for the process-memory model.
