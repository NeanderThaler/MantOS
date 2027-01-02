# Program modules and fallback

A module is an ordinary ELF program that offers one named service. The kernel starts it with the module name as its only argument. It must register that service and report readiness within five seconds, then report `alive` at least every five seconds. A service can wait for requests with a 400-tick receive timeout and call `alive` after each timeout.

## Files and configuration

`/MantOS/conf/modules.yml` contains a YAML list using service names (`a-z`, `0-9`, and `-`):

```yaml
modules:
  - test-module
```

Without this file there are no modules. A malformed file is logged and ignored. Programs are read from `/MantOS/kernel/current/NAME` and `/MantOS/kernel/fallback/NAME`. A fallback is copied into allocator-owned kernel pages at boot, once, so recovery does not need the disk. If only one version exists, that version is used.

`mantos_sdk::module::reload()` reloads this file through syscall 82 operation 4. A null or empty path selects `/MantOS/conf/modules.yml`; the only accepted nonempty path is exactly `/MantOS/conf/modules.yml`. Every other path is rejected with `Error::InvalidArgument` before the file is read. The complete candidate must contain one `modules` list and pass the same name, duplicate and size checks as boot. A failed reload leaves the manager and processes unchanged. A valid reload starts added modules, stops removed modules, and keeps the process, state, deadlines and cached fallback of unchanged entries. It does not rewrite current or fallback files.

## Writing a module

Use `mantos_sdk::service::Service::register_module("name")` instead of `Service::register`. The helper registers the service and reports ready. In the receive loop, use a finite timeout and call `service.alive()` after timeouts and requests. The test program in [`programs/testmodule`](programs/testmodule.md) answers `version` with `current` or `fallback`; its `crash`, `hang`, and `end` requests exercise recovery. The module name `never-ready` demonstrates a start that never becomes ready.

## A USB device for a module (PC)

`/MantOS/conf/devices.yml` gives one USB device, by its vendor and product numbers, to a module:

```yaml
wifi: usb 057c:8602
```

