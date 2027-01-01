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

Stage 1 code is limited to 446 bytes in sector 0. The partition table begins at byte 446. An eight-sector continuation immediately before the FAT32 partition is loaded at `0xC000`. The installer rejects partitions without this space. The legacy recovery slot starts at LBA 1 and holds a raw 64-bit kernel of at most 768 KiB; everything after the image in that area must be zero.

Use `tools/misc/make_disk.py` for disposable images. Its `--output` must be a regular image file, never a USB stick or other block device. It has no physical-device installation mode. The supported creation and update procedure for the repository's `mantoshdd.img` is in [Building and running](../README.md#building-and-running). Tests do not write the owner's `mantoshdd.img`.

## Safe first boot

From the repository root in WSL, create a new disposable image and start it in QEMU:

```sh
python3 tools/misc/make_disk.py --output target/first-boot.img
qemu-system-x86_64 -hda target/first-boot.img -serial file:serial.log
```

The generator builds the required inputs and creates a 64 MiB raw image without mounting it or requiring root. It refuses to replace an existing output unless `--force` is given. Keep `--output` on a regular file; do not substitute a device name.

## Real-PC readiness and safety

The repository records one real-PC run: an MSI B85 board started from a USB stick by the BIOS, with the text console, PS/2 keyboard, and network through a Realtek adapter. Changes were lost at restart. This single run is not validation of other PCs or of the features below.

| Feature | Evidence and limit |
| --- | --- |
| BIOS boot from USB | Recorded on the MSI B85 only |
| ATA/IDE disk access | QEMU only; physical-disk validation is pending |
| AHCI disk access | QEMU tested; physical-hardware operation is not validated |
| USB mass-storage writes | QEMU only |
| DISPI framebuffer graphics | QEMU only |

For any PC trial:

- Start with the disposable QEMU image above. A QEMU pass does not prove hardware support.
- Never select an internal data disk as the boot disk or write to it. Isolate internal data disks for a real-PC trial, or stop.
- Do not pass a block device to `make_disk.py --output`. The repository provides no supported USB flashing procedure; use an existing supported installation procedure if one is available, otherwise stop.
- Do not write under `/usb` or use `sata mount ... --rw` for a first trial. A BIOS boot uses a RAM-disk snapshot: changes to the snapshot are lost at restart and `next` is ignored, but writes under `/usb` go to the device itself.
- Treat features without recorded physical-hardware evidence as untested. Stop rather than retrying with different disks or changing the boot setup.

## Stage 1

The MBR and continuation use INT 13h AH=41h to check extended reads and AH=42h with a disk address packet. They keep the BIOS drive number from DL, retry a failed read three times with a reset, and use at most 127 sectors per call without crossing a 64 KiB border. Missing extensions and failed reads produce a message.

The continuation reads the FAT32 BPB, finds `BOOT2.SYS`, and follows its cluster chain into `0xA000`. It supports multi-sector root directories and clusters of multiple sectors. Geometry, FAT capacity, cluster numbers, chain length, loops, file size, and end-of-chain are checked. A bad chain ends with `stage 1 FAT32 error`.

## Stage 2

Stage 2 is limited to 4,096 bytes. It sets all data segments and the stack, clears the direction flag, checks A20, and collects E820 records. If A20 is off, it tries the BIOS call, keyboard controller, and port 92h. Controller waits are bounded. `tools/qemu/pc_boot_qemu_test.py` starts with A20 off once for each of the three ways.

E820 accepts 20-byte and 24-byte entries. A set carry flag (that answer holds no entry) or `EBX=0` ends the list. Zero-length and short entries are skipped. At most 128 records are saved. The count is at `0x94000`; fixed 24-byte records start at `0x94004`.

Stage 2 follows the `KERNEL.SYS` cluster chain into `0xB000`. The file limit is `0x55000` bytes, so the loaded image ends before the BIOS/VESA bounce buffer at `0x60000`. It checks the complete chain, including extra clusters after the declared file size. Errors produce `stage2 FAT32 error`.

## Protected mode and pre-kernel

The protected-mode stub is one sector. It loads the boot GDT, enters 32-bit protected mode, sets all segment registers, and updates the stack with interrupts disabled. The small entry and BIOS thunk stay at `0xB200`; the BIOS real-mode stub stays linked at `0x10000`. `kernel_entry.asm` sets `ESP` to `0x03000000`, clears BSS, and calls the C++ `kernel_main()`. The growing text, data and BSS start at `0x10200` and must end below the BIOS/VESA bounce buffer at `0x60000`. The E820 check reserves the 128 KiB stack below that top.

The pre-kernel reads kernel sets through its ATA/IDE driver first. It supports 64-bit LBAs and loads up to 40 MiB at `0x100000`. It validates list size, file size, cluster bounds, loops, SHA-256, and the image-end magic. It tries the recorded active set, a staged update once, then `fallback`, then the legacy recovery image. A running or rolled-back trial starts the previous active set and reports the recovery.

If ATA/IDE has no valid kernel set, the pre-kernel tries the BIOS disk with INT 13h AH=42h. A short real-mode thunk uses the BIOS drive number, bounded retries, and a bounce buffer below 1 MiB. It restores the protected-mode descriptors, segments, stack, and interrupts before returning. The BIOS path reads the same FAT32 and kernel-set files as ATA/IDE.

For a BIOS boot, `next` is ignored because the RAM snapshot cannot persist the trial record. The pre-kernel copies the used part of the partition into RAM. It finds the highest used FAT32 cluster, includes the FAT and reserved sectors, and copies at most 1 GiB and half of the usable RAM. If memory allows, the RAM disk gets up to 64 MiB more for new files. The destination is checked against E820 and the boot reservations. The kernel receives the address, size, and first sector in a checked handoff at `0x9010`. A RAM disk then provides the filesystem; its changes are lost at restart. The copy prints progress dots on the serial port.

## Failure behavior

Boot failures stop with a clear message. A bad MBR, missing extended disk calls, failed retries, invalid FAT geometry, a missing file, a bad cluster, a loop, or a damaged chain does not return to the BIOS.

## Related files

- [Stage 1](../boot/stage1/): MBR, continuation, and extended disk reads.
- [Stage 2](../boot/stage2/): FAT32 loader, E820, A20, and protected-mode transition.
- [Pre-kernel](pre-kernel.md): C++ kernel-set loader and long-mode handoff.
- [Makefile](../Makefile): boot targets and fixed-size checks.
- [Image tools](../tools/misc/make_disk.py): disposable image creation.
