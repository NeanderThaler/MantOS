# Pre-kernel and 32-bit intermediary



`boot/kernelCpp` is a **32-bit C++ pre-kernel** and one-way loader for the **64-bit Rust kernel**. It is not the runtime kernel. After loading the selected image, it prepares paging and enters long mode; it does not return.



## Boot handoff



```mermaid

flowchart LR

    BIOS["BIOS"] --> S1["Stage 1 MBR and continuation"]

    S1 -->|"BOOT2.SYS"| S2["Stage 2"]

    S2 -->|"KERNEL.SYS"| PM["Protected-mode stub"]

    PM --> PK["32-bit C++ pre-kernel"]

    PK -->|"FAT32 + SHA-256; paging + long mode"| RK["64-bit Rust kernel at 0x100000"]

```



1. Stage 1 loads `BOOT2.SYS` with extended BIOS disk reads and a checked FAT32 chain.

2. Stage 2 collects E820, enables A20, and loads the root `KERNEL.SYS` at `0xB000`.

3. The one-sector stub enters 32-bit protected mode. `kernel_entry.asm` sets `ESP` to `0x03000000`, clears BSS, and calls `kernel_main()`.

4. The pre-kernel mounts the first FAT32 partition through its ATA/IDE driver. It resolves long or short names case-insensitively and follows checked cluster chains.

5. It reads `current/set.yml` and `current/kernel.sys`, checks sizes, bounds, loops, SHA-256, and the image-end magic. A damaged or missing current set selects `fallback`. If both fail, it tries the legacy LBA 1 image only when its magic is valid.

6. The selected 64-bit image is loaded at `0x100000`, with room for 40 MiB. The E820 map must show all of these 40 MiB as free, and the 128 KiB boot stack reservation at `0x02FE0000`–`0x03000000`.

7. `Loader64.cpp` builds identity mappings for the first 64 MiB. `long_mode.asm` enters 64-bit mode and jumps to the Rust `_start` entry.



The selected set is passed in the boot word at `0x9004`. A total failure writes `0xDDD1` and stops with a message.



## Linked source set



The Makefile lists the C++ sources explicitly. `kernel.map` records the result. The current link contains:



- `BootMemory.cpp`, `Fat32.cpp`, `KernelSet.cpp`, and `Sha256.cpp` for boot data and kernel-set validation.

- `Kernel.cpp` for `kernel_main()` and set selection.

- `Loader64.cpp` and `long_mode.asm` for the long-mode handoff.

- `Graphics.cpp` for the QEMU DISPI probe.

- `drivers/Disk.cpp`, `drivers/Screen.cpp`, `drivers/Serialport.cpp`, and `cpu/ports.cpp` for the loader’s hardware access.



The old `Kernel` object, shell, keyboard IRQ driver, timer, descriptor table, interrupt dispatcher, bump allocator, legacy formatting/string code, `kernelold.*`, `hdd.*`, and old boot-sector examples are not linked. They were removed after the map and reduced image size were checked. Used loader, FAT32, disk, screen, serial, graphics, and port-I/O code remains.



## Memory map



- E820 count: `0x94000`, as a 16-bit value.

- E820 entries: `0x94004`, fixed 24-byte records, at most 128 entries.

- Initial page tables: `0x70000` through the tables used by `Loader64.cpp`.

- Pre-kernel and BSS: below `0x70000`.

- Selected 64-bit image: `0x100000`, maximum 40 MiB.

- Pre-kernel stack: `0x02FE0000`–`0x03000000`, growing down from the top.

- Selected-set word: `0x9004`.



The Rust kernel has separate runtime memory, filesystem, interrupt, and driver code. USB flash boot is outside this task; if the BIOS stages load a USB disk, the ATA-only pre-kernel cannot mount it and reports that no valid kernel is available.



## Related documentation



- [Boot process and disk layout](boot.md)

- [64-bit Rust kernel](kernel.md)

- [Drivers](drivers.md)

- [Architecture](architecture.md)
