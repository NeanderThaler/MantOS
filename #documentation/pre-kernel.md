# Pre-kernel and 32-bit intermediary

`boot/kernelCpp` is a **32-bit C++ intermediary/pre-kernel** and **one-way loader** for the **64-bit Rust kernel** in `kernel/x64/`. It is **not the runtime kernel**. The pre-kernel prepares the CPU and loads the Rust image; after the handoff it does not return or provide the runtime kernel's scheduler, filesystem, module manager, or driver registry.

## Boot handoff

```mermaid
flowchart LR
    BIOS["BIOS"] --> S1["BIOS stage 1<br/>MBR 0x7C00"]
    S1 -->|"loads BOOT2.SYS"| S2["BIOS stage 2<br/>0xA000"]
    S2 -->|"loads KERNEL.SYS"| PM["Protected-mode stub<br/>0xB000"]
    PM -->|"32-bit protected mode"| PK["kernelCPP pre-kernel<br/>0xB200"]
    PK -->|"FAT32 + SHA-256; paging + long mode"| RK["64-bit Rust kernel<br/>_start at 0x100000"]
```

1. Stage 1 loads stage 2. Stage 2 collects the BIOS E820 memory map and loads the root `KERNEL.SYS` at `0xB000`. That file contains the protected-mode stub and the flat 32-bit pre-kernel. The raw Rust kernel image is stored in `/MantOS/kernel/current` or `/MantOS/kernel/fallback`.
2. The protected-mode stub enters 32-bit protected mode and transfers control to the pre-kernel entry at `0xB200`.
3. [kernel_entry.asm](../boot/kernelCpp/kernel_entry.asm) clears the pre-kernel BSS, sets `ESP` to `0x00300000`, and calls the C++ `kernel_main()` function. The pre-kernel image and BSS must end below `0x70000`, before the initial page tables.
4. The C++ `kernel_main()` writes the serial diagnostic word `0xDDD0`, mounts the first FAT32 partition, and reads `current` with its `set.yml`. It checks sizes, cluster bounds, loops, file size, SHA-256, and the image-end magic. A damaged or missing set selects `fallback` with a screen and serial message. If both fail, it tries the legacy LBA 1 image only when its magic is valid. The selected set is stored at `0x9004` and printed by the 64-bit kernel. The image is loaded directly at `0x100000`; the E820 map must cover its actual size and the boot stack reservation. Graphics, paging, and the long-mode handoff follow. A total failure writes `0xDDD1` and stops with a message.
5. [Loader64.cpp](../boot/kernelCpp/Loader64.cpp) builds identity mappings for the first 64 MiB using page tables beginning at `0x70000`. [long_mode.asm](../boot/kernelCpp/long_mode.asm) installs a 64-bit GDT, enables PAE and paging, and jumps to the Rust `_start` entry at `0x100000`.
6. The Rust [entry.asm](../kernel/x64/src/arch/x86_64/entry.asm) sets `RSP` to `0x300000` and calls the Rust `kernel_main()` in [main.rs](../kernel/x64/src/main.rs). The pre-kernel does not resume.

## Legacy C++ components

The following source belongs to the pre-kernel or its legacy support code. It must not be confused with the Rust runtime kernel's components.

