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
5. It reads the selected slot's `set.yml` and `kernel.sys`, checks sizes, bounds, loops, SHA-256, and the image-end magic. `boot.st8` selects active, one staged candidate, or rollback; a damaged active set selects `fallback`. If ATA/IDE has no valid set, it tries the same files through the BIOS extended disk calls. BIOS boots ignore `next` because they cannot persist the record. A short real-mode thunk uses a bounce buffer below 1 MiB and restores the protected-mode state before returning.
6. The selected 64-bit image is loaded at `0x100000`, with room for 40 MiB. The E820 map must show all of these 40 MiB as free, and the 128 KiB boot stack reservation at `0x02FE0000`–`0x03000000`.
7. For a BIOS-selected kernel, the pre-kernel copies the used partition prefix into RAM. The highest used FAT32 cluster determines the copy size. It is limited to 1 GiB and half of the usable RAM, and must fit in E820 usable memory without overlapping boot data. The copy uses at most 127 sectors per BIOS call and prints progress dots.
8. `Loader64.cpp` builds identity mappings for the first 64 MiB. `long_mode.asm` enters 64-bit mode and jumps to the Rust `_start` entry. The Rust kernel selects a RAM block device when the handoff says so; otherwise it uses ATA/IDE.

The selected set and trial flag are passed in the boot word at `0x9004`; slot IDs 1/2 mean current/fallback and 3–6 mean a–d. A total failure writes `0xDDD1` and stops with a message. The RAM handoff at `0x9010` is 56 bytes: magic at offset 0, flags at 8, RAM address at 16, copied bytes at 24, first partition sector at 32, copied sectors at 40, and original partition sectors at 48. Flag 1 means a RAM disk. The kernel checks the magic, flags, overflow, sector counts, E820 range, and direct-map limit. RAM disk changes are lost at restart.

## Linked source set

The Makefile lists the C++ sources explicitly. `kernel.map` records the result. The current link contains:

- `BootMemory.cpp`, `Fat32.cpp`, `KernelSet.cpp`, and `Sha256.cpp` for boot data and kernel-set validation.
- `Kernel.cpp` for `kernel_main()` and set selection, and `KernelState.cpp` for the checksummed boot record.
- `Loader64.cpp` and `long_mode.asm` for the long-mode handoff.
- `Graphics.cpp` for the QEMU DISPI probe and the VESA BIOS mode.
- `drivers/Disk.cpp`, `drivers/Screen.cpp`, `drivers/Serialport.cpp`, and `cpu/ports.cpp` for the loader’s hardware access.

The old `Kernel` object, shell, keyboard IRQ driver, timer, descriptor table, interrupt dispatcher, bump allocator, legacy formatting/string code, `kernelold.*`, `hdd.*`, and old boot-sector examples are not linked. They were removed.

## Memory map

- E820 count: `0x94000`, as a 16-bit value.
- E820 entries: `0x94004`, fixed 24-byte records, at most 128 entries.
- Initial page tables: `0x70000` through the tables used by `Loader64.cpp`.
- Protected-mode entry and BIOS thunk: `0xB000`–`0x10000`; the entry is at `0xB200`.
- BIOS real-mode stub: linked at `0x10000`, copied to `0x6000`.
- Growing pre-kernel text, data and BSS: `0x10200` up to, but not including, `0x60000`.
- BIOS/VESA bounce buffer: `0x60000`; initial page tables remain at `0x70000`.
- Selected 64-bit image: `0x100000`, maximum 40 MiB.
- Pre-kernel stack: `0x02FE0000`–`0x03000000`, growing down from the top.
- Selected-set word: `0x9004`.
- RAM disk handoff: `0x9010` through `0x9047` (56 bytes).

The Rust kernel has separate runtime memory, filesystem, interrupt, and driver code. USB and SATA (AHCI) boots use the BIOS source and a RAM disk snapshot. The snapshot is reserved from the memory allocator, and the kernel warns that its changes are lost at restart.

## Related documentation

- [Boot process and disk layout](boot.md)
- [64-bit Rust kernel](kernel.md)
- [Drivers](drivers.md)
- [Architecture](architecture.md)
