# msh MCP wrapper plan

## Status and scope

This is a proposed design, not an implemented feature. It describes an MCP-only mode for `msh` that can execute shell commands, send keyboard input to applications started by the shell, and retrieve their output.

The modes are mutually exclusive:

- **Interactive mode** is the existing `msh` behavior: a user types at the shell and in foreground applications.
- **MCP mode** is a wrapper around a normal `msh` child process. An MCP client controls that shell instead of a user. A user and an MCP client are not expected to share the same shell session.

The wrapper should be launched explicitly, for example as `msh --mcp` or `msh --mcp <port>`. Ordinary `msh` startup must not silently open a command-execution port. The proposed default guest TCP port is **3000**; the port is configurable and must be validated before the listener is opened.

## Goals

- Provide MCP `initialize`, `tools/list`, and `tools/call` operations.
- Execute shell commands through the same command dispatcher used by interactive `msh`.
- Send scancodes to the foreground application when a command has started one.
- Capture shell and foreground-application output, including output produced while the MCP client is polling.
- Keep the implementation allocation-free and bounded for the current `no_std` user programs and kernel.
- Preserve normal interactive shell and desktop behavior when MCP mode is not selected.

## Non-goals

- Simultaneous interactive and MCP control of one shell.
- Multiple simultaneous MCP clients.
- General-purpose remote administration or unauthenticated exposure on a public network.
- Mouse control, graphical screen capture, and arbitrary process inspection in the first milestone.
- A claim of physical-NIC support without hardware testing.

## Recommended architecture

Use a small MCP wrapper mode in the `msh` executable. In this mode the wrapper process:

1. Creates a terminal owned by the wrapper.
2. Starts a normal `/bin/msh` child with that terminal ID.
3. Opens the configured TCP listener.
4. Accepts one MCP client and bridges MCP requests to terminal input and output.
5. Closes the listener, terminal, and child processes during shutdown.

The normal numeric-terminal-argument path remains the interactive child path. This makes the wrapper reuse existing shell parsing and process launching rather than maintaining a second shell implementation.

```mermaid
flowchart LR
    Client[MCP client] -->|HTTP JSON-RPC| Wrapper[msh --mcp wrapper]
    Wrapper -->|terminal scancodes| Shell[normal msh child]
    Shell -->|spawn and wait| App[foreground application]
    App -->|terminal input and output| Kernel[kernel terminal routing]
    Kernel -->|captured output| Wrapper
    Wrapper -->|JSON-RPC responses| Client
```

### Why a wrapper is preferable

The existing desktop creates terminals, sends keyboard scancodes, and drains terminal output. A wrapper can own a terminal and launch the existing shell without changing the normal desktop session model. It also gives the MCP server a single owner for input injection and output draining.

A server embedded directly in the interactive `msh` loop would be simpler only if all shell and child-process waits were made nonblocking. That would require a much broader shell refactor. The wrapper approach keeps the first milestone smaller, but it still requires the terminal routing work described below.

## Transport and configuration

Use **MCP Streamable HTTP** on the configured TCP port, with JSON-RPC messages sent to `/mcp`. This is preferable to inventing a raw TCP protocol when the goal is compatibility with MCP clients. The first milestone needs HTTP POST requests with JSON responses; SSE and resumability can be added later if a client requires them.

The launch contract is:

```text
msh                         existing interactive mode
msh --mcp                   MCP-only mode on guest port 3000
msh --mcp <port>            MCP-only mode on the requested guest port
```

The port must be an integer from 1 through 65535. Invalid arguments, a port conflict, or an unavailable terminal/process slot must produce a diagnostic and exit without leaving a listener behind.

The initial deployment should use a QEMU host forward bound to loopback, for example:

```sh
qemu-system-x86_64 -hda mantoshdd.img \
  -netdev user,id=net0,hostfwd=tcp:127.0.0.1:13000-:3000 \
  -device e1000,netdev=net0
```

