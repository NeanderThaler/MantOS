# MantOS project review

**Date:** 2026-12-22 · **Reviewed revision:** `2b38775` on `feature/msh-mcp-server`, plus the uncommitted ARM/logging work in the tree at that time.

> **Update, 2026-12-22:** findings 1 to 4 are fixed, and `make qemu-regression` covers them. Their descriptions record the original state. Findings 5 to 18 are open. Line links point to the revision that contains this file.

## Summary

MantOS is an ambitious and unusually well-tested hobby OS. Parsers, syscall pointer checks and the ARM drivers are careful, and every host test I ran passes. The serious problems are in kernel lifecycle and failure handling, which host tests do not reach.

The four most serious runtime problems are now fixed:

1. **CPU faults.** A null read in a user program reset the machine. Now only that process ends.
2. **Warm resets.** The kernel never cleared its BSS and crashed in a loop after a reset.
3. **Network services.** One idle client blocked the web server or telnet for everyone.
4. **Resource cleanup.** Sockets and terminals had no owner and leaked when a process ended.

**The biggest remaining gaps** are a system call that can freeze the machine (5), a fragile bootloader (6), and automation: there is no CI, and the Makefile can silently ship a stale kernel (7).

### How to read this

- **Reproduced**: observed in headless QEMU with a freshly built kernel on a throwaway disk copy.
- **By reading**: follows from the code; I did not trigger it.
- Findings are ordered by priority within each section. [Coverage and limits](#coverage-and-limits) lists what I did not read.

| # | Priority | Finding | Evidence | Status |
| --- | --- | --- | --- | --- |
| [1](#1-any-user-mode-fault-resets-the-machine) | **Critical** | Any user-mode CPU fault resets the machine | Reproduced | Fixed |
| [2](#2-the-kernel-does-not-survive-a-warm-reset) | **Critical** | Kernel does not survive a warm reset | Reproduced, fix verified | Fixed |
| [3](#3-one-client-can-block-a-network-service-permanently) | High | One client can block a network service, in some cases permanently | Partly reproduced | Fixed |
| [4](#4-sockets-and-terminals-have-no-owner-and-are-never-cleaned-up) | High | Sockets are unowned and racy; sockets and terminals leak on exit | By reading, then reproduced | Fixed |
| [5](#5-a-single-syscall-can-freeze-the-system) | High | One `SYS_MEMORY_MAP` call can freeze the system | By reading | Open |
| [6](#6-the-bootloader-only-works-under-favourable-conditions) | High | Bootloader breaks on fragmented files, larger offsets or a larger pre-kernel | By reading | Open |
| [7](#7-make-can-ship-a-stale-kernel) | High | `make` can ship a stale kernel | By reading | Open |
| [8](#8-telnet-gives-an-unauthenticated-shell) | High before leaving QEMU | Telnet gives an unauthenticated shell | Reproduced | Open |
| [9–18](#medium-priority) | Medium | Interrupt races, `waitall`, inverted mouse, TCP details and more | Mixed | Open |

## Critical

### 1. Any user-mode fault resets the machine

**Status: fixed.** See [Faults and panics](%23documentation/kernel.md#faults-and-panics).

[`idt::init`](kernel/x64/src/arch/x86_64/idt.rs#L87) installs gates only for the timer, keyboard, mouse, network IRQ and `int 0x80`. Vectors 0–31 are empty, so a page fault, invalid opcode or divide error escalates to a triple fault.

**Reproduced:** I replaced `/bin/hello` with a program that reads address 0 and ran it over telnet. QEMU logged `Triple fault` and exited. Every process and service was lost.

This also undermines the process isolation the rest of the kernel provides, and blocks the "a fault in one process does not terminate another" acceptance test in WP11.

**Fix**
- Add stubs for vectors 0–31, including those that push an error code. Give double fault its own IST stack; the [TSS](kernel/x64/src/arch/x86_64/user.rs) already has the fields.
- If the saved `CS` is ring 3, print the vector, `RIP`, `CR2` and PID to serial, then end that process with a distinct status.
- If it is ring 0, print the same and halt.
- Handle spurious IRQ 7 and 15 (vectors 39 and 47). They can occur even when masked, and currently hit empty gates.
- Make the [kernel panic handler](kernel/x64/src/fault.rs) print its message and location. It currently spins silently.

### 2. The kernel does not survive a warm reset

**Status: fixed.** `_start` clears BSS and the linker script checks the remaining stack space.

[`_start`](kernel/x64/src/arch/x86_64/entry.asm#L24) sets the stack and calls Rust without clearing BSS. The pre-kernel [loads exactly 128 KiB](boot/kernelCpp/Kernel.cpp#L27), up to `0x120000`, but BSS currently extends to `0x1b3834`. About 600 KiB of kernel state keeps whatever was in RAM. QEMU starts with zeroed RAM, which hides the bug on a cold boot.

**Reproduced:** after `system_reset` the kernel printed its memory checkpoint and triple-faulted, 142 times in about 40 seconds. It never reached the prompt.

**Fix verified in a copy:** with BSS cleared, the same reset reached `K>` with no triple faults and the web server answered again.

```asm
; linker.ld: .bss : { __bss_start = .; *(.bss .bss.*) *(COMMON) __bss_end = .; }
_start:
    cld
    mov rsp, 0x200000
    mov rdi, __bss_start        ; extern
    mov rcx, __bss_end          ; extern
    sub rcx, rdi
    xor eax, eax
    rep stosb
    call kernel_main
```

Also add a linker `ASSERT` that BSS ends well below the boot stack at `0x200000`. About 300 KiB remains, and nothing checks it.

## High priority

### 3. One client can block a network service permanently

**Status: fixed.** Listeners stay open and [`accept`](kernel/x64/src/net/mod.rs#L956) returns a new descriptor per client. Unacknowledged connections are reset after about 10 seconds, and both servers handle several clients at once with their own deadlines.

- **No backlog.** A SYN turns the *listening* socket itself into the connection. Until the server reopens a listener, other clients are ignored.
- **No timeouts.** [`retransmit`](kernel/x64/src/net/mod.rs#L482) retries forever. A client that sends a SYN and disappears leaves the socket in `SynReceived`, `accept` keeps returning "would block", and `close` refuses that state (since fixed).
- **Slots run out.** Clients that vanish during close leave sockets in `FinWait1` or `LastAck` indefinitely. (Now limited to 10 seconds by the fix for finding 4.) All services share four TCP slots.
- **Servers handle one client at a time** and wait without a deadline: `read_request` in the [web server](programs/webserver/src/main.rs) and the session loop in [telnetd](programs/telnetd/src/main.rs).

**Reproduced:** with one idle HTTP connection open, a second `GET /` got no answer in 8 seconds. A second telnet client also got nothing while the first was idle. The half-open and slot-exhaustion cases are by reading.

**Fix:** keep listeners separate from connections, with a small accept queue. Cap retransmissions, add handshake, idle and close timeouts, and allow `close` in every state. Add request deadlines in the servers.

### 4. Sockets and terminals have no owner and are never cleaned up

**Status: fixed.** The kernel also reaps processes whose parent has ended, which the original finding missed.

- **Allocation race.** [`socket_open`](kernel/x64/src/net/mod.rs#L909) returns the first `Closed` slot but does not reserve it. If the timer preempts `webserver` between `socket()` and `listen()`, `telnetd` can receive the same descriptor. Both start together at boot. UDP sockets already avoid this with `in_use`.
- **No ownership check.** Any process can read, write or close any descriptor.
- **No cleanup.** [`exit_active`](kernel/x64/src/process/mod.rs#L242) and [`kill`](kernel/x64/src/process/mod.rs#L339) release only graphics. A killed web server leaves its port listening on a dead socket. Testing later showed that this swallows one request per dead listener rather than blocking the port for good, as first written here. TCP `bind` does not reject duplicates.
- **Desktop shells.** Killing the desktop leaks its terminals ([four in total](kernel/x64/src/terminal.rs#L1)) and leaves its shells running. After that, new desktop shells cannot open.

**Fix:** store the owner PID in every socket and terminal, check it on each call, and add one `release_process_resources(pid)` used by exit, kill and the new fault handler.

### 5. A single syscall can freeze the system

[`anonymous::map`](kernel/x64/src/process/anonymous.rs#L296) accepts any length up to the 47-bit address space. [`range_is_free`](kernel/x64/src/process/anonymous.rs#L167) then checks it page by page with interrupts disabled. A 1 TiB request means about 268 million page-table walks before any memory is allocated. There is also no per-process limit, so one process can take all physical memory.

**Fix:** reject requests larger than the free page count before searching, skip whole empty table levels, and add a per-process quota.

### 6. The bootloader only works under favourable conditions

- **Fragmented `KERNEL.SYS`.** [Stage 2](boot/stage2/boot_stage2.asm#L214) detects the last cluster by reading the FAT entry *after* the current one. That works only for contiguous files. The README says it follows the FAT chain.
- **Files past 32 MiB.** Sector numbers are [16-bit](boot/stage1/boot_stage1.asm#L28) with no overflow check, on a 135 MB image. Each rebuild recopies the boot files, so a boot failure "after an unrelated build" is plausible.
- **Pre-kernel size.** `KERNEL.SYS` loads at `0xB000` through a 16-bit pointer, leaving 20,480 bytes. It is already 16,300 bytes, and nothing checks the limit.
- **E820 on some BIOSes.** The memory-map code is [entered with `jmp`](boot/stage2/boot_stage2.asm#L30) but its [carry-flag exits](boot/stage2/detect_memory.asm#L42) use `ret`, which pops a saved register as the return address. Carry is a legal way for a BIOS to end the list.
- **Segment registers.** Stage 1 never sets `DS` or `SS`.

**Fix:** use INT 13h extensions (`AH=42h`) with 32-bit LBAs, read the FAT entry for the *current* cluster, and add a Makefile size check for `kernel.sys`. The unused C++ kernel, shell, keyboard, timer and allocator are still linked into the pre-kernel; removing them would win back space.

### 7. `make` can ship a stale kernel

[`KERNEL64_RS_SOURCES`](Makefile#L16) omits `kernel/x64/src/program/*.rs`. After editing only the ELF loader, `make runMant` does not rebuild the kernel.

Related build problems:
- [`%.bin: %.asm`](Makefile#L308) ignores `%include` files, so changes to `disk.asm`, `gdt.asm` or `print.asm` do not rebuild the boot stages.
- [`copystuff`](Makefile#L235) hard-codes `/dev/loop40` and leaves it mounted if any copy fails, which breaks the next build.
- [`copyboot.py`](copyboot.py#L4) writes up to 512 bytes over sector 0. If stage 1 grows past 446 bytes, it overwrites the partition table. It is 405 bytes now.
- [`clean`](Makefile#L311) skips `desktop` and `demo`. [`run`](Makefile#L277) depends on a file no rule creates.
- Kernel and program builds omit `--locked`, unlike the ARM targets.

**Fix:** let Cargo decide what is stale by making those targets phony, which removes the source lists entirely. Replace the ten copied program rules with one pattern rule. Build the image with `mtools` or a small Python script so it no longer needs `sudo`.

### 8. Telnet gives an unauthenticated shell

Connecting to port 23 immediately returns a `mantos>` prompt that can read files and run programs. This is documented, and the Makefile forwards it only from `127.0.0.1`, so today's risk is low. It becomes serious on a bridged network or the Raspberry Pi.

**Fix:** do not start `telnetd` [automatically](kernel/x64/src/shell.rs#L89); make it opt-in through a config file. Require a password before any use outside QEMU. The [msh MCP plan](%23documentation/msh-mcp-plan.md) already treats authentication as a gate, and the same rule should apply here.

## Medium priority

**9. Critical sections are not compiler barriers.** [`interrupt_save`](kernel/x64/src/sched/mod.rs#L66), its [IDT twin](kernel/x64/src/arch/x86_64/idt.rs#L174) and the `mov cr3` blocks use `options(nomem)`. That tells the compiler it may move memory accesses across `cli`, `sti` and page-table switches. The code relies on these to protect `static mut` data. Remove `nomem` from them, and keep a single implementation. **Status: partly fixed.** The scheduler's pair no longer uses it; the IDT twin and the `mov cr3` blocks still do.

**10. `waitall` hangs the kernel shell.** [`waitall`](kernel/x64/src/process/mod.rs#L304) waits for every process, including the auto-started servers, which never exit. **Reproduced:** no prompt after 15 seconds. Wait only for the caller's children.

**11. The mouse is vertically inverted.** PS/2 reports upward movement as positive, but the desktop [adds `dy`](programs/desktop/src/desktop.rs#L295) to a downward screen axis. **Reproduced:** moving down 100 moved the cursor up 100 pixels. Negate it. **Status: fixed.**

**12. Large output disappears in desktop shells.** [Terminal writes](kernel/x64/src/arch/x86_64/terminal_syscall.rs#L43) over 2,048 bytes are rejected, and [`msh`](programs/msh/src/main.rs#L71) ignores the error. `cat` of a larger file prints nothing. Split writes into chunks. The editor also cannot work there, because [clear-screen and cursor calls](programs/msh/src/main.rs#L153) do nothing in a terminal; either support escape sequences or refuse to start. **Status: fixed.** Full terminals also make writers wait now, where they used to drop old output.

**13. TCP details**
- It advertises a [16 KiB window](kernel/x64/src/net/mod.rs#L336) but has a [4 KiB buffer](kernel/x64/src/net/mod.rs#L20). Excess data is dropped and must be resent. Advertise the free space.
- The [initial sequence number](kernel/x64/src/net/mod.rs#L629) is constant, which makes connections easier to spoof. Randomising it also requires fixing the [non-wrapping ACK comparison](kernel/x64/src/net/mod.rs#L403).
- The four-entry [ARP cache](kernel/x64/src/net/mod.rs#L251) never evicts and [learns from every IP packet](kernel/x64/src/net/mod.rs#L843). Four other hosts can fill it before the gateway is learned.

**14. The E1000 driver writes a device-owned register.** [`complete_transmits`](kernel/x64/src/drivers/e1000.rs#L547) writes the transmit head on every poll. The hardware owns that register while transmission is enabled. QEMU tolerates it; real hardware may drop or resend frames. Delete the write.

**15. Everything busy-waits.** There is no sleep or blocking-read syscall. Programs can read a 100 Hz tick count only through the process snapshot. The kernel shell spins, and the servers and desktop loop on `yield`, so the CPU never idles and the idle figure in `top` means little. Add a sleep call first, then blocking `accept`, `recv` and keyboard reads using the existing `block_current`/`wake`. **Status: fixed** with one call, `SYS_WAIT_EVENT`, that sleeps until any event or a time limit. An idle system now uses 2–5% of a host core in QEMU instead of 100%.

**16. File API and FAT32 limits**
- [`SYS_FS_READ`](kernel/x64/src/arch/x86_64/fs_syscall.rs#L125) takes no buffer size and assumes 64 KiB. The [`worker`](programs/worker/src/main.rs) test passed a 64-byte buffer (since fixed), which was safe only because `hello.txt` is 24 bytes. Files over 64 KiB cannot be read at all. Add `open`/`read`/`seek`/`close` with explicit lengths.
- Disk I/O runs with interrupts off and without a FAT cache. [`validate_chain`](kernel/x64/src/fs/fat32.rs#L1038) rereads FAT sectors up to three times per cluster. Even one cached FAT sector would help considerably.
- New files get [lowercase short names](kernel/shared/src/lfn.rs#L251), which FAT does not allow, and a unit test locks that in. Free-space information (FSInfo) is never updated. Full directories [cannot grow](kernel/x64/src/fs/fat32.rs#L445). There is no delete, rename or mkdir.
- The [ATA driver](kernel/x64/src/drivers/ata.rs#L89) does not check the device-fault bit, so some failed writes can look successful.

**17. Memory protection is incomplete.** User pages are all writable and executable, ELF segment permissions are ignored, and the [16 KiB kernel stacks](kernel/x64/src/sched/mod.rs#L12) sit next to each other without guard pages. Once fault handling exists, add guard pages first, then NX and read-only code.

**18. Leaving the desktop does not restore text mode.** [`release_graphics`](kernel/x64/src/drivers/framebuffer.rs#L755) clears the owner but never disables the graphics mode, so the `K>` shell stays invisible. **Status: fixed**, tested with QEMU's display adapter only.

**Smaller items**
- [Serial output](kernel/x64/src/drivers/serial.rs#L14) never waits for the transmitter, so real hardware will lose log bytes.
- `wait` returns exit status and error codes in the same number: `exit(-4)` looks like "process not found".
- The [documentation viewer](%23documentation/viewer/docs_service.py#L447) serves `.rs`, `.json`, `.toml` and `.yaml` as downloads rather than text.

## Raspberry Pi port

This is the most careful code in the repository: bounded polling everywhere, strict USB and device-tree validation, explicit "storage may have changed" write errors, and documentation that separates simulation from hardware evidence. I found no confirmed defect in the driver files I read. Points to settle before real hardware:

- **SD clock.** [`SdHost::initialize`](kernel/arm/rust/src/sdhost.rs#L204) ends with the divider at 0, the fastest setting, but card identification needs 400 kHz or less. There is no API to set it, so the caller must reprogram the clock after initialisation. The uncommitted SD work adds `set_clock_divider`.
- **No read/write recovery.** After a failed transfer the controller can stay busy until it is fully reinitialised. Define that recovery path.
- **Append cost.** [`append_result`](kernel/arm/rust/src/fat32.rs#L265) copies the whole file on every append. That is good for rollback, but logging one record at a time costs quadratic writes and card wear. The new preallocated log avoids this; use it for diagnostics.
- **Diverging copies.** All ten user programs now build on the SDK and type-check for ARMv6, but the kernels still differ. The PC and ARM FAT32 drivers are separate implementations with different append behaviour, while `lfn.rs` is shared since 2026-12-22. Moving one FAT32 version into `kernel/shared` as well fits the "one MantOS" goal, and is cheaper before writes are enabled on the Pi.

**Strategy:** native Pi Ethernet is blocked on an observation method, and WP09–WP11 will inherit any weakness of the PC kernel. With findings 1–4 fixed, finding 5 is the last one I would close before adding new ARM features.

## Tests, automation and repository

| Suite | Result |
| --- | --- |
| Shared library | 51 passed |
| Kernel | 190 passed (some run twice through `include!`) |
| Programs and SDK | 92 passed |
| QEMU regression (`make qemu-regression`) | 4 checks passed |
| ARM crate, including uncommitted work | 207 passed at review time, not rerun |
| Python tools, SDK validator, docs viewer | 155 passed at review time; only the 11 viewer tests rerun |
| Syscall ABI check, documentation links | Passed |

The gap was integration testing. The regression tool now covers a faulting process, idle clients, a killed service and a warm reset, but it only runs by hand.

- **Add CI.** There is none. Run the suites above on every push, then a headless QEMU boot. The WSL install here has no `cc`, so `cargo test` fails with the documented command; the already installed `x86_64-unknown-linux-musl` target with `rust-lld` works.
- **Extend the QEMU regression.** `waitall`, the desktop, disk writes and vanishing network peers are still tested only by hand or not at all.
- **Commit in smaller steps.** About 3,000 changed lines plus some 35 new files, mostly the ARM logging work, are still uncommitted. `master` is more than 20 commits behind this branch.
- **Clean the root folder.** Untracked images, screenshots and logs sit beside source. The `.deb` file is only 1,232 bytes, so it is probably a failed download. Move run output to an ignored `build/` folder. Once no agent is active, `git gc` should reclaim much of the roughly 108 MB of loose objects.
- **Add `.gitattributes`** with `*.sh text eol=lf`. With `core.autocrlf=true`, a fresh Windows clone gives `run.sh` CRLF endings, which breaks it in WSL.
- **Pin the PC toolchain** with `rust-toolchain.toml`, as the ARM build already does.
- **Add a licence.** Without one, others cannot legally reuse the code.
- **Remove dead code:** `kernel/x64/src/program/loader.rs`, the old boot and C files listed in the README, and the duplicate `path.rs` in `telnetd`. This would also clear many of the kernel's 26 build warnings, which currently hide new ones.

**Secrets:** `.env` is ignored and does not appear in Git history. The Pi helper refuses unknown host keys and deletes its temporary password file. An SSH key would remove the need for a stored password.

## Documentation

The documentation is extensive and candid about evidence, but it has drifted from the code:

| Where | Says | Actually |
| --- | --- | --- |
| [README](README.md#L32) | Shell has `cls` and `meminfo` | The Rust shell has neither |
| [README](README.md#L43) | Prints `Unknown Command: <command>` | Prints `Unknown command` |
| [README](README.md#L182), [kernel.md](%23documentation/kernel.md#L66) | A general page allocator is future work | `process/physical.rs` implements one |
| [implementation.md](%23documentation/implementation.md#L66) | Paging is not used | The 64-bit kernel depends on it |
| [kernel.md](%23documentation/kernel.md#L18) | Disk setup comes before network and interrupts | The order is reversed |

The statement about exception stubs, which hid finding 1, is corrected. Split `implementation.md` into pre-kernel and kernel sections, and keep status and test counts in one place.

## What is done well

- **User pointers are checked properly.** The kernel validates the range and walks the page tables, page by page, before every copy.
- **Input parsing is defensive.** ELF, module, FAT32, IPv4/UDP and device-tree parsers use checked arithmetic and reject malformed input.
- **File overwrites are ordered safely.** New data is written before the directory entry changes, and failure injection covers rollback.
- **Filesystem locking is simple and sound** for a single CPU: one guard that disables preemption.
- **ABI drift is caught early** by compile-time layout assertions and a script comparing kernel, SDK and documentation.
- **Evidence is honest.** Simulated, Linux-assisted and physical results are never mixed.

## Suggested order

Done: findings 1 to 4, the printing panic handler, and the fault, reset and idle-client tests.

1. **Close the last freeze:** finding 5, then 9 and 10.
2. **Trust the build:** finding 7, then CI with the QEMU regression.
3. **Quick wins at any time:** mouse direction (11), terminal chunking (12), the E1000 write (14), text-mode restore (18), and the README corrections.
4. **Make networking dependable:** findings 8 and 13, plus sleep and blocking calls (15).
5. **Harden the base:** bootloader (6), file API (16), memory protection (17).
6. **Resume the Pi runtime** on a shared FAT32, scheduler and resource model.

## Coverage and limits

**Read closely:** boot stages, the pre-kernel loader path, kernel architecture, scheduler, process, program and module code, most kernel drivers, FAT32 and networking, the SDK library, `webserver`, `telnetd`, `msh`, the editor, the compiler, the main desktop files, the ARM USB, Ethernet, SD-host, board and FAT32 code, the Makefile, the docs viewer and the Pi SSH helper.

**Only skimmed or not read:** `top`, `demo`, the desktop compositor, keyboard layouts, parts of `kernel/shared/`, the ARM card and partition parsers, most Python tools and their tests, and the longer planning documents. Treat these as unreviewed.

**Not tested:** real PC hardware, the Raspberry Pi (never contacted), GDB, and the ARM firmware build and simulator. ARM host tests ran in a copy whose manifest was changed to skip the firmware build script. The runtime tests used QEMU without KVM, with the current kernel and the program binaries already on `mantos-demo-test.img`.

The fixes for findings 1 to 4 were tested in QEMU only, not on real hardware.
