# Boot process and disk layout

## Boot sequence

```mermaid
sequenceDiagram
    participant BIOS
    participant S1 as BIOS stage 1
    participant S2 as BIOS stage 2
    participant PM as Protected-mode stub
    participant PK as kernelCPP pre-kernel
    participant RK as 64-bit Rust kernel
    BIOS->>S1: Load MBR at 0x7C00
    S1->>S2: Load BOOT2.SYS at 0xA000
    S2->>PM: Load KERNEL.SYS at 0xB000
    PM->>PM: Enter 32-bit protected mode
    PM->>PK: Call C++ kernel_main() at 0xB200
    PK->>PK: Read 1,024 sectors from LBA 1 to 0x100000
    PK->>PK: Prepare paging and enter long mode
    PK->>RK: Jump to Rust _start at 0x100000
    RK->>RK: Set RSP and call Rust kernel_main()
```

## Disk image contract

The current workflow expects a raw image named `mantoshdd.img` with this layout:

- A BIOS-compatible MBR partition table.
- An active (bootable) primary partition.
- The partition starts at sector 2048, which is byte offset 1,048,576.
- The partition contains a FAT32 filesystem.
- `BOOT2.SYS` and `KERNEL.SYS` are files in the FAT32 root directory.
- The first sector contains the stage 1 bootloader while retaining the partition table.

The Makefile's `copystuff` target mounts the partition using a loop-device offset of 1,048,576 bytes. `copyboot.py` then writes the assembled stage 1 bytes to sector 0.

## Stage 1: MBR loader

[Stage 1](../boot/stage1/boot_stage1.asm) is assembled with `org 0x7c00`, the conventional BIOS entry address. It performs these steps:

1. Sets a stack at `0x9000` and saves the BIOS boot drive in `0x9002`.
2. Reads sector 0 into the buffer at `0xA000`.
3. Checks the first MBR partition entry for the active flag `0x80`.
4. Reads the partition's starting LBA and loads its boot sector.
5. Reads FAT32 BPB values: sectors per cluster, reserved sectors, FAT count, bytes per sector, and sectors per FAT.
6. Searches directory entries for the 8.3 name `BOOT2.SYS`.
7. Reads 24 sectors into `0xA000` and jumps to stage 2.

Stage 1 uses BIOS INT 13 CHS reads. Its partition LBA handling is limited to the low 16 bits, and the `BOOT2.SYS` read is a fixed 24-sector operation rather than a complete file-size/FAT-chain implementation.

## Stage 2: memory map and boot-image loader

[Stage 2](../boot/stage2/boot_stage2.asm) is loaded at `0xA000`.

1. Prints a BIOS text-mode message.
2. Calls BIOS INT 15 E820 to collect memory regions. The 16-bit count is stored at `0x9100`; entries begin at `0x9104` and use 24-byte records. Pre-kernel and Rust kernel readers must load the count as `u16`; the following two bytes are padding, not part of the count.
3. Reads the MBR and partition boot sector again to recover the partition layout.
4. Searches the FAT32 root directory for `KERNEL.SYS`.
5. Reads the file's cluster data into `0xB000`, with code intended to follow subsequent FAT clusters.
6. Jumps to `0xB000`, where the protected-mode stub begins.

The FAT32 loading path is experimental. In particular, CHS geometry, 16-bit values, directory scanning, and cluster-chain handling should be reviewed before using the bootloader with large or differently formatted images.

## Protected-mode stub

`KERNEL.SYS` is the concatenation of `boot/stage2/bootkernel.bin` and the flat `kernel.bin`. The stub starts at `0xB000` and the 32-bit pre-kernel code starts at `0xB200`. The raw 64-bit Rust kernel image is written separately to LBA 1.

[bootkernel.asm](../boot/stage2/bootkernel.asm) and [switch_pm.asm](../boot/stage2/switch_pm.asm) perform the transition:

1. Disable interrupts with `cli`.
2. Load the boot-time GDT.
3. Set the protected-mode bit in `CR0`.
4. Far-jump to 32-bit code and load the data segment registers.
5. Call the protected-mode entry point.

The stub prints a protected-mode message through VGA memory and calls the pre-kernel entry at `0xB200`.

## Pre-kernel entry and one-way handoff

[kernel_entry.asm](../boot/kernelCpp/kernel_entry.asm) sets `ESP` to `0x00E00000` and calls the C++ `kernel_main()` function in the [kernelCPP pre-kernel](pre-kernel.md). The current function reads the raw 64-bit Rust kernel from LBA 1, prepares identity mappings, enters long mode, and jumps to the Rust `_start` entry at `0x100000`. It is a one-way handoff: the pre-kernel is not the runtime kernel and does not resume after the jump.

The Rust kernel later initializes its own 64-bit IDT and user-mode support. The legacy C++ GDT, IDT, drivers, shell, and allocator details are documented in the [pre-kernel guide](pre-kernel.md).

## Failure behavior

The bootloader contains explicit error paths for a missing active partition, an unreadable disk sector, and a missing boot file. These paths generally write a diagnostic value and enter an infinite loop rather than returning to the BIOS. The exact behavior depends on the stage and the failing operation.

## Related files

- [copyboot.py](../copyboot.py): writes stage 1 into the disk image.
- [Makefile](../Makefile): assembles, links, copies, and runs the image.
- [Pre-kernel and 32-bit intermediary](pre-kernel.md): C++ boot handoff, legacy drivers/libc, and allocator role.
- [64-bit Rust kernel](kernel.md): runtime entry and initialization.
- [Architecture](architecture.md): memory map and build pipeline.
- [Implemented features](implementation.md): runtime services and known limitations.