The current TCP bind syscall accepts only a port and does not restrict the local address. Before exposing the service beyond the controlled QEMU loopback-forward setup, the kernel must either support a loopback bind address or the wrapper must require authentication. This is a security gate, not an optional hardening detail, because MCP tools can execute commands and inject keyboard input.

## MCP tool contract

| Tool | Input | Behavior |
| --- | --- | --- |
| `shell_command` | `command` string | Submit one command to the normal `msh` dispatcher and return its output/status when completion is observable. |
| `send_key` | `scancode` integer, optional `shift` boolean | Queue one scancode for the foreground shell or application. |
| `read_output` | optional `max_bytes` and `clear` | Return captured output, a sequence/cursor value, and a truncation flag. |

Additional details:

- `shell_command` accepts one command at a time. A second command is rejected while the first is still running rather than being interleaved with it.
- Command submission uses the existing shell input path. The wrapper must encode text and Enter using the active keyboard layout, or use a small explicit terminal-command API if scancode encoding would be error-prone.
- `send_key` accepts one byte scancode, not an arbitrary string. It is intended for editors and foreground programs, including special keys and modifier transitions.
- `read_output` drains a bounded kernel terminal buffer into the wrapper's capture buffer. Output is returned as UTF-8 text where possible, with invalid bytes represented explicitly or reported as a truncation/encoding error.
- Every output response includes a monotonically increasing sequence number and `truncated` flag. A full buffer must drop old data or reject new data according to a documented policy; it must not silently overwrite an unread response.
- Tool failures use MCP tool results or JSON-RPC errors as appropriate; they must not crash the wrapper or kernel.

The server advertises only these tools. It does not expose raw filesystem, process-kill, or arbitrary syscall operations.

## Terminal and process changes required

The current terminal API is shell-centric: `msh` binds a terminal, reads scancodes, and writes output, while the desktop owns terminal creation and draining. That is insufficient for a wrapper controlling a foreground child process. The plan therefore includes these changes:

1. **Terminal ownership and exclusivity.** The wrapper creates and owns the terminal. The desktop's existing owner checks must continue to prevent it from draining or injecting into that terminal. MCP mode must not also attach a desktop window to the same terminal.
2. **Process terminal association.** When `msh` binds a terminal, associate that terminal with the shell process. New child processes inherit the association. Clear it when a process exits or is reaped.
3. **Foreground input routing.** Track the foreground process for the shell session. `SYS_READ_CHAR` for an associated foreground child must read the terminal input queue instead of the physical keyboard. The shell at its prompt continues to use `terminal_read`.
4. **Output routing.** Route output syscalls from associated shell children to the terminal capture queue. Audit `write_char`, `write_bytes`, `write_unicode`, and any direct console paths so output is captured once and not duplicated.
5. **Lifecycle cleanup.** On shell exit, client disconnect, wrapper shutdown, or process failure, clear foreground/terminal associations and close or reap owned processes as appropriate.
6. **Resource limits.** MantOS currently supports eight processes. Account for the wrapper, shell child, foreground application, desktop, and existing network daemons. Fail cleanly when no slot is available; do not panic or silently leak a process.

These changes must preserve the existing owner checks for `terminal_send`, `terminal_read`, `terminal_write`, and `terminal_recv`. The wrapper, not an untrusted MCP message, remains the only process allowed to inject into its owned terminal.

## MCP server event loop

The wrapper must not block in `accept`, `recv`, `send`, or a foreground `wait` while other work is pending. Use the existing nonblocking socket operations and scheduler yield:

1. Poll the listener and accept at most one client.
2. Read TCP bytes incrementally and parse complete HTTP/JSON messages with fixed-size buffers.
3. Drain terminal output and append it to the capture ring buffer.
4. Process one tool request at a time, yielding while a command or application runs.
5. Poll socket writes until the response is queued or the client disconnects.
6. On disconnect or `exit`, close the client and listener and clean up the shell session.

