# Module ABI

**Current status:** module format and ABI **version 1** are implemented for trusted **x86-64 ring-0 modules**. This is a custom module format, not ELF, and it is not a security or isolation boundary. There is no implemented ARMv6 module ABI.

The declarations are in [`module_abi.h`](../kernel/x64/include/mantos/module_abi.h). The implementation is in [`format.rs`](../kernel/x64/src/modules/format.rs), [`loader.rs`](../kernel/x64/src/modules/loader.rs), and [`registry.rs`](../kernel/x64/src/modules/registry.rs). The Rust example in [`modules/example/module.rs`](../modules/example/module.rs) demonstrates the layout and init checks.

## Trust model and scope

A loaded module is called directly by the kernel through C-ABI function pointers. Its export table exposes raw port I/O, serial output, allocation and memory-mapping entry points, and raw driver registration. The loader does not sandbox module code or translate these capabilities into checked requests.

The user-process [`int 0x80` syscall ABI](syscalls.md) is separate from this module ABI. Module export slots contain function addresses, not syscall numbers. In particular, the presence of a module export table does not make ring-0 module code safe to run as an untrusted user-space module.

## Image header, version 1

The image starts with a **36-byte** `MantosModuleInfo`/`ModuleInfo` header. All integer fields are little-endian. Offsets below are relative to the start of the image.

| Offset | Size | Type | Field | Required value or meaning |
| --- | ---: | --- | --- | --- |
| 0 | 4 | `u32` | `magic` | `0x4D414E53` (`MANTOS_MODULE_MAGIC`) |
| 4 | 2 | `u16` | `format_version` | `1` |
| 6 | 2 | `u16` | `abi_version` | `1` |
| 8 | 4 | `u32` | `architecture` | `0x3864` for x86-64 |
| 12 | 4 | `u32` | `flags` | Must be `0` in the current loader |
| 16 | 4 | `u32` | `init_offset` | Image-relative init entry offset |
| 20 | 4 | `u32` | `exit_offset` | Image-relative exit entry offset |
| 24 | 4 | `u32` | `code_size` | Code-section size; must be nonzero |
| 28 | 4 | `u32` | `data_size` | Data-section size; may be zero |
| 32 | 4 | `u32` | `relocation_count` | Must be `0` in the current loader |

The declared v1 header has size/alignment **36/4**. The validated image size is:

$$image\_size = 36 + code\_size + data\_size$$

The input must contain at least that many bytes. The loader copies exactly `image_size` bytes, including the header, into one of four 64 KiB slots. Slot bases are `0x600000 + slot * 0x10000`, with slot numbers 0 through 3; an image larger than 65,536 bytes is rejected. Trailing bytes beyond `image_size` are not copied.

Entry offsets must be at least 36 and less than `image_size`. The current validator does **not** require the two offsets to be distinct or to point into the code section. It also does not verify position independence. `relocation_count` must be zero and no relocation records are applied, so an image must be position-independent or otherwise use addresses suitable for its fixed load slot.

### Image validation and loader errors

These errors come from image validation or loading, not from the module's init function.

| Code | Meaning |
| ---: | --- |
| `-4` | Input is shorter than the 36-byte header |
| `-5` | Magic does not match |
| `-6` | Format version or ABI version does not match |
| `-7` | Architecture is not x86-64, or flags are nonzero |
| `-8` | `code_size` is zero or `relocation_count` is nonzero |
| `-9` | The image-size calculation overflows |
| `-10` | Declared image exceeds the input buffer or the 64 KiB slot stride |
| `-11` | An init/exit offset is below 36 or outside the validated image |

The low-level loader additionally returns `-1` for an invalid slot number, `-2` if no filesystem is available, and `-3` if reading the module file fails. Other errors are propagated from the table above. The module manager has separate path, slot, and driver-ownership status codes; those are manager API results rather than module ABI v1 results.

## `MantosModuleContext`

Both init and exit receive a pointer to a `MantosModuleContext`. The current layout is:

| Offset | Size | Type | Field | Current value/meaning |
| --- | ---: | --- | --- | --- |
| 0 | 4 | `u32` | `abi_version` | `1` |
| 4 | 4 | `u32` | `flags` | `0` |
| 8 | 8 | `u64` | `exports` | Address of the kernel-owned `MantosModuleExports` table |
| 16 | 8 | `u64` | `user_data` | `0`; opaque and currently unused by the loader |

Size/alignment is **24/8**. `exports` is a pointer value stored in a 64-bit integer, not an inline export table. The loader creates a fresh context for each init or exit call and sets `abi_version` to 1, `flags` to 0, and `user_data` to 0.

## `MantosModuleExports`

The export table has the following v1 layout:

