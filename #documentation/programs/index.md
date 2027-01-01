# MantOS programs

This section documents the source directories in [programs/](../../programs/). The application directories produce user-mode executables; `sdk`, `gui`, `desktop-common` and `settings` are shared libraries, and `sdk` also contains build-time validation tools.

## Program guides

| Program | Purpose | Guide |
| --- | --- | --- |
| `desktop` | Separate user-mode graphical desktop and test window manager | [Desktop](desktop.md) |
| `calculator` | Graphical decimal calculator hosted in a desktop window | [Calculator](calculator.md) |
| `taskmanager` | Graphical process list and confirmed termination | [Task Manager](taskmanager.md) |
| `control-panel` | Read-only settings catalog with search and categories | [Control Panel](control-panel.md) |
| `notepad` | UTF-8 text editor with a read-only Markdown preview | [Notepad](notepad.md) |
| `explorer` | Graphical folder navigation and read-only file preview | [File Explorer](explorer.md) |
| `desktop-common` | Shared path, file-list and desktop drawing helpers | [File Explorer](explorer.md#shared-implementation) |
| `gui` | Shared no_std drawing canvas and desktop/application protocol | [GUI toolkit](gui.md) |
| `hello` | Minimal SDK example application | [Hello](hello.md) |
| `msh` | User-mode shell, filesystem commands, process launching, and console editor | [MantOS Shell](msh.md) |
| `parent` | Process creation, waiting, and error-handling test application | [Parent process test](parent.md) |
| `worker` | Private-memory, filesystem, scheduling, and exit-status test process | [Worker process test](worker.md) |
| `messages` | Named-service echo, crash checks, shared pages, and measurements | [Messages](messages.md) |
| `audio-service` | Kernel-mediated user-space audio broker and mixer | [Audio broker](../syscalls.md#user-space-broker-increment) |
| `audio-tone` | Generated low-volume PCM test tone | [Audio test tone](../syscalls.md#audio-test-tone) |
| `testmodule` | Current/fallback service and deliberate crash, hang, end, and never-ready modes | [Test module](testmodule.md) |
| `top` | Process list, termination, memory, and CPU monitor | [Process monitor](top.md) |
| `status` | System status on a small display, for the Raspberry Pi and the PC | [Status display](status.md) |
| `console` | Full-screen shell terminal for the Raspberry Pi and the PC | [Console](console.md) |
| `load` | Keeps the processor busy for a test | [Status display](status.md#load) |
| `demo` | Standalone visual dynamic-memory and multitasking benchmark | [Memory Lab](demo.md) |
| `webserver` | Static HTTP server process for the QEMU e1000 network path | [Webserver](webserver.md) |
| `reverseproxy` | Local TLS 1.3 reverse proxy for the webserver | [Reverse proxy](reverseproxy.md) |
| `fileserver` | Authenticated HTTP upload/download server | [Fileserver](fileserver.md) |
| `telnetd` | Password-protected remote shell server for the QEMU e1000 network path | [Telnetd](telnetd.md) |
| `passwd` | Set or change the system network password | [Passwd](passwd.md) |
| `tunnel` | Offers a port of MantOS on an SSH server | [Tunnel](tunnel.md) |
| `nslookup` | DNS A-record lookup with an optional server address | [nslookup](nslookup.md) |
| `ping` | ICMP echo requests with reply and loss statistics | [ping](ping.md) |
| `fetch` | HTTP downloads to the console or a file | [fetch](fetch.md) |
| `mrustc` | Self-hosted Rust-subset compiler and ELF64 generator | [mrustc](mrustc.md) |
| `sdk` | Shared Rust syscall wrappers, startup code, linker script, and ELF validator | [User-program SDK](sdk.md) |

The [Makefile](../../Makefile) builds the applications and installs them into `/bin` in the FAT32 disk image. The SDK is a path dependency rather than a separate disk executable. See the [executables and user-program ABI plan](../executables.md) for the executable format and [processes and multithreading plan](../process.md) for process lifecycle details.