Set explicit limits for request size, HTTP headers, JSON nesting, output capture, and tool execution time. A malicious or malformed request must result in a bounded error response, not an unbounded allocation or infinite loop.

## Implementation phases

### Phase 0: Freeze the contract

- Confirm the default port, HTTP `/mcp` transport, tool schemas, and exclusive-mode launch syntax.
- Document the loopback/authentication requirement and the process-slot budget.
- Add host-side tests for port parsing and the proposed message/tool data structures.

**Exit criterion:** the transport, security boundary, and resource limits are agreed before socket code is written.

### Phase 1: Terminal session routing

- Add terminal association and foreground-process tracking to the kernel.
- Route associated child input and output through the terminal queues.
- Preserve desktop ownership and normal physical-keyboard behavior for unassociated processes.
- Add kernel tests for association inheritance, foreground routing, output capture, and cleanup.

**Exit criterion:** a wrapper-owned terminal can carry input and output for both `msh` and a foreground child without desktop interference.

### Phase 2: Wrapper and MCP transport

- Add `msh --mcp [port]` argument handling and wrapper startup/cleanup.
- Add the SDK wrappers needed for terminal ownership and any new terminal operations.
- Implement bounded HTTP/JSON-RPC parsing, `initialize`, `tools/list`, `tools/call`, and error responses.
- Integrate the new sources with the existing Makefile and disk-image targets.

**Exit criterion:** an MCP client can initialize a session and list tools on the configured port, and invalid configuration fails cleanly.

### Phase 3: Shell, keyboard, and output tools

- Implement `shell_command`, `send_key`, and `read_output` using the terminal bridge.
- Add bounded capture, sequence numbers, truncation reporting, command serialization, and disconnect handling.
- Handle foreground application startup and process-slot exhaustion without blocking the server forever.

**Exit criterion:** a client can run a shell command, start an application, send keys, and retrieve output from that application.

### Phase 4: Regression and QEMU validation

- Run host-side Rust tests for `msh`, the SDK, and the kernel where supported.
- Build the kernel and shell/wrapper images with the normal WSL toolchain.
- Test with an MCP HTTP client through a loopback QEMU forward.
- Test normal interactive `msh`, desktop terminal windows, malformed requests, disconnect/reconnect, port conflicts, and process exhaustion.
- Update the shell and networking guides with the implemented behavior and any remaining limitations.

**Exit criterion:** the focused tests and QEMU scenario pass, and normal interactive behavior remains intact. Any unrun runtime check is reported explicitly.

## Test matrix

| Area | Required cases |
| --- | --- |
| Configuration | Default port, explicit port, zero, negative, over-65535, non-numeric, missing argument, and port conflict |
| HTTP/JSON | Fragmented reads, multiple messages, malformed JSON, oversized headers, unknown methods, and invalid tool arguments |
| MCP lifecycle | Initialize, initialized notification, list tools, call tools, ping, disconnect, and reconnect |
| Shell commands | `pwd`, `ls`, `cat`, `cd`, invalid command, empty command, and a second command while busy |
| Keyboard | Printable text, Enter, Backspace, modifier press/release, editor keys, and foreground-application input |
| Output | Shell output, child output, UTF-8 boundaries, buffer full, truncation, and output arriving between polls |
| Lifecycle | Shell exit, client disconnect, wrapper shutdown, child exit, and process-slot exhaustion |
| Regression | Existing interactive shell commands and desktop terminal input/output |

## Documentation and delivery

Keep this plan linked from the [MantOS Shell guide](programs/msh.md). After implementation, update that guide with the actual launch syntax, port, transport, tools, security limitations, and validation results. Do not overwrite the existing 64-bit kernel plan or unrelated documentation changes.

Implementation should occur on a separate feature branch. Commit and push only after reviewing the diff and recording which runtime checks were actually run.