The module reaches it with [call 138](syscalls.md#usb-devices-for-modules-pc), wrapped by `mantos_sdk::usb::Device`. The kernel reads the file when it takes over the USB controller; a change needs a restart or a `kernel reload`. A file which is malformed or names more than one device is logged and ignored. While there is an entry, the kernel drives no USB device of its own beside keyboards, mice and storage, so its Wi-Fi driver does not start, also if the entry names another device. The AVM stick is still switched out of its storage mode; the entry names the number it has after that.

The module opens the device after it has reported ready. When its process ends, crashes or is replaced, the kernel stops the transfers, waits until the controller has released them, wipes the buffers and frees them; the next `open` resets the port first. Without that confirmation the device is not used again until a restart. Unplugging makes the calls answer "gone"; open again after it is plugged in, at any root port. A replacement candidate can open the device only once the old process has ended.

**Any program may replace a module** with `module replace NAME PATH` and so take over its device, and what is given to the module afterwards, such as a password. The kernel has no permissions yet, and any program can already reload the kernel.

The test module answers `usb-open`, `usb-control`, `usb-send`, `usb-listen`, `usb-receive`, `usb-reset` and `usb-close` when `devices.yml` gives a device to `test-module`; [the regression](../tools/qemu/qemu_regression.py) does that with QEMU's `usb-serial`.

## Commands and recovery

- `module` lists name, state, version, PID, failures, and elapsed ticks.
- `module start NAME` starts a configured module.
- `module stop NAME` stops it and prevents automatic restart.
- `module replace NAME PATH` starts a candidate beside the running program. The old service remains visible until the candidate is ready, then the registry switches in one step and the old process is ended. A candidate that fails before readiness leaves the old program running.

A crash, fault, end, missing readiness, or missing heartbeat ends the process and starts its fallback. Three failures within 60 seconds leave the module off. The manager has no dedicated thread: the PC kernel shell and the ARM system loop poll deadlines and bound their own waits. Scheduler holds keep manager state consistent while allowing clock and driver interrupts; they never sleep or end the held thread. Disk reads and program loading use the same interrupt-on hold mechanism as `runtime::start`.

A module cannot stop, replace or remove itself through `module control`; those requests return `Busy`. Ordinary programs cannot register a name configured in `modules.yml`.

The PC and the emulated Pi test image include `test-module`. The normal Pi image does not include the test files.

## Host-side Pi kernel-set layout

[tools/pi/pi_kernel_layout.py](../tools/pi/pi_kernel_layout.py) builds and verifies
current and fallback sets entirely in memory. Each set contains `kernel.sys`,
the PC-compatible four-field `set.yml`, a deterministic `modules.yml`, and the
module files. The module manifest records the set version and every module's
size and SHA-256; verification rejects missing, extra, resized or damaged
files. `disk_files` maps the verified bytes to absolute `/MantOS/kernel/...`
paths. `tools/pi/pi_kernel_install.py` adapts those verified bytes to an injected
byte-disk with `is_directory`, `mkdir`, `read`, `write`, `delete` and `rmdir`.
Its planner can keep the supplied fallback or rotate a valid existing current
into fallback; missing current uses the supplied fallback. Before writing, it
snapshots every target path. A failed write or readback triggers best-effort
restoration in reverse order and removal of newly created files/directories.
Rollback failures are reported as incomplete; this is not an atomic transaction,
and power loss can still leave a partial target. The mock tests use no mtools or
real disk. The installer deliberately does not implement boot.st8 slot transitions
or mtools; a concrete disk adapter and its QEMU validation remain separate from
the Pi RAM image integration.

[tools/pi/pi_kernel_slots.py](../tools/pi/pi_kernel_slots.py) provides the host-side
`boot.st8` planner using the existing `encode_state`/`decode_state` and
`FOLDERS` numbering. It covers STABLE→STAGED→RUNNING, commit rotation, rollback,
sequence wrapping, candidate allocation and invalid states. `SlotPlanner` only
reads and writes `boot.st8` through an injected disk; its tests use a mock and
check write/readback failures. It does not perform a real disk transaction or
replace the target kernel's boot logic. A concrete disk adapter and QEMU
validation remain required.

[tools/pi/pi_kernel_flow.py](../tools/pi/pi_kernel_flow.py) connects the installer and
slot planner through the same injected disk. `run` stages `next` and the
candidate slot, enters RUNNING and commits only after file/state readbacks.
Commit rotates the state's active/fallback slot numbers without moving the
existing current/fallback files. A separate rollback keeps slot files and
restores the active/fallback state. A failed state write produces no
confirmation and triggers compensation of file and state changes. Rollback and
readback errors remain visible; restoration checks the actual bytes after every
write, including compensation writes, and is best-effort rather than atomic. A
power loss can still leave a partial result. All integration tests use mocks,
not a real disk, mtools, QEMU or a target build.

[tools/pi/pi_kernel_build.py](../tools/pi/pi_kernel_build.py) plans the existing
`tools/build/arm_build.py --system` invocation and its `--test-modules` option.
`build_command` returns a command but does not execute it. Build products are
supplied as `(version, kernel path, {module name: path})` tuples to
`layout_from_artifacts`; `install_artifacts` reads and verifies those products
and passes both sets to `PiKernelInstaller` through the same injected disk as
the other planners. Tests use an injected artifact reader and mock disk, so no
cross-build, mtools, real disk, QEMU or hardware access occurs.

## Shared kernel-set consumption

[kernel/shared/src/kernel_sets.rs](../kernel/shared/src/kernel_sets.rs) provides
the target-independent `no_std` parser and verifier. `parse_set_manifest` and
`parse_modules_manifest` accept the existing PC four-field `set.yml` and the
canonical nested `modules.yml`. `load_set` checks the exact file set, matching
versions, declared sizes and SHA-256 checksums through an injected
`FileSystem`. `select_set` chooses `current` when its `set.yml` exists and uses
`fallback` only when the current directory is absent or empty; a partial or
damaged current set is an error, not a silent fallback. Fixed-size arrays keep the implementation allocation
free, and the tests use an in-memory mock filesystem. `read_bounded` and
`verify_file` stream through `read_range`, require a zero-length read at EOF, work without
`file_size` metadata, and handle empty files explicitly. `RamFileSystem` and
`WithMemoryFiles` tests cover the same behavior as the mock. The legacy
`OptionKernelSetFiles` compatibility adapter still cannot distinguish every I/O
error from a missing file. New target adapters can instead implement the small
`KernelSetFiles` trait and use `load_set_with` or `select_set_with`; these
`Result`-based functions preserve `NotFound` separately from `Io` without
changing the ARM boot path or `system.rs`. Host mocks cover missing files,
present files with read failures, EOF and empty files.
`RamKernelSetFiles` is a separate owning adapter for allocation-free RAM fixtures;
it uses `RamFileSystem`’s detailed `Result` errors and does not add another
implementation to the general `FileSystem` trait.

The shared `FileSystem` trait now has parallel `list_metadata_result`,
`read_range_result`, `file_size_result` and `is_directory_result` methods. They
preserve `NotFound`, `InvalidPath`, `NotDirectory`/`IsDirectory`,
`BufferTooSmall` and other `FileError` values through `RamFileSystem`,
`MemoryFiles`, `WithMemoryFiles`, `Option`, `WithMount` and the FAT/volume
backends, including mounted `dyn FileSystem` references. The existing
`Option`/`bool` methods remain compatibility wrappers. Legacy-only
implementations use conservative defaults and never invent `NotFound` from an
ambiguous `None` or `false`.

`FileSystemKernelSetFiles` adapts this result API to `KernelSetFiles` without
allocations. Allocation-free host tests cover missing files, wrong entry types,
invalid paths, injected read errors, EOF, empty files, `/tmp` kept files and
mount routing, plus real FAT32 device errors. Host tests connect the adapter
only to in-memory mocks; the ARM-only `select_pi_result` helper uses the same
adapter locally around the borrowed real `PiFiles`, without calling boot.

The target adapters in `kernel/arm/rust/src/usb_files.rs` (`Below`) and
`kernel/arm/rust/src/tab/storage.rs` (`Files`) delegate the four result methods
to their detailed Fat32/Volume APIs; their legacy methods remain compatibility
wrappers. The PC uses the shared `Fat32` directly, without an adapter. Host
tests of the shared FAT32 cover missing files versus injected I/O errors and
`/sd` mount routing. The USB
`Name` visibility stub and test-only legacy mocks still have only Option/bool
APIs. In particular, `Name::file_size_result` retains the conservative default
`Ok(None)` instead of inventing a detailed error; a real detailed `/usb` mount
adapter remains a blocker. No productive boot path was changed by these
adapter overrides.

[kernel/arm/rust/src/boot_selection.rs](../kernel/arm/rust/src/boot_selection.rs)
provides a small `BootTarget` interface that delegates selection to the shared
verifier. `ArmBootTarget<S>` adapts an injected `FileSystemSource`; on ARM its
`Pi` implementation delegates to the existing `Pi::files` access, which holds
the scheduler and starts no program. Host tests cover a successful mount, a
missing mount and read errors mapped to `SetError::Io`. The lightweight `Pi`
identity in `target.rs` also lets the host tests mount complete current and
fallback fixtures (kernel, both manifests and a module) and select through
`ArmBootTarget<Pi>`. The real ARM implementation remains restricted to
`PiFiles` and is target-checked without being linked or run.

`ResultFileSystemSource` and `select_result` additionally adapt a source whose
`KernelSetFiles` operations return detailed errors. Host mocks cover a missing
mount, missing files, existing files with read failures, EOF and empty files.
No `ResultFileSystemSource` implementation for the real `PiFiles` is provided:
that would violate the orphan rules. Instead, ARM-only `select_pi_result`
uses `Target::files` with a local `FileSystemKernelSetFiles(&mut PiFiles)` and
evaluates `select_set_with`; a missing mount maps to `Io`. This borrow-based
adapter is safe and does not start a program or change productive boot.
Host mock tests cover `NotFound`, `Io` and EOF. The shared result API and
detailed target adapters remove the old error-erasure blocker where a backend
provides one, but target-specific validation and a detailed replacement for
the `usb_files::Name` visibility stub remain. No productive ARM or PC boot path
is connected by this slice, and the mocks do not claim target validation.

[tools/pi/pi_kernel_fixture.py](../tools/pi/pi_kernel_fixture.py) deterministically
generates complete current/fallback sets and a checksummed `boot.st8`, either as
an in-memory file listing or as `kernel/arm/rust/src/kernel_fixture.rs`. That
Rust module is registered only with `cfg(test)` and is never part of the normal
ARM library or firmware. Its host test mounts the generated RAM image and checks
both `select` and `select_result` for current and fallback, including the
`boot.st8` bytes. `pi_kernel_fixture_test.py` also checks the same bytes through
the existing mock-disk installer and slot planner. The generator itself accesses
no mtools, disk, QEMU or hardware; the separate firmware check below is the only
QEMU run in this slice.

The separate crate in [kernel/arm/fixture](../kernel/arm/fixture/) contains the
only firmware entry and QEMU checker for this fixture slice. It reuses the
generated RAM image and the existing ARM boot/result selectors; its isolated
Cargo manifest, linker script and build script do not change normal targets.
The image initializes the real `process::mount`/`PiFiles` path with
`select_pi_result()` for current and fallback, then checks both generic result
adapters and the decoded `boot.st8`, preserving all five stages. It has no SD
card code, uses no disk or hardware, and does not start a program. Build and run
it from the repository root with:

```sh
python3 kernel/arm/fixture/build.py
python3 kernel/arm/fixture/check.py --image kernel/arm/fixture/target/mantos-pi-kernel-fixture.bin
```

The targeted `raspi1ap` run passed all five stages through the real
`process::mount`/`select_pi_result()` path as well as both generic result
adapters. Its command, QMP transcript, serial output, guest log and stderr are
retained in `kernel/arm/fixture/target/qemu/run.log`. This is an emulated
RAM-fixture check, not validation of a productive Pi boot path.

`system.rs` is deliberately unchanged: it mounts the RAM-only `FILES` image and,
with `test-modules`, only `testmodule` files below `current/fallback`. It has no
`kernel.sys`, `set.yml` or `modules.yml`, so immediately calling
`boot_selection::select` there would break the normal RAM boot. The isolated
fixture does not change that path or add productive RAM/SD boot support. Real
RAM/SD integration still requires a separate storage/boot adapter and validation.

The Pi image built with `--sd-modules` reads only the modules from the card, not a kernel set; see [Raspberry Pi](raspberry-pi.md#modules-from-the-sd-card). It does not use `boot.st8` or the selection above.

The shared selection logic is deliberately not wired into the ARM `system.rs`
boot path or the PC update path. The isolated fixture is the only QEMU-tested
path in this slice. The productive target blocker remains:
the Pi `mantos-system` image only reads [programs](raspberry-pi.md#programs-on-the-sd-card) from the SD card, and
`tools/build/arm_build.py` checks that it contains no code which writes it. Its `system.rs` embeds only the test modules below
`current/fallback` when `test-modules` is enabled; it does not consume the new
`kernel.sys`, `set.yml` or `modules.yml` files. A real SD installation therefore
still needs a target storage/boot adapter and QEMU validation, followed by an
approved board test. No target installation or boot support is claimed here.
