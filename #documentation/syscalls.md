# Syscalls

Programs call the kernel through **`int 0x80`** on the PC and **`svc #0`** on the Raspberry Pi. The calls below have the same numbers on both; these are MantOS numbers, not Linux ones. The numbers and most calls are [shared](../kernel/shared/src/syscall.rs): processes, the console, files, terminals and the network.

- **PC:** all calls work except the battery call 100 of the tablet, which returns `-1`, and the wireless calls 84–87 unless the kernel was [built with the firmware of the USB stick](qca9377-firmware.md). Audio call 136 provides the shared stream core, but there is no PC playback driver yet; valid operations return `AudioError::DeviceUnavailable` (`-6`) until a PC backend is registered. The [dispatcher](../kernel/x64/src/arch/x86_64/syscall.rs) answers those that need a PC driver.
- **Raspberry Pi:** the wireless calls 84–87 and the battery call 100 of the tablet return `-1`. The display has no mouse cursor, palette images or screen modes, so calls 42, 56 and 57 return `0`. Audio call 136 provides the shared stream core, but there is no Pi playback driver yet; valid operations return `AudioError::DeviceUnavailable` (`-6`) until a Pi backend is registered. Calls 2 and 21 read the [queues of the USB keyboard and mouse](drivers.md), filled by the normal system image's shared USB thread. Without a terminal, call 2 returns keys only to the process that owns the display, matching the PC console rule; terminal-owned programs continue to use their terminal input. Files outside `/tmp` are part of the kernel image, so call 13 fails there; `/tmp` is writable memory and disappears at restart. The [drivers](../kernel/arm/rust/src/process.rs) of the Pi run in QEMU and [on the board](../kernel/arm/rust/README.md#mantos-with-the-status-display).

## Calling convention and table notation

Numbers and meaning are the same on both targets; only the registers differ.

| Item | x86-64 | ARMv6 |
| --- | --- | --- |
| Trap | `int 0x80` | `svc #0` |
| Call number | `RAX`, 64-bit | `R7`, 32-bit |
| Arguments 1–3 | `RDI`, `RSI`, `RDX`, 64-bit each | `R0`, `R1`, `R2`, 32-bit each |
| Result | `RAX`, 64-bit | `R0`, 32-bit |
| Pointer and word width | 64 bits | 32 bits |
| Negative result | Interpret `RAX` as signed 64-bit | Interpret `R0` as signed 32-bit |

An unknown number returns `-1`. Fixed-width inputs occupy the low bits of their register slot; callers must zero-extend unsigned values and sign-extend signed values where required by the current wrapper. The tables use these types:

- `ptr` is a process pointer of the target word width. `in ptr` is readable input and `out ptr` is writable output; neither is a kernel address.
- `word` is an unsigned target-word value (`u64` on x86-64, `u32` on ARMv6). `sword` is a signed target-word result. Byte counts, capacities, and lengths are in bytes unless stated otherwise.
- `u8`, `u16`, `u32`, and `i32` have fixed widths on both targets. A result described as `sword` can be negative even when its successful value is an ID, scalar, length, or status.

For example, this x86-64 assembly writes a UTF-8 string to the console. The length excludes any terminator.

```asm
mov eax, 22                 ; SYS_WRITE_BYTES
lea rdi, [rel message]
mov esi, message_len
int 0x80                    ; RAX = bytes written or -1

section .rodata
message: db "Hello, MantOS!", 10
message_len equ $ - message
```

Rust programs can use `mantos_sdk::write_str("Hello, MantOS!\n")` instead. The [SDK wrappers](../programs/sdk/src/lib.rs) handle register placement and convert some raw results to booleans or options. See the [SDK guide](programs/sdk.md) for startup and linking.

**Reading the contract:** every row gives its input types and result convention. Zero can mean success, no data, or failure depending on the call. Check negative results first where `sword` is specified. Output pointers must be writable for the bytes copied; filesystem list/read additionally validate their entire fixed output ranges. Zero-length input/output operations may skip pointer validation.

## Waiting for work

A program that polls for input should not call `SYS_YIELD` in a loop, because that keeps the CPU busy. Use `SYS_WAIT_EVENT` instead:

1. Look for all work: keys, mouse events, terminal output, sockets.
2. If there was none, call `SYS_WAIT_EVENT`.
3. Start again.

Events are keys, mouse movement, terminal input, output and size changes, received network packets, broken connections, and the start or end of a process. `SYS_WAIT_EVENT` (53) waits for every kind and wakes every waiting program. `SYS_WAIT_EVENT_KIND` (94) takes an event mask and wakes only programs interested in one of those kinds. The bits are 1 for keys and terminals, 2 for network, 4 for process start or end, 8 for messages, and 16 for other events. A mask of zero waits only for the deadline. The kernel remembers events of each kind that arrive between steps 1 and 2, and then step 2 returns at once. Repeat step 1 until it finds nothing, because several events are remembered as one. Pass a limit if the program also has timeouts.

## Console and keyboard

