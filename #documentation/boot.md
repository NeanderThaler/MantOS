# Boot process and disk layout

## Boot sequence

```mermaid
sequenceDiagram
    participant BIOS
    participant MBR as Stage 1 MBR
    participant S1 as Stage 1 continuation
    participant S2 as Stage 2
    participant PM as Protected-mode stub
    participant PK as C++ pre-kernel
    participant RK as 64-bit Rust kernel
    BIOS->>MBR: Load sector 0 at 0x7C00
    MBR->>S1: Read eight sectors before FAT32
    S1->>S2: Load BOOT2.SYS at 0xA000
    S2->>PM: Load KERNEL.SYS at 0xB000
    PM->>PK: Enter protected mode
    PK->>PK: Verify current, then fallback
    PK->>RK: Enter long mode at 0x100000
```

## Disk layout

The raw image has an MBR partition table and a FAT32 partition starting at sector 2048 in newly created images. `BOOT2.SYS` and `KERNEL.SYS` are in the partition root. `/MantOS/kernel/current` and `/MantOS/kernel/fallback` contain the 64-bit kernel image and its `set.yml` list. Updates use `/next`, `a`–`d`, and the checksummed `/MantOS/kernel/boot.st8` record to rotate complete sets without renaming folders.

Stage 1 code is limited to 446 bytes in sector 0. The partition table begins at byte 446. An eight-sector continuation immediately before the FAT32 partition is loaded at `0xC000`. The installer rejects partitions without this space. The legacy recovery slot at LBA 1 is unchanged.

Use `tools/make_disk.py` for disposable images. Tests do not write the owner’s `mantoshdd.img`.

## MBR and FAT32 host tool

For a complete MantOS installation use [tools/make_disk.py](../tools/make_disk.py) or `make copystuff`; they install the boot files, programs, and kernel sets. [tools/disk_image.py](../tools/disk_image.py) is a lower-level raw-image tool for partition operations and formatting an existing partition. `format-fat32` erases that partition's existing files and does **not** install a bootloader or MantOS kernel sets. Use it only on a disposable image or a partition whose contents you intend to erase.

The 64-bit kernel separately exposes its block-device-based MBR API in [mbr.rs](../kernel/x64/src/drivers/mbr.rs). The tool accesses raw images directly with Python's standard library; it does not invoke shell partition commands, loop devices, or mounts.

```bash
python3 tools/disk_image.py list mantoshdd.img
python3 tools/disk_image.py create mantoshdd.img 1 0x83 4096 2048
python3 tools/disk_image.py resize mantoshdd.img 1 4096
python3 tools/disk_image.py delete mantoshdd.img 1
python3 tools/disk_image.py format-fat32 mantoshdd.img 0
```

Indices 0–3 select primary MBR slots. Types 0x05, 0x0f, 0x85, and the GPT protective type 0xee are rejected. Mutations validate the image bounds, MBR LBA range, overlaps, slot state, and signature before writing sector 0. Resizing changes only the partition entry's sector count; the start LBA remains unchanged. It does not resize, move, or reformat an existing filesystem.

`format-fat32` requires an existing primary partition of type 0x0b or 0x0c and never modifies the MBR. It writes a 512-byte-sector FAT32 BPB, backup boot sector, FSInfo sectors, two FATs, and an empty root cluster. A standards-compliant FAT32 volume needs at least 65,525 data clusters, so smaller partitions are rejected rather than producing FAT12/16 or an invalid FAT32 layout. Use `--sectors-per-cluster` to select an explicit power of two from 1 through 128. Partition and filesystem changes must be made while the image is not mounted or in use.

Run the focused host tests with:

```bash
cd kernel/x64 && cargo test --target x86_64-unknown-linux-gnu --test mbr
cd ../.. && python3 -m unittest tools.disk_image_test -v
```

## Stage 1

The MBR and continuation use INT 13h AH=41h to check extended reads and AH=42h with a disk address packet. They keep the BIOS drive number from DL, retry a failed read three times with a reset, and use at most 127 sectors per call without crossing a 64 KiB border. Missing extensions and failed reads produce a message.

The continuation reads the FAT32 BPB, finds `BOOT2.SYS`, and follows its cluster chain into `0xA000`. It supports multi-sector root directories and clusters of multiple sectors. Geometry, FAT capacity, cluster numbers, chain length, loops, file size, and end-of-chain are checked. A bad chain ends with `stage 1 FAT32 error`.

## Stage 2

Stage 2 is limited to 4,096 bytes. It sets all data segments and the stack, clears the direction flag, checks A20, and collects E820 records. If A20 is off, it tries the BIOS call, keyboard controller, and port 92h. Controller waits are bounded. `tools/pc_boot_qemu_test.py` starts with A20 off once for each of the three ways.

E820 accepts 20-byte and 24-byte entries. A set carry flag (that answer holds no entry) or `EBX=0` ends the list. Zero-length and short entries are skipped. At most 128 records are saved. The count is at `0x94000`; fixed 24-byte records start at `0x94004`.

Stage 2 follows the `KERNEL.SYS` cluster chain into `0xB000`. It checks the complete chain, including extra clusters after the declared file size. Errors produce `stage2 FAT32 error`.

## Protected mode and pre-kernel

The protected-mode stub is one sector. It loads the boot GDT, enters 32-bit protected mode, sets all segment registers, and updates the stack with interrupts disabled. `kernel_entry.asm` sets `ESP` to `0x03000000`, clears BSS, and calls the C++ `kernel_main()`. The E820 check reserves the 128 KiB stack below that top.

The pre-kernel reads kernel sets through its ATA/IDE driver first. It supports 64-bit LBAs and loads up to 40 MiB at `0x100000`. It validates list size, file size, cluster bounds, loops, SHA-256, and the image-end magic. It tries the recorded active set, a staged update once, then `fallback`, then the legacy recovery image. A running or rolled-back trial starts the previous active set and reports the recovery.

If ATA/IDE has no valid kernel set, the pre-kernel tries the BIOS disk with INT 13h AH=42h. A short real-mode thunk uses the BIOS drive number, bounded retries, and a bounce buffer below 1 MiB. It restores the protected-mode descriptors, segments, stack, and interrupts before returning. The BIOS path reads the same FAT32 and kernel-set files as ATA/IDE.

For a BIOS boot, `next` is ignored because the BIOS-selected trial record cannot be persisted by the pre-kernel. The pre-kernel copies the used part of the partition into RAM. It finds the highest used FAT32 cluster, includes the FAT and reserved sectors, and copies at most 1 GiB and half of the usable RAM. If memory allows, the RAM disk gets up to 64 MiB more for new files. The destination is checked against E820 and the boot reservations. The kernel receives the address, size, and first sector in a checked handoff at `0x9010`. The runtime kernel prefers native SATA/AHCI when available and uses this RAM disk only as a fallback; fallback changes are lost at restart. The copy prints progress dots on the serial port.

## Failure behavior

Boot failures stop with a clear message. A bad MBR, missing extended disk calls, failed retries, invalid FAT geometry, a missing file, a bad cluster, a loop, or a damaged chain does not return to the BIOS.

## Related files

- [Stage 1](../boot/stage1/): MBR, continuation, and extended disk reads.
- [Stage 2](../boot/stage2/): FAT32 loader, E820, A20, and protected-mode transition.
- [Pre-kernel](pre-kernel.md): C++ kernel-set loader and long-mode handoff.
- [Makefile](../Makefile): boot targets and fixed-size checks.
- [Image tools](../tools/make_disk.py): disposable image creation.