| Component | Role and status |
| --- | --- |
| [Kernel.cpp](../boot/kernelCpp/Kernel.cpp) and [Kernel.h](../boot/kernelCpp/Kernel.h) | Legacy C++ `Kernel` singleton and object initialization. The current `kernel_main()` loader path does not construct a `Kernel` or call `Kernel::init()`. |
| [KernelShell.cpp](../boot/kernelCpp/KernelShell.cpp) | Legacy C++ `K>` shell and command processing. The current runtime shell is [kernel/x64/src/shell.rs](../kernel/x64/src/shell.rs). |
| [MemoryManager.cpp](../boot/kernelCpp/MemoryManager.cpp) and [libc/mem.cpp](../boot/kernelCpp/libc/mem.cpp) | Legacy bump allocator and freestanding memory helpers. These are not the Rust kernel's allocator. |
| [Timer.cpp](../boot/kernelCpp/Timer.cpp) | Legacy PIT driver at approximately 10 kHz with busy-wait `sleep`. The Rust kernel has a separate 100 Hz timer driver. |
| [drivers/](../boot/kernelCpp/drivers/) | Legacy C++ `Screen`, `Keyboard`, `Serialport`, and `Disk` drivers. The loader uses disk, serial, and graphics support during handoff; these are not the Rust runtime drivers. |
| [cpu/](../boot/kernelCpp/cpu/) | Legacy 32-bit GDT/IDT, interrupt dispatch, and port-I/O helpers. The Rust kernel has separate 64-bit interrupt and driver implementations. |
| [libc/](../boot/kernelCpp/libc/) | Freestanding memory, string, formatting, and C++ runtime helpers. This is not a hosted libc or the Rust kernel runtime. |
| [Graphics.cpp](../boot/kernelCpp/Graphics.cpp) | Pre-kernel QEMU DISPI probe and graphics-information handoff at `0x8000`. |

## Legacy C++ object model and initialization

These details describe the older C++ object model, not the current runtime kernel. The [`Kernel`](../boot/kernelCpp/Kernel.h) object owned `Keyboard`, `Screen`, `InterruptHandler`, `DescriptorTable`, `SerialPort`, `Timer`, and `Disk` members. Its constructor stored the singleton instance and called `init()`.

The older [`Kernel::init()`](../boot/kernelCpp/Kernel.cpp) sequence was:

| Step | Legacy subsystem | Action |
| --- | --- | --- |
| 1 | Screen | Registered the `Screen` instance |
| 2 | Serial port | Initialized COM1 |
| 3 | Descriptor table | Stored the screen pointer |
| 4 | GDT | Installed null, kernel, and user descriptors |
| 5 | IDT | Created exception/IRQ gates, remapped the PIC, and loaded the IDT |
| 6 | Interrupt handler | Registered the singleton and executed `sti` |
| 7 | Interrupt policy | Cleared the handler ignore flag |
| 8 | Timer | Registered IRQ0 and programmed the PIT |
| 9 | Keyboard | Registered the IRQ1 callback |
| 10 | Logo and diagnostics | Printed the logo and reinitialized the serial port |
| 11 | Boot device | Checked the saved BIOS drive and exercised the disk read path |
| 12 | Exceptions | Executed `int 3` and `int 4` as diagnostic instructions |
| 13 | Shell | Created the shell, connected it to the keyboard, and ran `meminfo` |
| 14 | Idle | Entered `while (true);` |

The legacy `KernelShell` implemented `IKeyHandler`, used a 65-byte command buffer and the `K>` prompt, and supported `cls` and `meminfo`. The legacy freestanding C++ runtime mapped `operator new`/`operator new[]` to `calloc()` and `operator delete`/`operator delete[]` to the no-op `free()`; exceptions and RTTI were disabled by compiler flags.

The legacy `Timer` registered an IRQ0 callback at approximately 10,000 ticks per second. `Timer::sleep(ms)` busy-waited for approximately `ms * 10` ticks rather than yielding the CPU. This object model is retained for source reference only; the current `kernel_main()` loader path does not call it.

## Memory and allocator role

Stage 2 saves the E820 records at `0x94000` and `0x94004`. The legacy `MemoryManager::printMemoryInfo()` reads and displays them. The legacy allocator starts its `freeaddress` counter at `0x200000`, rounds requests up to 4 KiB units, and advances the counter; `malloc()` and `calloc()` use it, while `free()` does not reclaim memory. It is not a general-purpose heap or page allocator.

The current loader does not initialize this legacy allocator. The Rust kernel has separate process-memory code in [process/allocator.rs](../kernel/x64/src/process/allocator.rs) and [shared pages](../kernel/shared/src/pages.rs), which consumes the E820 map for process slots and page mapping. See the [process plan](process.md) for the runtime memory model.

## Related documentation

- [Boot process and disk layout](boot.md)
- [64-bit Rust kernel](kernel.md)
- [Drivers](drivers.md)
- [Architecture](architecture.md)
- [Architecture](architecture.md)