The console of a process is either the VGA text screen with the keyboard, or a [terminal](#terminals). A process inherits its console from the process that starts it, so a program started from a desktop shell reads and writes in that shell's window. Only the VGA console also writes to the serial port.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 1 | `SYS_WRITE_CHAR` | `byte: u8` | Writes to the console; returns the zero-extended byte. |
| 2 | `SYS_READ_CHAR` | — | Zero-extended raw scancode, or `0` if none is waiting. Without a terminal, also `0` while the desktop runs; on the Pi the display owner receives keys (or all processes when no owner exists). |
| 6 | `SYS_TRANSLATE` | `scancode: u8`, `shift: word` | Unicode scalar, or `0` if unmapped; nonzero `shift` means pressed. Codes `0x60` to `0x67` are not real keys: the driver sends them for [AltGr](drivers.md#keyboard-layouts), and the desktop [pastes](programs/desktop.md#copying-and-pasting) with them. |
| 7 | `SYS_LAYOUT_RELOAD` | — | Reloads `/MantOS/conf/keyboard.yml`; returns layout ID or `-1`. |
| 8 | `SYS_WRITE_UNICODE` | `scalar: u32` | Writes to the console; returns scalar or `-1` for invalid Unicode. |
| 9 | `SYS_CLEAR_SCREEN` | — | Clears the console and moves its cursor to the top left; returns `0`. |
| 10 | `SYS_SET_CURSOR` | `row: word`, `column: word` | Moves the cursor, counting from zero; returns `0`, or `-1` outside the console. |
| 11 | `SYS_WRITE_VGA` | `in: ptr`, `length: word` | Writes UTF-8 to the console but never to serial; returns byte count or `-1`. |
| 22 | `SYS_WRITE_BYTES` | `in: ptr`, `length: word` | Writes UTF-8 to the console; returns byte count or `-1`. |
| 52 | `SYS_CONSOLE_SIZE` | — | Visible size as `columns << 16 \| rows`; 80×25 for VGA. |
| 78 | `SYS_LOG_READ` | `cursor: in/out ptr`, `out: ptr`, `capacity: word` | Copies formatted kernel log text and advances the cursor; returns its byte count or `-2` for a bad buffer. |

Call 78 uses a 16-byte `LogCursor` with `position: u64`, `lost: u32`, and
`reserved: u32` (alignment 8). The position counts stored bytes. The kernel
returns a plain copy from that position, clamps it to the retained ring if
necessary, sets `lost` when text was overwritten, and updates the position to
the next unread byte. A new cursor starts at zero. Timestamps such as
`[   12.34] ` are stored at each line beginning when the line is written. At
most 4,096 bytes are returned per call; the SDK wrapper is `read_log`.

Calls 11 and 22 accept at most 4,096 bytes per call. A zero length returns zero. Writing to a terminal waits while it is full, so no output is lost; writes return `-1` once the terminal is closed. For keyboard input, read a scancode first, track modifier state, then translate printable keys. See the [shell guide](programs/msh.md).

## Filesystem

The [filesystem handlers](../kernel/shared/src/file_calls.rs) take a pointer to a NUL-terminated UTF-8 path. A filesystem path is at most 512 bytes before its terminator. **Calls 3 and 4 have no capacity argument.** The kernel checks the entire fixed output range even for short results.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 3 | `SYS_FS_LIST` | `path: ptr`, `out: ptr` | Bytes written into a fixed 4,096-byte output range. Entries end in newline; directories have trailing `/`. |
| 4 | `SYS_FS_READ` | `path: ptr`, `out: ptr` | File bytes written into a fixed 65,536-byte output range. Use returned length, not NUL termination. |
| 5 | `SYS_FS_IS_DIR` | `path: ptr` | `1` for directory, otherwise `0`. |
| 12 | `SYS_FS_EXISTS` | `path: ptr` | `1` for existing file, otherwise `0`. |
| 13 | `SYS_FS_WRITE` | `path: ptr`, `in: ptr`, `length: word` | `0` on successful write, not byte count. |
| 66 | `SYS_FS_DELETE` | `path: ptr` | `1` if a file or empty directory was deleted, `0` if it could not be deleted. Nonempty directories and read-only files are not deleted. |
| 55 | `SYS_FS_READ_RANGE` | `path: ptr`, `range: ptr`, `out: ptr` | Reads the part described by a 16-byte `FileRange`; returns the byte count, `0` past the end. |
| 108 | `SYS_FILE_OPEN` | `path: ptr`, `flags: word` | Returns a program-owned handle, or a negative error. Flags: read 1, write 2, create 4, exclusive 8, truncate 16, append 32. |
| 109 | `SYS_FILE_READ` | `handle: word`, `out: ptr`, `request: in ptr` | Reads at `request.position` for at most `request.length` bytes and advances the handle. At most 65,536 bytes. |
| 120 | `SYS_FILE_WRITE` | `handle: word`, `in: ptr`, `request: in ptr` | Writes `request.length` bytes at `request.position`; extends with zeroes and advances the handle. At most 65,536 bytes. |
| 121 | `SYS_FILE_SEEK` | `handle: word`, `request: in/out ptr` | `request.length` says from where: 0 start, 1 current position, 2 end. `request.position` is the distance, signed, and gets the new position. Returns `0`. |
| 122 | `SYS_FILE_CLOSE` | `handle: word` | Closes an owned handle; returns `0` or `-1`. |
| 123 | `SYS_FILE_STATUS` | `path: ptr`, `out: ptr` | Writes a 24-byte `FileStatus` with `size: u64`, `kind: u64` (1 file, 2 directory), and `time: u64`; returns `0`. |
| 124 | `SYS_FOLDER_READ` | `path: ptr`, `request: in/out ptr`, `out: ptr` | Reads a page of directory entries using a 24-byte request record; returns `0` or a negative error. |

A whole-file write by name (call 13) replaces the contents without invalidating an open handle: subsequent operations see the new content, and positions beyond its new end return zero bytes. Delete and rename still invalidate handles, including handles below a renamed or deleted parent folder.

Calls 108–122 use a 16-byte `FileRequest` with two `u64` fields, `position` and `length`, in program memory so ARMv6 can pass positions through three 32-bit registers. Call 123 uses the 24-byte `FileStatus` described above. A handle belongs only to its opening program and is closed when that program exits, including a kill or fault. It cannot be inherited or closed by another program. Two programs may open the same file; each filesystem operation completes before the next one. After delete or rename, the handle returns an error and never follows the name to another entry. At most 64 opened files per program; exceeding the limit returns `-2`. Invalid handles, access, positions, and buffers return `-1`; missing or changed entries return `-4`; filesystem failures return `-3`.

Call 124 uses `cursor: u64`, `capacity: u64`, and `returned: u64` in program memory. Start with cursor zero and the output capacity; the kernel updates the cursor and the number of entries returned. Each entry is `size: u64`, `time: u64`, `kind: u32`, `name_length: u32`, then UTF-8 name bytes and zero padding to an 8-byte boundary. Times are seconds since 1970-01-01 UTC, with zero for unknown. FAT timestamps are local clock fields without a zone and are treated as UTC; they are rounded down to two seconds. Call again until `returned` is zero. A folder may change between calls, so entries can be missed or repeated. Invalid cursors and buffers fail; a capacity too small for one entry returns `-4` without advancing. No folder remains open in the kernel.

Use call 55 for files that may be larger than 64 KiB. It reads at most 65,536 bytes at once, and fewer only at the end of the file.

`/tmp` is a flat, writable, case-insensitive memory filesystem on both machines. Names keep their spelling, contain at most 255 UTF-16 code units and 511 UTF-8 bytes, and follow the same FAT name rules as disk files. Its contents and metadata use order-0 pages, are limited to one quarter of total machine memory, and are lost at a restart. Nothing in `/tmp` is written to the SD card or FAT disk. On the PC, `/tmp` also works when no disk is mounted; other paths still need the disk. Programs can be loaded from `/tmp`, and call 66 deletes files. Calls 64 and 65 are intentionally undocumented and reserved.

Check for negative results first: `-1` invalid path, `-2` invalid buffer, `-3` filesystem operation failed, `-4` directory output failed, `-5` filesystem not mounted.

## Processes and arguments

The [process handlers](../kernel/shared/src/syscall.rs) copy paths and argument strings from user memory. Supply NUL-terminated UTF-8 strings. The current copy loop checks the first 511 bytes for the terminator, so a string can contain at most 510 bytes before it.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 0 | `SYS_EXIT` | `status: i32` (low 32 bits) | Ends process with signed 32-bit status; does not return. |
| 14 | `SYS_RUN` | `path: ptr` | Starts executable; returns PID or negative error. |
| 15 | `SYS_WAIT` | `pid: u32` | Blocks until exit; returns signed 32-bit exit status, `-4` not found, or `-5` busy. A negative status looks like an error; call 126 separates them. |
| 126 | `SYS_WAIT_STATUS` | `id: word`, `out: ptr` | Blocks until exit; writes `{ reason: u32, status: i32 }` and returns `0`, or a negative error if there is no such child. `reason` is 1 for an end by itself, 2 for a kill, 3 for a fault, or 4 for Ctrl+C. |
| 127 | `SYS_THREAD_START` | `start: in ptr` | Starts a thread in this program. `start` contains `entry`, `stack_top`, `argument`, and `thread_pointer` as target words. Returns its thread number or a negative error. |
| 128 | `SYS_THREAD_EXIT` | `address: word` | Ends only the calling thread. After it is no longer scheduled, a nonzero address receives a 32-bit zero and wakes its futex waiters; the last thread ends the program with status 0. |
| 129 | `SYS_FUTEX_WAIT` | `address: ptr`, `expected: u32`, `ticks: u32` | Sleeps if the 32-bit value still equals `expected`. Returns 0 when woken, 1 for a different value, 2 for timeout, or a negative error. Zero ticks means no limit. |
| 130 | `SYS_FUTEX_WAKE` | `address: ptr`, `count: u32` | Wakes at most `count` waiters of this program and address and returns their number. |
| 131 | `SYS_THREAD_NUMBER` | — | Returns the calling thread number; the first thread returns the PID. |
| 141 | `SYS_THREAD_START_GROW` | `start: in ptr` | Starts a thread with a demand-grown stack. `start` contains `entry`, `stack_top`, `argument`, `thread_pointer`, and `stack_bytes` as target words. The low 12 bits of `stack_bytes` are version `1`; the remaining bits contain the page-aligned usable stack size. The caller maps metadata, a closed guard page, and the first stack page before the call. Returns its thread number or a negative error. |
| 16 | `SYS_YIELD` | — | Gives scheduler a chance to run another task; returns `0` on resumption. |
| 17 | `SYS_GETPID` | — | Current PID as an unsigned small integer. |
| 53 | `SYS_WAIT_EVENT` | `ticks: u32` | Sleeps until an event of any kind, at most `ticks` hundredths of a second; returns `1` after an event or `0` when the time ran out. |
| 94 | `SYS_WAIT_EVENT_KIND` | `ticks: u32`, `mask: u32` | Sleeps until an event in `mask` or for the deadline; returns `1` after an event or `0` when the time ran out. Bits are described under [Waiting for work](#waiting-for-work). |
| 95 | `SYS_KERNEL_INSTALL` | `path: ptr` | PC: copies a PC kernel image from `path` to `next`, writes its size and SHA-256, and stages one trial; returns `0`. Galaxy Tab S: validates a tablet image, writes it and its metadata to the prepared fixed-size files on the microSD card, reads the trial back, and marks it for one trial start at the next boot from recovery; returns `0`. Raspberry Pi: returns `-1`. PC errors: `-1` for an invalid path, a reserved `next` path, or an invalid PC image (size or `MNTOSEND` end-mark checks); `-3` for a write, state, or flush error; `-4` for a filesystem or read error; `-5` while another update waits; `-6` for a RAM disk. Tablet errors: `-5` while the tablet is running a card trial; `-1` for an invalid path, unreadable or oversized file, or invalid tablet image; `-3` for a card write/readback error; `-7` when no card or prepared kernel files are available. |
| 96 | `SYS_KERNEL_RELOAD` | `path: ptr`, `digest: ptr` | PC and Galaxy Tab S: on success, ends MantOS and starts the target machine's kernel image at `path` without a reset; does not return to the caller. `digest` is `0` or points to a 32-byte SHA-256. On both, `-1` means an invalid path or digest buffer, or a file read failure; PC also uses `-1` for allocation failure or a pending installed update, and the tablet for a file too large for its stage. `-2` means a digest mismatch. `-3` means an invalid target image: PC size, `MNTOSEND`, or end-offset checks fail, or the tablet boot/zImage checks fail. Raspberry Pi: returns `-1` for every call. |
| 97 | `SYS_KERNEL_ROLLBACK` | — | Galaxy Tab S: verify and select the previous card kernel for the next recovery boot. Returns `0` on success, `-1` on unsupported targets, `-2` if no previous kernel is recorded, `-3` if validation or card I/O failed, or `-7` if the prepared kernel files are unavailable. Does not restart. |
| 98 | `SYS_KERNEL_VERSION` | `out: ptr` | Galaxy Tab S: write the running image's build ID as four little-endian bytes. Returns `0` on success or `-1` for an invalid buffer or on unsupported targets. |
| 136 | `SYS_AUDIO` | `request: in ptr` | Versioned audio operation. The 72-byte `AudioRequest` contains `version`, `operation`, `handle`, `format`, `buffer`, `frames`, `volume`, `state`, and `reserved`, all `u64`. Returns `0`, a frame count, or a negative `AudioError`. The shared core validates requests, manages process-owned streams, and buffers PCM. Without a target playback driver, valid operations return `DeviceUnavailable` (`-6`) and do not open a stream. |
| 23 | `SYS_PS` | `out: ptr`, `capacity: word` | Kept for older programs: fills the legacy 16-entry `ProcessSnapshot`; returns `1` success or `0` failure. Capacity must be at least 552 bytes. |
| 24 | `SYS_KILL` | `pid: u32` | `0` success, `-4` missing/exited PID, or `-5` busy target such as caller. |
| 80 | `SYS_INTERRUPTED` | — | Registers Ctrl+C handling on the first call. Returns `1` and clears the mark when Ctrl+C was pressed since the last call, otherwise `0`. The first unanswered Ctrl+C wakes the program; a second one ends it with status 130. |
| 79 | `SYS_RESTART` | — | Ends MantOS and resets the machine; does not return. The PC flushes the disk and resets through the keyboard controller, with a triple fault as fallback. The Pi stops watchdog refreshes so its existing watchdog resets the board. |
| 81 | `SYS_MODULE_STATUS` | `operation: word`, `name: in ptr` | `0=alive`, `1=ready`, `2=register`; called by the module process. Returns `0` or a negative service error. |
| 82 | `SYS_MODULE_CONTROL` | `operation: word`, `name: in ptr`, `path: in ptr` | `1=start`, `2=stop`, `3=replace`, `4=reload`; replace uses `path` as the program path. Reload accepts null, empty, or exactly `/MantOS/conf/modules.yml` as its path and ignores `name`; every other path returns `Error::InvalidArgument` before reading a file. Returns `0` or a negative error. |
| 83 | `SYS_MODULE_LIST` | `after: word`, `out: ptr`, `capacity: word` | Copies up to eight fixed-width `ModuleInfo` records after a configuration slot index; returns their count. |
| 32 | `SYS_RUN_WITH_ARGS` | `path: ptr`, `argv: ptr`, `count: word` | Like call 14. `argv` contains up to 128 little-endian pointers, 64-bit on x86-64 and 32-bit on ARMv6; total text is at most 64 KiB. |
| 33 | `SYS_ARGUMENT_COUNT` | — | Number of arguments supplied to this process. |
| 34 | `SYS_ARGUMENT` | `index: word`, `out: ptr`, `capacity: word` | Copies zero-based argument including NUL; returns length excluding NUL, `-2` invalid index/buffer, or `-4` absent. |
| 60 | `SYS_TICKS` | `out: ptr` | Copies timer ticks since startup as one `u64`; returns `0`, or `-2` for bad output. |
| 88 | `SYS_CLOCK` | `out: ptr` | Copies microseconds since kernel start as one `u64`; never goes backwards. Returns `0`, or `-2` for bad output. |
| 89 | `SYS_DATE` | `out: ptr` | Copies seconds since 1970-01-01 UTC as one `u64`; returns `0`, `-2` for bad output, or `-4` if the date is not known yet. |
| 61 | `SYS_SYSTEM_INFO` | `out: ptr` | Copies the five `u64` fields of `SystemInfo`; returns `0`, or `-2` for bad output. |
| 62 | `SYS_PROCESS_LIST` | `after: u32`, `out: ptr`, `capacity: word` | Copies up to `capacity` and at most 32 `ProcessInfo` entries with IDs greater than `after`, in ascending ID order; returns their number, `0` if none remain, or `-2` for bad output. |
| 63 | `SYS_DNS_SERVER` | — | Returns the IPv4 address of the configured DNS server as a number, or `0` if none is known. |
| 101 | `SYS_RUN_CONTEXT` | `options: in ptr` | Starts with arguments and `KEY=VALUE` environment strings. The five-`u64` record contains `path`, `argv`, `argc`, `envp`, and `envc`; returns PID or a negative error. |
| 102 | `SYS_ENVIRONMENT_COUNT` | — | Number of environment strings in this process. |
| 103 | `SYS_ENVIRONMENT` | `index: word`, `out: ptr`, `capacity: word` | Copies an environment string including NUL; returns its length, `-2` for a bad buffer, or `-4` if absent. |
| 104 | `SYS_CURRENT_DIR` | `out: ptr`, `capacity: word` | Copies the inherited working directory including NUL; returns its length or a negative error. |
| 105 | `SYS_SET_CURRENT_DIR` | `path: in ptr` | Sets the current process directory after checking that it exists; children inherit it. Returns `0` or `-1`. |

`SYS_CLOCK` counts in microseconds on every machine, independently of the 10 ms tick
of `SYS_TICKS` and of the limits of the waiting calls: a program which sleeps still
wakes with the tick. [`worker clock SECONDS`](../programs/worker/src/main.rs) shows
the smallest step and the time of one read.

| Machine | Source | Step | Rate error |
| --- | --- | --- | --- |
| PC with an invariant TSC | TSC, calibrated twice against a 20 ms PIT one-shot | 1 µs | estimated at up to 200 millionths, from the PIT crystal and the calibration |
| PC without it, also QEMU without KVM | counted PIT ticks and the counter of the current one | 1 µs (the PIT counts every 0.84 µs) | that of the PIT crystal |
| Raspberry Pi 1 | 1 MHz system timer | 1 µs | that of its crystal |
| Galaxy Tab S | global counter of the MCT, from a 24 MHz crystal | 1 µs | that of its crystal; about 130 millionths against a PC over 120 s, as precise as that measurement was |

A read costs a system call, so intervals of a few microseconds include it. Without an
invariant TSC it also reads the timer chips through slow ports. There, if interrupts
stay off longer than a tick, the clock loses the missed ticks and holds its last value
instead of going backwards. The Pi and the tablet extend the low 32 bits of their
counter, which wrap after 71 minutes, on every tick and every read.

A process that the kernel stops after a CPU fault has exit status `139`, exposed as `EXIT_FAULT` in the SDK. A program can also return this value itself; only call 126 tells the difference.

Launch errors are `-1` for invalid input or other load failure, `-2` for a full process table, and `-4` for not found. For call 34, capacity must include the terminator and cannot exceed 512 bytes. See [processes and scheduling](process.md) and the [parent process example](programs/parent.md).

## Pipes and redirection

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 90 | `SYS_PIPE_CREATE` | `out: ptr`, `close: u32` | With `close=0`, writes read/write ends as two `u32` values and returns `0`. With nonzero `close`, closes that pipe end and returns `0`; only the owner of an untransferred end may close it. |
| 91 | `SYS_RUN_STREAM` | `options: in ptr`, `result: out ptr` | Starts with explicit streams. The result record contains `pid: u32`, `error: i32`, and `group: u32`; launch errors are in `error`, separately from the PID. |
| 132 | `SYS_PIPE_READ` | `handle: word`, `out: ptr`, `request: ptr to { length: u64, wait: u64 }` | Reads at most 64 KiB from an owned read end. Returns the count, `0` at end, `-2` if empty and `wait=0`, or `-1` for a wrong handle or buffer. |
| 133 | `SYS_PIPE_WRITE` | `handle: word`, `in: ptr`, `request: ptr to { length: u64, wait: u64 }` | Writes to an owned write end; partial writes are allowed. Returns the count, `-2` when nonblocking and full, `-3` if all readers are closed, or `-1` for a wrong handle or buffer. |
| 134 | `SYS_START` | `options: in ptr`, `result: out ptr` | Like call 91, followed by `envp`, `envc`, and a nullable directory pointer. `argv` uses call 91's pointer convention; `envp` uses call 101's packed-string convention. |
| 92 | `SYS_READ_STDIN` | `out: ptr`, `capacity: word`, `wait: word` | Reads at most 1,024 bytes from standard input. Returns a byte count, `0` at end, `-2` when nonblocking input is empty, or a negative error. |
| 93 | `SYS_WRITE_ERROR` | `in: ptr`, `length: word` | Writes to the error stream, normally the terminal rather than the data pipe; returns a byte count or `-1`. |

Call 91 uses a fixed C layout made of `u64` fields: `path`, `argv`, `argc`, three `StreamSpec` values (`input`, `output`, `error`), and `group`. Each `StreamSpec` contains `kind`, `handle`, and `path`, all `u64`. Kind 0 is the console, 1 is a transferred pipe end, 2 is file input, 3 is truncating file output, 4 is append output, and 5 discards input or output without a file. File `path` points to a NUL-terminated UTF-8 path. `argv` follows call 32's pointer convention. A zero group asks the kernel to create a group; its ID is returned in the result. Programs in one group are all ended by Ctrl+C. For these newly started grouped processes, call 15 returns a nonnegative exit status; launch and wait errors remain negative. Old calls keep their existing behavior. Call 134 starts with that record and then three `u64` fields: `envp`, `envc`, and `directory`; a zero directory inherits the parent's folder.

A pipe holds one allocator page. A full pipe waits for a reader, an empty pipe waits for a writer, a closed reader makes writes fail, and the last closed writer gives end-of-input. File output uses a whole-file write for the first truncating chunk and atomic append for later chunks and `>>`, in large chunks. File input uses ranged reads and then returns end. Filesystem operations run with interrupts enabled. All stream resources are released on exit, kill, and fault. Diagnostics use call 93 and remain on the error stream, normally the terminal, rather than entering a data pipe or redirected output file.

## Graphics and mouse

The [desktop](programs/desktop.md) acquires exclusive graphics ownership through call 18. The other graphics calls require that ownership, except the two questions of call 57. Use the [SDK ABI structures](../programs/sdk/src/abi.rs) for the exact field layouts. Graphics calls return `1` on success and `0` on failure.

[screen.rs](../kernel/shared/src/screen.rs) answers these calls on every machine:

| Case | PC | Raspberry Pi | Galaxy Tab S |
| --- | --- | --- | --- |
| Pictures | One | One | Two: the desktop's, and one for any other program |
| No screen | `0` | `0` | `0` |
| No free picture for call 18, or no picture for the other calls | `0` | `0` | `0` |
| Bad pointer, unknown drawing command, too many commands | `0`, nothing is drawn; after call 18 the screen belongs to the program nevertheless | the same | the same |
| Function which the machine does not have | — | `0` for calls 42, 56 and 57 | `0` for a change of the size (57) |
| Question whether a size fills the screen (57) | Answered without ownership | `0` | `0` |
| Question how many pixels one covers (57) | `0`, as for any unsupported size | `0` | `2` for the desktop's picture, else `1` |
| Mouse events (21) | For the owner | For the owner | For a program with either picture |
| Keyboard input | For the owner, or any program while there is none | the same | For the owner of the desktop's picture |
| The owner ends | The text screen returns | The last picture stays | The last picture stays |

| ID | Call | Inputs (types) | Result: `1` success, `0` failure |
| --- | --- | --- | --- |
| 18 | `SYS_GFX_INFO` | `out: ptr` | Acquires graphics and writes 36-byte `GraphicsInfo`: dimensions, pitch and color format. |
| 19 | `SYS_GFX_DRAW` | `in: ptr`, `count: word` | Draws up to 256 24-byte `DrawCommand` records of the kinds listed below. |
| 20 | `SYS_GFX_PRESENT` | — | Presents the back buffer. |
| 21 | `SYS_GFX_MOUSE` | `out: ptr` | Copies a 10-byte `MouseEvent`; also returns `0` if no event is available. |
| 42 | `SYS_GFX_CURSOR` | `x: i32`, `y: i32`, `color: u32` | Moves/colors graphical cursor overlay. Current dispatcher truncates `x` and `y` from register slots to `i32`; proposed callers must sign-extend to their word width. |
| 56 | `SYS_GFX_IMAGE` | `image: ptr`, `pixels: ptr`, `palette: ptr` | Draws one byte per pixel through 256 `u32` colors. The 20-byte `Image` holds the place, the size (up to 4096 each way) and the distance between rows. If the screen has more pixels than the program (see 57), bit 31 of that distance says that place and size are in screen pixels. |
| 57 | `SYS_GFX_MODE` | `width: u32`, `height: u32` | Changes the screen size. Afterwards, call 18 again and draw everything. After a `0`, nothing has changed. With bit 31 set in the width, it only returns whether the size fills the screen; the desktop offers only such sizes. With width `1 << 30`, it only returns how many screen pixels one pixel of the program covers in each direction: 2 on the Galaxy Tab S, else 0, which means 1. |
| 58 | `SYS_PROCESS_NAME` | `id: u32`, `out: ptr`, `capacity: word` | Copies the program name of a process, at most 16 bytes, without a final zero. Returns its length, `-4` for a missing process or `-2` for bad output. |

Sizes from 800×600 to 2560×1600 are possible if the width is a multiple of 8 and the display has enough memory. Each program starts with 1920×1080.

A batch with an unknown command kind is refused as a whole.

| Kind | Name | Fields |
| --- | --- | --- |
| 0 | `RECT` | Fills a rectangle. |
| 1 | `PIXEL` | Sets one pixel; `width` and `height` are ignored. |
| 2 | `GLYPH` | Draws one 8×16 character without a background. `width` is its Latin-1 code; `height` is ignored. Characters outside `0x20`–`0x7e` and `0xa0`–`0xff` draw nothing. |
| 3 | `CLIP` | Limits the following commands of the same batch to a rectangle; `color` is ignored. |
| 4 | `ROUNDED` | Fills a rectangle with smooth corners. Bits 8–15 of the kind hold the radius; with bit 16, only the upper corners are round. |
| 5 | `SHADOW` | Mixes `color` into the picture around a rectangle, fading out within the blur (bits 8–15) of its edges, with the strength (bits 16–23, up to 255). Further inside the rectangle, nothing changes. |

When the process that owns graphics ends, the kernel turns the graphics mode off and restores the text screen.

## Terminals

The [terminal service](../kernel/shared/src/terminal.rs) connects an owner, normally the desktop, to a bound shell. Input flows from owner to shell; output flows back. Programs started by the shell share its terminal through the [console calls](#console-and-keyboard). The [terminal handlers](../kernel/shared/src/terminal_calls.rs) transfer at most 2,048 bytes per call.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 35 | `SYS_TERMINAL_CREATE` | — | Creates a terminal owned by caller; returns ID 1–4 or `-1` if full. |
| 36 | `SYS_TERMINAL_BIND` | `id: word` | Binds calling shell to an unbound terminal, which becomes its console; returns `0` on success. |
| 37 | `SYS_TERMINAL_SEND` | `id: word`, `scancode: u8` | Owner queues one input byte; returns `0` success or `-3` if input queue full. After `-3`, the owner gets an [event](#waiting-for-work) once the queue is empty. |
| 38 | `SYS_TERMINAL_READ` | `id: word`, `out: ptr`, `capacity: word` | Shell reads queued scancodes; returns byte count or `0` if empty. |
| 39 | `SYS_TERMINAL_WRITE` | `id: word`, `in: ptr`, `length: word` | Shell appends output; returns bytes written. Waits while the terminal is full. |
| 40 | `SYS_TERMINAL_RECV` | `id: word`, `out: ptr`, `capacity: word` | Owner drains shell output; returns byte count or `0` if empty. |
| 41 | `SYS_TERMINAL_CLOSE` | `id: word` | Owner releases the terminal and ends every process that still uses it; returns `0` on success. |
| 51 | `SYS_TERMINAL_RESIZE` | `id: word`, `columns: word`, `rows: word` | Owner reports the visible size, 1 to 65,535 each; returns `0` on success. |
| 54 | `SYS_TERMINAL_INTERRUPT` | `id: word` | Owner ends the foreground program, as Ctrl+C should, and drops the input it has not read; returns `0`, or `-1` if there is none. |

The foreground program is the one the bound shell waits for with call 15, together with any program that this one waits for. After call 54 their exit status is 130. The shell itself keeps running. A program that has registered call 80 instead receives the first Ctrl+C as a mark; if it is waiting for a child, the mark stops at that program and its parent keeps waiting until the child ends.

Calls 9 and 10 reach the owner as ANSI sequences: `ESC[2J` followed by `ESC[H`, and `ESC[row;columnH` counting from one. Owners must interpret both.

Other negative results include `-1` for an invalid operation, role or length, and `-2` for an invalid ID or user buffer.

When a process ends for any reason, the kernel closes the terminals it owns, which ends the programs in them, and detaches it from the one it is bound to. When only the shell ends, programs it started keep the terminal until the owner closes it. The desktop does so at once.

## TCP sockets

The [network interface](../kernel/shared/src/net/calls.rs) is nonblocking. For TCP and UDP, `-2` means **would block**: yield and retry later. Other errors include `-1` for an operation or state error, `-3` for invalid parameters and `-4` for an invalid buffer. The syscall transfer limit is 2,048 bytes.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 25 | `SYS_NET_SOCKET` | — | Returns nonnegative TCP descriptor (`fd`), or `-2` if none available. |
| 26 | `SYS_NET_BIND` | `fd: word`, `port: u16` | Binds nonzero local port; returns `0` on success, or `-1` if another process holds the port. |
| 27 | `SYS_NET_LISTEN` | `fd: word` | Starts listening; returns `0` on success. |
| 28 | `SYS_NET_ACCEPT` | `fd: word` | Returns a **new** descriptor for the oldest waiting connection, `-2` if none is waiting, or `-1` if `fd` is not listening. `fd` keeps listening; close both when done. |
| 29 | `SYS_NET_RECV` | `fd: word`, `out: ptr`, `capacity: word` | Bytes copied, or `0` when closed and drained. |
| 30 | `SYS_NET_SEND` | `fd: word`, `in: ptr`, `length: word` | Bytes queued for transmission, not delivery confirmation. |
| 31 | `SYS_NET_CLOSE` | `fd: word` | Releases the descriptor; returns `0`. The connection finishes in the background and is reset after 10 seconds if the peer does not respond. |
| 142 | `SYS_NET_ADDRESS6` | `out: ptr` | Copies the preferred IPv6 address (configured, ready SLAAC, or link-local). IPv6 addresses use 16 network-order bytes. |
| 143 | `SYS_NET_BIND6` | `fd: word`, `ip: ptr`, `port: u16` | Binds TCP or UDP to the interface address or ::. IPv6 addresses use 16 network-order bytes. |
| 144 | `SYS_NET_CONNECT6` | `fd: word`, `ip: ptr`, `port: u16` | Starts or polls TCP as for call 67. IPv6 addresses use 16 network-order bytes. |
| 145 | `SYS_UDP_CONNECT6` | `fd: word`, `ip: ptr`, `port: u16` | Selects the peer of a bound IPv6 UDP socket. IPv6 addresses use 16 network-order bytes. |
| 146 | `SYS_PING_SEND6` | `ip: ptr`, `sequence: u16` | Sends ICMPv6 echo; receive via SYS_PING_RECEIVE. IPv6 addresses use 16 network-order bytes. |
| 147 | `SYS_NET_PEER6` | `fd: word`, `out: ptr` | Copies the TCP peer address and returns its port. IPv6 addresses use 16 network-order bytes. |
| 67 | `SYS_NET_CONNECT` | `fd: word`, `ipv4: u32`, `port: u16` | Starts a TCP connection from a socket descriptor, or reports its state. Returns `-2` while connecting, `0` when connected, `-4` refused, `-5` timeout, or `-6` for no route, cable, or address; invalid descriptors return `-3`. |
| 68 | `SYS_FS_MAKE_DIR` | `path: ptr` | `1` if a directory was created, `0` otherwise. |
| 106 | `SYS_FS_RENAME` | `from: ptr`, `to: ptr` | `1` if the entry was renamed, `0` otherwise. The destination must not exist. A power loss can leave both names briefly; the destination is written before the source is invalidated, so never both are missing. Both visible names may temporarily reference the same cluster chain; moving a folder between parents can also leave its `..` entry at either the old or new parent. A later completed operation does not repair that metadata, so filesystem-check tools can report it after such an interrupted rename. |
| 107 | `SYS_FS_SET_LENGTH` | `path: ptr`, `length: word` | `1` if the file was resized, `0` otherwise. Extending a file zero-fills the added bytes. |
| 69 | `SYS_RANDOM` | `out: ptr`, `length: word`, `hardware_only: word` | Fills at most 256 bytes with random bytes mixed from the target entropy source and time; returns `1` on success or `0` on failure. Without a generator (tablet, PC without RDRAND) only the time differs, which is not enough for secret keys; a nonzero `hardware_only` makes the call fail there instead. |

A TCP or UDP descriptor belongs to the process that opened it; any other process gets `-3`. When a process ends for any reason, the kernel closes its remaining descriptors and resets their TCP connections. Closing a listener resets connections that nobody accepted yet. A program that needs queued data delivered must therefore call `SYS_NET_CLOSE` before it exits.

The kernel has 12 TCP sockets in total, including listeners. Each listener holds up to four connections that are unfinished or waiting for `SYS_NET_ACCEPT`; further ones are ignored until the client retries. A connection is reset when its peer leaves data or a handshake step unacknowledged for about 10 seconds. An idle connection never times out in the kernel, so servers need their own deadlines.

See the [webserver](programs/webserver.md), [fileserver](programs/fileserver.md), and [telnetd](programs/telnetd.md) for examples of the listening sequence.

## UDP sockets

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 43 | `SYS_UDP_SOCKET` | — | Returns UDP descriptor or `-2` if none available. |
| 44 | `SYS_UDP_BIND` | `fd: word`, `port: u16` | Binds unused nonzero local port; returns `0` on success. |
| 45 | `SYS_UDP_CONNECT` | `fd: word`, `ipv4: u32`, `port: u16` | Sets peer without TCP-style handshake; returns `0` on success. IPv4 uses numeric host-order value such as `0x0a000203`. |
| 46 | `SYS_UDP_SEND` | `fd: word`, `in: ptr`, `length: word` | Sends one datagram to configured peer; returns payload bytes sent. Maximum payload 1,472 bytes (1,452 for IPv6). |
| 148 | `SYS_UDP_RECV6` | `fd: word`, `out: ptr`, `capacity: word` | Copies 16 source address bytes, two big-endian port bytes and the payload; returns total bytes including the 18-byte prefix. |
| 149 | `SYS_SATA` | `operation: word`, `port: word`, `slot: word` | PC only. Operation 0 mounts read-only, 1 mounts read-write, 2 detaches (port and slot must be zero). Port 0–31 selects the first AHCI controller's port; slot 0 selects the only FAT32 partition, slots 1–4 select an MBR slot. Returns 0 on success, 1 for invalid arguments, 2 for a busy mount point, 3 for an unavailable drive, 4 for an unsupported or unreadable volume, 5 if nothing was mounted, or 6 if detached but flushing failed. Other targets return all ones. |
| 150 | `SYS_EXECUTABLE_PATH` | `out: ptr`, `capacity: word` | Copies this process's absolute, normalized launch path including NUL and returns its length excluding NUL. The path is retained when the process starts and does not change with later directory changes. Capacity must include the terminator and cannot exceed 512 bytes. Returns `-2` for an invalid buffer or capacity, or `-4` if no executable path is available. |
| 151 | `SYS_KERNEL_USB` | `target: in path`, `source: in path or 0`, `integrity: in ptr` | PC BIOS USB only. The target names a numbered mount. Nonzero source stages a raw PC kernel from the RAM boot filesystem; zero publishes a verified staged set. Integrity is 36 bytes (`u32` little-endian length, then 32 raw SHA-256 bytes). Returns 0 on success, -1 for invalid arguments/unsupported boot, -2 for a target mismatch, -3 for an image mismatch, -4 for invalid recovery or manifest data, -5 for I/O failure, -6 for insufficient space within the BIOS RAM-copy prefix, -7 for uncertain publication, or -8 for an occupied candidate slot. |
| 152 | `SYS_SD_FLASH` | `path: ptr`, `confirmation: in ptr` to `SdFlashConfirmation`, `report: out ptr` to `SdFlashReport` | Galaxy Tab S only. Streams a nonempty 512-byte-aligned raw image through a fixed buffer without using reload staging, rejects sources on the target card and images larger than the card, requires the exact card serial and capacity, computes and reports SHA-256 before writing, writes only the image sectors with interrupts enabled, flushes and reads them back. Returns `0` on success. Errors: `-1` invalid path/buffer/source, `-2` wrong confirmation, `-3` source read failure, `-4` empty or unaligned image, `-5` exceeds card capacity, `-6` source/target overlap or another unsafe same-card source, `-7` card unavailable or changed, `-8` busy, `-9` write failure, `-10` readback failure, `-11` flush failure, `-12` verification mismatch, `-13` source changed during writing, `-14` unauthorized write, `-15` unavailable on other targets. Does not restart or write BOOT, RECOVERY or eMMC. SDK `sd_flash` and `msh` `sd flash FILE SERIAL CAPACITY`. After a possible write, `/sd` is unmounted and the old FAT volume is discarded; pre-write rejections leave an existing mount intact. |
| 47 | `SYS_UDP_RECV` | `fd: word`, `out: ptr`, `capacity: word` | Returns datagram bytes copied, without sender address or port. |
| 48 | `SYS_UDP_CLOSE` | `fd: word` | Releases UDP descriptor; returns `0` on success. |

## Network state

| No. | Name | Arguments | Result and notes |
| ---: | --- | --- | --- |
| 59 | `SYS_NET_INFO` | `out: ptr` | Copies a 32-byte `NetworkInfo` with the address of this machine, the state of the adapter and the frames since the start. Returns `0`, or `-4` for bad output. |
| 153 | `SYS_NETWORK_APPLY` | `settings: ptr`, `length: word` | Parses a complete `network.yml` candidate (at most 4096 bytes) and applies it to the live shared network stack. Returns a positive confirmation token. **Warning: all existing TCP and UDP connections end immediately.** The previous complete configuration is restored after one minute unless call 154 confirms the exact token first. No settings file is written. Errors: `-1` invalid buffer, length, UTF-8 or candidate; `-2` another apply is pending (its token and deadline are unchanged); `-6` no live hardware address. |
| 154 | `SYS_NETWORK_CONFIRM` | `token: u32` | Confirms the exact pending apply before its one-minute deadline and returns `0`. Errors: `-3` no pending apply (including a duplicate confirmation), `-4` stale or wrong token, `-5` the first confirmation at/after the deadline, including after normal polling has rolled back the candidate; the last case restores the previous configuration. Normal network polling also performs the timeout rollback. |

Bind before connecting. Sending can return `-2` while the [network stack](../kernel/shared/src/net/stack.rs) resolves the next hop.

## ICMP echo

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 64 | `SYS_PING_SEND` | `ipv4: u32`, `sequence: u16` | Sends one request with a fixed 32-byte payload; returns `0` when queued, `-2` while ARP, the frame queue, or DHCP address resolution is pending, or `-1` for an unavailable network, route, or full table. Pinging the machine's own address is answered locally without ARP or a NIC. |
| 65 | `SYS_PING_RECEIVE` | — | Returns the next answered sequence belonging to the calling process, or `-2` if none is ready. |

Each process has one fixed table entry with a unique identifier and a small ring of requests. A reply must have a valid checksum, type 0/code 0, the expected identifier, source address, sequence, and payload; duplicates are ignored. Sending to a new address clears that process's old requests. The entry is released when the process ends. Destination-unreachable messages are not used by this interface.

## Wireless networks (Galaxy Tab and PC)

These calls work in tablet images with the Broadcom Wi-Fi firmware and on the PC with the [QCA9377 driver and firmware](qca9377-firmware.md). The Pi returns `-1`; without the firmware or the stick, the PC reports `WIFI_STATE_UNAVAILABLE`. Only the PC module attaches a network adapter after joining; the built-in driver only scans and joins. Scan and connect are asynchronous: the calls queue work for the driver and never wait for firmware or a WPA handshake.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 84 | `SYS_WIFI_SCAN` | — | `0` if queued, `-2` if another wireless operation is active, or `-1` if unavailable. |
| 85 | `SYS_WIFI_NETWORKS` | `out: ptr`, `capacity: word` | Copies up to `capacity` (maximum 64) 48-byte `WifiNetwork` records and returns their count; `-4` for an invalid output buffer. |
| 86 | `SYS_WIFI_CONNECT` | `credentials: ptr` | Copies and validates a 104-byte `WifiCredentials`; returns `0` if queued, `-2` if busy, or `-1` for invalid input/unavailable hardware. Currently only WPA2-PSK (`security = 4`) with an 8–63 byte password is supported. |
| 87 | `SYS_WIFI_STATUS` | `out: ptr` | Copies a 16-byte `WifiStatus`; returns `0`, or `-4` for an invalid output buffer. |
| 100 | `SYS_BATTERY` | — | Battery percent in bits 0–7 and in bit 8 whether a cable supplies power, or `-1` if there is no battery or no reading is available. With argument 1: the voltage in mV from bit 16, and below it the average current into the battery in mA as a signed 16-bit number, negative while the battery supplies the tablet. |

`WifiStatus.state` is `0` idle, `1` scanning, `2` connecting, `3` connected, `4` error, or `5` unavailable. `error` is zero without an error, `-1` for invalid input, `-3` for a driver or device failure, and `-4` for a timeout/link loss. The PC also reports `-5` if the access point does not answer, `-6` if it refuses, `-7` for a wrong password, `-8` if there is no network of the name and `-9` if the network does not offer WPA2 on a channel which may be used. `count` is the number of records in the latest scan. `active` is the index of the connected network in that scan, or `u32::MAX` if unknown. Network security bits are WEP `1`, WPA-PSK `2`, WPA2-PSK `4`, WPA3-SAE `8`, 802.1X `16`, and OWE `32`; open networks have security `0`.

## Anonymous memory

The [anonymous-memory implementation](../kernel/x64/src/process/anonymous.rs) and [address ranges](../kernel/x64/src/process/range.rs) use 4,096-byte pages. Both lengths are rounded up to whole pages. The automatic allocation range is `[1 << 39, 1 << 47)`, and mappings cannot overlap existing user mappings.

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 49 | `SYS_MEMORY_MAP` | `length: word` | Allocates zeroed, user-accessible pages and returns the mapped base address. |
| 50 | `SYS_MEMORY_UNMAP` | `address: word`, `length: word` | Frees a completely mapped anonymous range and returns `0` on success. |
| 137 | `SYS_MEMORY_GUARD` | `address: word` | Closes one page of extra memory to its program without freeing it. |

Call 49 rejects zero or overflowing lengths with `-1`. If no free range can be found it returns `-3`; page or page-table allocation failure returns `-2` and rolls back any pages mapped by that call.

Call 50 requires a nonzero length and a page-aligned address in the anonymous range; the complete rounded-up interval must also remain below `1 << 47`. Invalid lengths, addresses, alignment, or overflow return `-1`. Any address not backed by an anonymous data page in the caller's current page tables returns `-4`. The entire range is checked before unmapping begins, so an unmapped page does not cause a partial unmap. Both calls return `-5` if either the current user process or its page directory is unavailable. Call 50 also returns `-5` (busy) without changing the mapping when another thread of the program is using any part of the range in a system call. Shared-message unmapping reports its busy error as `-7`. Process exit reclaims all remaining anonymous pages and page-table pages; there is no fixed allocation-size ceiling.

Call 137 takes the address of one page of extra memory and closes it to the program. The page stays allocated and mapped with its physical address, but the program can neither read nor write it. Nobody else receives this address. Unmapping still frees the page as part of its range, process exit frees it, and the page counters do not change. The call returns `0` when the page is closed, including when it was already closed; `INVALID` (`-1`) for an address that is not page-aligned or is outside the extra-memory area; `NOT_MAPPED` (`-4`) if there is no own page of extra memory at that address, including a shared page; `ERROR_BUSY` (`-5`) if the range is busy exactly as in call 50; `NOT_USER` (`-5`) without a current user process. The SDK wrapper is `memory_guard(address)`. A fault at a page closed this way can report `thread stack overflow` when it is below a thread stack.

The SDK wrappers are `memory_map(length)`, `memory_unmap(address, length)`, and `memory_guard(address)`. The [Memory Lab](programs/demo.md) demonstrates map/fill/verify/yield/unmap cycles and reallocating after a partial free.

## USB devices for modules (PC)

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 138 | `SYS_USB` | `request: in ptr` to `UsbRequest` | Versioned access of a [module](modules.md) to its USB device. `0`, a handle or a number of bytes, or a negative error. The Pi and the tablet answer `-9`. |
| 139 | `SYS_NET_ADAPTER` | `request: in ptr` to `NetAdapterRequest` | Versioned copy-based access of one authorized module adapter. Returns `0` or a frame count, or a negative error. The Pi and the tablet answer `-9`. |
| 140 | `SYS_WIFI_DRIVER` | `request: in ptr` to `WifiDriverRequest` | The [module of the Wi-Fi stick](qca9377-firmware.md#the-driver-as-a-module-pc) takes the commands of calls 84–87 and answers them. `0`, a command with its number, or a negative error: `-2` for every other program. The Pi and the tablet answer `-9`. |

`UsbRequest` (40 bytes, alignment 8, in [usb_abi.rs](../abi/src/usb_abi.rs)) holds `version:u32` (1), `operation:u32`, `handle:u32`, `endpoint:u32`, `setup:[u8; 8]`, `buffer:u64` and `length:u64`. Only the process which the module manager runs for the module of [`devices.yml`](settings.md), or its replacement candidate, may call it; every operation is checked. The kernel owns all rings and DMA buffers and only copies between them and the caller's memory.

| Operation | Value | Does | Result |
| --- | ---: | --- | --- |
| open | 1 | Writes `UsbInfo` (vendor, product, speed, up to 16 bulk endpoints of interface 0; 72 bytes) into `buffer` of at least that `length`. Resets and reads the device again if it was released or plugged in since. | Handle, greater than 0. |
| control | 2 | One control transfer of the `setup` packet; `length` equals its `wLength`, at most 4096, and the direction is its bit 7. | Bytes moved. |
| send | 3 | One bulk OUT transfer of 1 to 4096 bytes to `endpoint`; an empty packet ends a length which fills the last one. Waits at most 1 s with interrupts enabled. | Bytes moved. |
| listen | 4 | The kernel keeps 8 transfers of 4096 bytes waiting at one bulk IN `endpoint`. | `0`. |
| receive | 5 | Copies the oldest finished one into `buffer` (`length` at least 4096) and queues its buffer again. Never waits. | Bytes, `0` if none. |
| reset | 6 | Stops all transfers, powers the port off and on if the controller can, resets it and reads the device again. The handle stays; listening ends. | `0`. |
| close | 7 | Releases the device. | `0`. |

A module learns of arrived data through call 94 with `EVENT_OTHER`. The kernel refuses requests which change what it has set up: SET_ADDRESS, SET_CONFIGURATION, SET_INTERFACE, SET_DESCRIPTOR, CLEAR_FEATURE and SET_FEATURE of an endpoint, requests to the recipient "other" (which includes the ports of a hub) and reserved types. Hubs are not given to a module. A refused control request by the device halts the control endpoint only for that request; after a failed bulk transfer, `reset` the device.

Errors: `-1` invalid (also a refused request), `-2` not the module's process, `-3` no device, `-4` busy, `-5` gone (unplugged, or the handle is old: open again), `-6` timeout, `-7` failed, `-8` the device stalled, `-9` unavailable. After `-6` the transfer stays in the queue and its endpoint is busy until it ends or the device is reset.

## Network adapters for modules (PC)

Call 139, `SYS_NET_ADAPTER`, takes `request: in ptr` to `NetAdapterRequest` and returns `0` or a frame count, or a negative error. The Pi and the tablet answer `-9`.

`NetAdapterRequest` is 40 bytes with alignment 8, in [net_adapter_abi.rs](../abi/src/net_adapter_abi.rs). It contains `version:u32` (1), `operation:u32`, `mac:[u8; 6]`, `reserved0:[u8; 2]`, `link:u32`, `reserved1:u32`, `buffer:u64` and `length:u64`. Reserved fields and fields not used by an operation must be zero. A MAC address must be nonzero, unicast and not all ones.

Only the current process of the module named by [`devices.yml`](settings.md), or its replacement candidate, may attach. One process owns the adapter at a time. `attach` (1) supplies `mac`; `link` (2) supplies `link` 0 for down or 1 for up; `detach` (5) releases it. Process exit detaches the adapter automatically. The module is used only while the wired adapter has no link, or when there is no wired adapter. Changing adapters starts DHCP and IPv6 configuration again and drops old connections.

`deliver` (3) and `take` (4) use `buffer` and `length` as a bounded batch. Each frame is encoded as a little-endian `u16` length followed by 14 to 1514 frame bytes, with no padding. A batch contains at most eight frames and at most 12128 bytes. `deliver` validates the whole batch before passing any frame to the IP stack and returns its frame count. `take` copies queued frames in the same format and returns their count, or zero if none is queued. If the output buffer cannot hold another whole frame, `take` returns the frames already copied and leaves the next frame queued. The kernel never retains a user pointer or uses shared memory.

Errors: `-1` invalid request, version, reserved field, MAC, batch or buffer; `-2` not the owning module process; `-3` another process owns the adapter; `-4` the module adapter is not attached, linked up and selected; `-9` unavailable on another target. The SDK wrappers are `net_adapter::Adapter::attach`, `set_link`, `deliver`, `take` and `detach`.

## Named services and shared memory

Calls 70–77 and 135 use the fixed-width descriptors in [`message_abi.rs`](../abi/src/message_abi.rs), shared by the kernel and SDK. `Call`, `Receive`, and `Reply` contain a 32-byte name, pointers, lengths, timeout, and shared-handle fields. `MessageInfo` contains the request number, length, caller PID, shared handle, write flag, and shared byte length. `SharedInfo` contains handle, address, and requested length as three `u64` fields. `Share` contains one `u64` handle and is passed by pointer for map/unmap/discard, so ARMv6 does not truncate it. The request number in `MessageInfo` is authoritative on both targets. See [Named services and shared memory](messages.md).

| ID | Call | Inputs (types) | Result (`sword` unless noted) |
| --- | --- | --- | --- |
| 70 | `SYS_REGISTER` | `in: ptr` to 32-byte name | `0`, or a negative service error. |
| 71 | `SYS_UNREGISTER` | `in: ptr` to 32-byte name | `0`, or a negative service error. |
| 72 | `SYS_CALL` | `in: ptr` to `Call` | Answer length, or a negative service error. |
| 73 | `SYS_RECEIVE` | `in: ptr` to `Receive` | Not negative, or a negative service error. The request number is in `MessageInfo`. |
| 74 | `SYS_REPLY` | `in: ptr` to `Reply` | `0`, or a negative service error. |
| 75 | `SYS_SHARE_CREATE` | `length: word`, `out: ptr` to `SharedInfo` | `0` and the handle/address/length in the output, or a negative error. Length is 1 byte to 16 MiB, rounded to pages. |
| 76 | `SYS_SHARE_MAP` | `in: ptr` to `Share` | Mapped base address, or a negative error. The handle belongs to the caller and must not already be mapped. `Busy` leaves a failed handle for later unmap cleanup. |
| 77 | `SYS_SHARE_UNMAP` | `in: ptr` to `Share` | `0` after unmapping and releasing the handle, or a negative error. `Busy` keeps the handle and its progress for a later retry. |
| 135 | `SYS_SHARE_DISCARD` | `in: ptr` to `Share` | Starts nonblocking cleanup for `Drop` or failed creation. `Busy` leaves the handle queued for retry at a later syscall boundary; explicit unmap cancels the queue entry. |

Errors are `-1` `InvalidArgument`, `-2` `NoService`, `-3` `NameTaken`, `-4` `Ended`, `-5` `Timeout`, `-6` `TooLong`, `-7` `Busy`, `-8` `InvalidHandle`, and `-9` `NoMemory`. A timeout of zero only looks; `u64::MAX` has no time limit. A request number is never reused. Shared pages are non-executable and survive the creator until the last process unmaps or ends.

## Structures

All structures use `repr(C)` in the [SDK ABI](../programs/sdk/src/abi.rs), except the audio records, which are defined in [`audio_abi.rs`](../abi/src/audio_abi.rs). Offsets and sizes below are bytes. Process snapshots contain only fixed-width `u64` fields, not pointers, and retain the same layout on x86-64 and ARMv6.

| Structure | Layout on both x86-64 and ARMv6 |
| --- | --- |
| `LogCursor` | `position:u64@0`, `lost:u32@8`, `reserved:u32@12`; size/alignment 16/8. Used by call 78. |
| `ProcessInfo` | Four `u64` fields: `id@0`, `state@8`, `memory_bytes@16`, `cpu_ticks@24`; size/alignment 32/8. |
| `SystemInfo` | Five `u64` fields at offsets 0, 8, 16, 24, 32 in declaration order (`process_count`, `memory_used_bytes`, `memory_total_bytes`, `total_ticks`, `idle_ticks`); size/alignment 40/8. |
| `ProcessSnapshot` | Legacy call 23 only: sixteen `ProcessInfo` entries at offset 0 (512 bytes), then the five system fields at offset 512; size/alignment 552/8. |
| `ModuleInfo` | `name:[u8;32]@0`, `state:u64@32`, `version:u64@40`, `process:u64@48`, `failures:u64@56`, `elapsed:u64@64`; size/alignment 72/8. States are off=0, starting=1, running=2; versions current=1, fallback=2. Used by call 83. |
| `NetworkInfo` | `u32` fields `ip`, `netmask`, `gateway`, `link` at offsets 0–12 (`link`: 0 no adapter, 1 no cable, 2 connected), then `u64` `received@16` and `sent@24`; size/alignment 32/8. |
| `GraphicsInfo` | Nine `u32` fields at offsets 0, 4, …, 32 in declaration order (`width`, `height`, `pitch`, `red_mask`, `red_shift`, `green_mask`, `green_shift`, `blue_mask`, `blue_shift`); size/alignment 36/4. |
| `DrawCommand` | `kind:u32@0`, `x:i32@4`, `y:i32@8`, `width:i32@12`, `height:i32@16`, `color:u32@20`; size/alignment 24/4. |
| `Image` | `x:i32@0`, `y:i32@4`, `width:i32@8`, `height:i32@12`, `stride:u32@16`; size/alignment 20/4. |
| `SdFlashConfirmation` | `serial:u32@0`, `reserved:u32@4` (zero), `sectors:u64@8`; size/alignment 16/8. The exact card serial and capacity confirmed by call 152. |
| `SdFlashReport` | `length:u64@0`, `sectors:u64@8`, `digest:[u8;32]@16`; size/alignment 48/8. Filled with the streamed image identity and SHA-256. |
| `FileRange` | `offset:u64@0`, `length:u64@8`; size/alignment 16/8. |
| `MouseEvent` | `dx:i16@0`, `dy:i16@2`, `left:u8@4`, `right:u8@5`, `middle:u8@6`, `overflow:u8@7`, `wheel:i16@8`; size/alignment 10/2. `wheel` counts steps, positive away from the user; `dy` is positive upwards. |
| `WifiNetwork` | `ssid[32]@0`, `bssid[6]@32`, `ssid_length:u8@38`, `channel:u8@39`, `rssi:i16@40`, two padding bytes, `security:u32@44`; size/alignment 48/4. |
| `WifiCredentials` | `ssid[32]@0`, `ssid_length:u8@32`, `password[64]@33`, `password_length:u8@97`, two padding bytes, `security:u32@100`; size/alignment 104/4. |
| `WifiStatus` | `state:u32@0`, `error:i32@4`, `count:u32@8`, `active:u32@12`; size/alignment 16/4. `active` is `u32::MAX` when no scanned network is active. |
| `AudioRequest` | Nine `u64` fields at offsets 0–64 in declaration order (`version`, `operation`, `handle`, `format`, `buffer`, `frames`, `volume`, `state`, `reserved`); size/alignment 72/8. Used by call 136. |
| `AudioFormat` | Four `u64` fields at offsets 0–24 (`sample_rate`, `channels`, `bits_per_sample`, `channel_order`); size/alignment 32/8. |
| `AudioStreamState` | Thirteen `u64` fields at offsets 0–96 in declaration order; size/alignment 104/8. Used by audio open/configure/status. |
| `AudioMix` | `format:AudioFormat@0`, `volume:u64@32`, `reserved:u64@40`; size/alignment 48/8. |
| `AudioTiming` | Four `u64` fields at offsets 0–24 (`sample_rate`, `frames`, `start_us`, `duration_us`); size/alignment 32/8. |

Shared compile-time assertions in `abi.rs` and `audio_abi.rs` check these sizes, alignments, and field offsets on every target. The 64-bit counters therefore cannot be truncated by a 32-bit target.

## Audio contract

Call 136 uses the versioned records above. `AudioFormat` describes signed little-endian PCM samples with 8, 16, 24, or 32 bits per sample, 1–8 channels, and a sample rate from 1 to 384,000 Hz. `channel_order` contains one four-bit channel identifier per channel, starting at the least significant nibble; identifiers 0–7 are left, right, center, LFE, surround left, surround right, side left, and side right. Unused nibbles and duplicate identifiers are invalid. A frame contains `channels * bits_per_sample / 8` bytes.

The operations are open, configure, write, start, pause, resume, drain, stop, close, status, and set volume. A stream starts in `AUDIO_STATE_READY`, can run, pause, resume, drain, stop, and close; invalid transitions return `AudioError::InvalidState` (`-7`). `AUDIO_VOLUME_UNITY` is 65,536; volume is limited to 0–65,536. Mixing uses signed 16-bit samples, scales with 64-bit intermediate arithmetic, and saturates at the signed 16-bit limits. `AudioStreamState` reports queued and consumed frames plus underrun and overrun counters. Its `error` field contains a signed `AudioError` code in two's-complement `u64` representation.

The shared playback core in [`audio.rs`](../kernel/shared/src/audio.rs) owns bounded kernel buffers. Each stream has a fixed capacity of at most 65,536 frames; a write is limited to that many whole frames and must fit the stream's frame size and the caller's readable buffer. The buffer never grows beyond its capacity. Writes are nonblocking: if fewer frames fit than requested, the kernel accepts the available prefix, returns its frame count, and increments `overruns` by the rejected remainder. If no frame fits, it returns `AudioError::Busy` (`-5`) and counts all requested frames as overruns. A zero-length write returns `0`.

When a running stream has no queued frame at a device period, the backend should output silence for that period and increment `underruns`; it should not stop the stream. `AUDIO_STATE_DRAINING` rejects writes and becomes `AUDIO_STATE_READY` when the queue is empty. `AUDIO_STOP` can interrupt draining and produces `AUDIO_STATE_STOPPED`. The shared core implements and tests these rules; target-specific playback drivers are not included.

A target can register one kernel playback backend with `register_backend`. Its `poll` callback receives a consistent snapshot of the active streams and may call `consume` for a listed handle. The callback runs without the stream-table lock and with interrupts restored to the caller's state; it must be bounded and nonblocking. Reentrant polling and backend removal during the callback return `Busy`. A handle closed or released during the callback is rejected by `consume`; consumption also returns `Busy` while a writer is active. No target currently registers a backend, so the syscall behavior remains `DeviceUnavailable` until a playback driver is added.

A stream handle belongs to the process that opened it. When that process exits, is killed, or faults, the core stops its streams, discards their queued frames, releases their bounded buffers, and invalidates their handles. The shared stream table and process cleanup are implemented, but no target playback driver consumes the queues yet. Capture, Bluetooth, HDMI audio, headset detection, DSP/ASRC/EQ, and runtime driver replacement are outside this contract.

### User-space broker increment

The unmerged `audio-service` increment uses the named-service transport with a versioned 96-byte request and 128-byte response. PCM writes are split into whole-frame chunks of at most 4,000 payload bytes. The kernel assigns handles and obtains the caller PID from message metadata; ordinary user calls and ordinary registration of the reserved name `audio-service` are rejected. The service uses `register_module` and the normal heartbeat protocol.

The service has eight fixed stream slots with 256 frames each and supports the same PCM formats and lifecycle rules as the shared core. The PC disk manifest contains `/bin/audio-service` and current/fallback module files, but does not enable the module in `modules.yml` by default. Production targets do not yet provide a checked device-period consumption path for service-owned streams, so `service_audio_available()` is false and service audio returns `DeviceUnavailable` rather than leaving queues undrained. Kernel backend streams remain separate.

Client process cleanup queues handle-specific closes without waiting for process exit; service retirement invalidates service-owned kernel streams. If cleanup cannot be queued, the kernel invalidates the service streams conservatively. No module pointer, DMA mapping, or ring-0 callback is exposed. ARM/tablet image integration, QEMU playback, physical hardware playback, and a production consumption backend remain unimplemented and untested.

### Audio test tone

The PC disk manifest also builds `/bin/audio-tone`. It generates three seconds of 440 Hz stereo signed 16-bit PCM at 48,000 Hz, with both the sample amplitude and SDK volume reduced to one quarter. It handles partial writes and reports device, format, buffer, and stream-state errors. Without a registered playback backend it reports `DeviceUnavailable`; no audible output is claimed. ARM/tablet build integration and physical playback validation remain separate work.

## Direct traps, entry stubs, and 64-bit assumptions

This is an inventory of what programs depend on for each processor.

| Location | Dependency and open work |
| --- | --- |
| [SDK traps](../programs/sdk/src/target.rs) | The only application trap site. Inline assembly is selected per architecture: `int 0x80` on [x86-64](../programs/sdk/src/target_x86_64.rs) and `svc #0` on [ARM](../programs/sdk/src/target_arm.rs). Raw values use the target word width. |
| [SDK entry](../programs/sdk/src/entry.asm) | NASM `[bits 64]`, fixed `RSP = 0x800000`, and `int 0x80` after `app_main`. On ARM the start code is in [target_arm.rs](../programs/sdk/src/target_arm.rs), and the kernel sets the stack. |
| [`mrustc` generated code](../programs/mrustc/src/compiler.rs) | Emits ELF64/x86-64 headers, 64-bit addresses/lengths, `MOV r64, imm64`, and raw `CD 80` trap/exit bytes. This is generated application code, so it does not appear as an inline-asm site. |
| [SDK ELF validator](../programs/sdk/validate_elf.py) | Accepts only ELF64, little-endian x86-64 (`EM_X86_64 = 62`) with 64-byte headers and 56-byte program headers. Programs for ARM are checked only by the [kernel's loader](../kernel/shared/src/elf.rs). |
| [Application linker script](../programs/sdk/linker.ld) | Every image starts at `0x400000`, with the stack top at `0x800000`. [ARM has its own script](../programs/sdk/linker_arm.ld), which puts code and data on separate pages. |
| [Process API return types](../programs/sdk/src/lib.rs) | Public wrappers and several applications use `u64`/`i64` for descriptors, PIDs, terminal IDs, and results. The SDK converts them at the target boundary. |

Every program uses the SDK's traps, entry stub and linker script; `check_syscall_abi.py` fails if a program adds its own inline assembly. [`sdk::raw`](../programs/sdk/src/raw.rs) passes caller-supplied addresses unchanged so that [parent](programs/parent.md) and [worker](programs/worker.md) can test pointer rejection. Kernel entry and dispatch assembly is intentionally outside this inventory.

## SDK coverage and verification

The SDK has wrappers for all 133 calls, also for those that the Pi does not answer yet. Call 23 remains available through its raw-buffer compatibility wrapper for older programs.

Run the host contract check from the repository root:

```sh
py tools/checks/pc/check_syscall_abi.py
```

It compares the complete contiguous syscall-number range and symbolic names and numbers in the kernel, SDK, and contract table, rejects duplicate or out-of-range numbers, and requires an SDK wrapper for every call and no inline assembly in programs. It does not execute syscalls.
