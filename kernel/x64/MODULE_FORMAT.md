# MantOS module ABI and format

## Scope

- Target architecture: x86-64 only.
- ABI version: 1.
- Module format version: 1.
- Modules are freestanding and use the C ABI.
- Integers and the module header use little-endian byte order.
- The C declarations are in [module_abi.h](include/mantos/module_abi.h). The Rust example is in [module.rs](../../modules/example/module.rs).
- See the [Module ABI guide](../../%23documentation/module-abi.md) for complete layouts, entry-point signatures, return codes, and safety limitations.

## Module header

The loader reads a 36-byte header at the start of the module image. Offsets are relative to the start of the module image.

| Offset | Size | Field | Required value or meaning |
| --- | --- | --- | --- |
| 0 | 4 | `magic` | `0x4D414E53` |
| 4 | 2 | `format_version` | `1` |
| 6 | 2 | `abi_version` | `1` |
| 8 | 4 | `architecture` | `0x3864` for x86-64 |
| 12 | 4 | `flags` | Reserved; must be zero initially |
| 16 | 4 | `init_offset` | Offset of the module init function |
| 20 | 4 | `exit_offset` | Offset of the module exit function |
| 24 | 4 | `code_size` | Size of the code section |
| 28 | 4 | `data_size` | Size of the data section |
| 32 | 4 | `relocation_count` | Number of relocation records |

The loader rejects invalid magic, versions, architecture, nonzero flags, zero `code_size`, overflowing or truncated images, and out-of-range entry offsets before calling module code.

Entry-point validation checks only that each offset is at least 36 and less than the validated image size. The init and exit offsets need not be distinct or point into the code section. The validator does not verify position independence or instruction validity.

The current loader accepts position-independent modules with `relocation_count = 0`; nonzero relocation counts are rejected, and no relocation records are applied. Module images are copied, including their header, to one of four 64 KiB slots with bases `0x600000 + slot * 0x10000` for slots 0 through 3. Entry offsets are relative to the start of the copied image.

## Context and exports

The init and exit functions receive a pointer to a `MantosModuleContext`. The context contains the ABI version, flags, a 64-bit kernel export-table address, and an opaque 64-bit user-data value.

The export table currently provides addresses for port I/O, serial output, allocation, memory mapping, and driver registration. `alloc` and `map_memory` are stubs that currently return `0`; `free` is a no-op. They do not provide working allocation, memory mapping, or isolation. Addresses are stored as 64-bit values so the layout is independent of pointer size. Its `size` field lets a module detect an older or smaller table.

The example module's `mantos_module_init` returns `0` on success and implements these checks:

- `-1`: null context
- `-2`: context ABI version mismatch
- `-3`: null export table
- `-4`: export table ABI version mismatch
- `-5`: export table is too small

These `-1` through `-5` values are the example module's own validation results, not a general loader contract or image-validation errors. Other init implementations may use different status conventions. The low-level loader returns the init function's `i32` result unchanged; image-validation and module-manager API errors are separate.

## Lifecycle

1. Validate the module header, sizes, and entry-offset ranges.
2. Copy the validated image into a fixed kernel slot.
3. Require position-independent code with `relocation_count = 0`.
4. Create the context and kernel export table.
5. Call the init function with the context.
6. Call the exit function during unload after drivers and users have been released.

## Driver registration

`register_driver` in the export table has the signature `(name: *const u8, operations: *const u8) -> i32`. The name is a NUL-terminated UTF-8 string. The operations pointer refers to the C-compatible `MantosDriverOperations` table declared in `module_abi.h`; the loader forwards it to the driver registry without validating or translating the callback table:

| Offset | Field | Meaning |
| --- | --- | --- |
| 0 | `abi_version: u32` | Must be `1` |
| 4 | `size: u32` | Must be at least 48 |
| 8 | `open: u64` | Optional operation pointer |
| 16 | `close: u64` | Optional unload callback |
| 24 | `read: u64` | Optional operation pointer |
| 32 | `write: u64` | Optional operation pointer |
| 40 | `ioctl: u64` | Optional operation pointer |

The kernel tracks module ownership, driver users, and active interrupt handlers. Unload fails while either count is nonzero. Otherwise the kernel removes the driver registrations, calls the module exit function, and clears the module slot so stale operation pointers are not retained.

The `tools/make_example_module.py` and `tools/make_driver_module.py` scripts generate the PIC test images installed as `/modules/example.mod` and `/modules/driver.mod`.