| Offset | Size | Type | Field |
| --- | ---: | --- | --- |
| 0 | 4 | `u32` | `abi_version` |
| 4 | 4 | `u32` | `size` |
| 8 | 8 | `u64` | `outb` |
| 16 | 8 | `u64` | `inb` |
| 24 | 8 | `u64` | `alloc` |
| 32 | 8 | `u64` | `free` |
| 40 | 8 | `u64` | `serial_write` |
| 48 | 8 | `u64` | `map_memory` |
| 56 | 8 | `u64` | `register_driver` |

Size/alignment is **64/8**. The current kernel sets `abi_version` to 1 and `size` to 64. A module should check the context ABI version, non-null export pointer, export ABI version, and `size >= 64` before using the v1 fields. A larger `size` does not define additional v1 fields.

Each export is a 64-bit function address that the module casts to the appropriate C-ABI signature:

| Field | Current C-ABI signature | Current behavior and capability |
| --- | --- | --- |
| `outb` | `void (u16 port, u8 value)` | Raw byte write to an I/O port |
| `inb` | `u8 (u16 port)` | Raw byte read from an I/O port |
| `alloc` | `u64 (u64 size)` | Placeholder; currently returns `0` |
| `free` | `void (u64 address)` | Placeholder; currently does nothing |
| `serial_write` | `void (u8 value)` | Writes one byte to the serial port |
| `map_memory` | `u64 (u64 address, u64 size, u32 flags)` | Placeholder; currently returns `0` |
| `register_driver` | `i32 (const u8 *name, const u8 *operations)` | Registers raw driver operations with the active module as owner |

The placeholder allocation and mapping functions are not evidence of working allocation, mapping, or isolation. Raw port I/O and direct driver registration are privileged capabilities, not checked user-space services.

### Driver operations table

`register_driver` receives a pointer to the C-compatible `MantosDriverOperations` type declared in `module_abi.h`. Its declared v1 layout is:

| Offset | Size | Type | Field |
| --- | ---: | --- | --- |
| 0 | 4 | `u32` | `abi_version` |
| 4 | 4 | `u32` | `size` |
| 8 | 8 | `u64` | `open` |
| 16 | 8 | `u64` | `close` |
| 24 | 8 | `u64` | `read` |
| 32 | 8 | `u64` | `write` |
| 40 | 8 | `u64` | `ioctl` |

Size/alignment is **48/8**. The module loader forwards the operations pointer to the driver registry; it does not validate or translate the callback table in `loader.rs`. Callback pointers therefore remain direct kernel references and must not be treated as an isolation interface.

## Init and exit entry points

The header offsets are added to the copied image base to obtain the called addresses. Their current signatures are:

```text
init: extern "C" fn(*mut MantosModuleContext) -> i32
exit:  extern "C" fn(*mut MantosModuleContext)
```

Init is called after the image is copied. Its `i32` result is returned unchanged by the low-level loader; a nonzero result is a failure. Exit is called during the normal unload path after driver ownership has been released successfully, and it has no return-value channel. The loader then clears the copied image and the manager clears the slot.

The Rust example implements these init-side checks and return codes:

| Code | Example init check |
| ---: | --- |
| `0` | Success |
| `-1` | Null context pointer |
| `-2` | Context ABI version is not 1 |
| `-3` | Context export pointer is null |
| `-4` | Export-table ABI version is not 1 |
| `-5` | Export-table `size` is less than 64 |

These `-1` through `-5` values are **the example module's own validation results**, not errors generated by the image validator. Other init implementations may use different status conventions. The example exit function returns no value.

The module manager has separate API results. `load` returns `-1` for an invalid path, `-2` for no free slot, and propagates image/loader errors. If init fails, successful owner cleanup makes it return `-3`; failed owner cleanup returns `-4` and leaves a reserved slot entry rather than propagating the init result. `unload` returns `-2` for an unknown path and `-3` when owner cleanup fails. `reload` propagates an unload error other than "not found"; otherwise it calls `load`. These registry results are not additional ABI v1 entry-point return codes.

## Safety limitations and future isolated modules

ABI version and size fields provide compatibility checks, not memory safety, privilege separation, or fault containment. The current module loader and export ABI provide no private module address space, user/supervisor transition, checked syscall broker, watchdog, resource quota, automatic crash recovery, or DMA/IOMMU policy. Direct port I/O, raw memory-mapping entry points, and driver callback pointers must not be exposed to untrusted code.

Future isolated or user-space modules require a new checked interface and lifecycle design: private address spaces with supervisor-only kernel mappings, no raw port I/O or direct ring-0 callbacks, kernel-owned service endpoints and interrupt brokers, validated buffers and capabilities, resource limits, fault/watchdog termination and cleanup, and validated DMA mappings with an IOMMU where required. See the proposed [runtime module updates and rollback plan](runtime-module-updates.md).

## ARMv6 status

The current `architecture` value `0x3864`, entry convention, and export layouts are x86-64-only. The proposed ARMv6 user ABI described in [Syscalls](syscalls.md) is not implemented and does not imply ARMv6 module support. A future ARMv6 module format must define its own architecture identifier, image layout, entry convention, pointer width, and checked service interface rather than silently reusing this x86-64 ABI.
