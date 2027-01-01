#!/usr/bin/env python3
"""Exercise the MantOS BIOS USB installer on disposable two-partition images."""

import argparse
import hashlib
import shutil
import subprocess
import tempfile
from pathlib import Path

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kernel_set import DiskSets, STATE_PATH, STABLE, encode_state
from pc_boot_qemu_test import ROOT, wait_for_serial
from pc_usb_qemu_test import digest, exercise as shell, fixture, outside_p1


USB_PORT = 11
OLD_LOG = b"boot: memory checkpoint"
NEW_LOG = b"boot: usb update kernel"
BACKUP = "/MantOS/kernel/boot.prev"
DEPENDENCIES = ("/BOOT2.SYS", "/KERNEL.SYS", "/bin/msh", "/MantOS/kernel/current/kernel.sys",
                "/MantOS/kernel/current/set.yml", "/MantOS/kernel/fallback/kernel.sys",
                "/MantOS/kernel/fallback/set.yml")


def dependency_bytes(sets, directory):
    output = directory / "dependency"
    values = []
    for path in DEPENDENCIES:
        sets.copy_out(path, output)
        values.append(output.read_bytes())
        output.unlink()
    return values


def verify_unchanged(disk, directory, outside, dependencies):
    if outside_p1(disk) != outside or dependency_bytes(DiskSets(disk), directory) != dependencies:
        raise RuntimeError(f"MBR, boot gap, sibling partition, bootloader or old set changed in {disk.name}")


def wait_for_kernel(process, serial, selected, kernel_log, scenario, timeout):
    if kernel_log is None:
        wait_for_serial(serial, process, lambda log: (
            selected in log and b"boot: BIOS disk copied to RAM" in log
        ), scenario, timeout)
        try:
            wait_for_serial(serial, process, lambda log: b"K> " in log, "shell", 4)
        except TimeoutError:
            return
        raise RuntimeError(f"{scenario}: hanging candidate reached the shell")
    data = wait_for_serial(serial, process, lambda log: (
        b"boot: RAM disk changes are lost at restart" in log and b"K> " in log
    ), scenario, timeout)
    unwanted = OLD_LOG if kernel_log == NEW_LOG else NEW_LOG
    if selected not in data or kernel_log not in data or unwanted in data:
        raise RuntimeError(f"{scenario}: wrong kernel booted")


def boot(disk, directory, scenario, version, kernel_log, timeout):
    serial = directory / f"{scenario}.serial"
    command = [
        "qemu-system-x86_64", "-machine", "pc,accel=tcg", "-m", "256M",
        "-display", "none", "-monitor", "none", "-net", "none", "-no-reboot",
        "-serial", f"file:{serial}", "-device", "qemu-xhci,id=x,p2=15,p3=0",
        "-drive", f"file={disk},if=none,format=raw,id=boot",
        "-device", f"usb-storage,drive=boot,bus=x.0,port={USB_PORT},bootindex=1",
    ]
    with subprocess.Popen(command, cwd=ROOT, stdin=subprocess.DEVNULL) as process:
        try:
            wait_for_kernel(process, serial, f"boot: {version}".encode(), kernel_log, scenario, timeout)
        except Exception:
            if serial.exists():
                print(serial.read_text(errors="replace")[-4000:], flush=True)
            raise
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    print(f"PASS: {scenario}", flush=True)


def exercise(directory, timeout):
    old_kernel = ROOT / "kernel/x64/kernel64.bin"
    original = old_kernel.read_bytes()
    if len(OLD_LOG) != len(NEW_LOG) or original.count(OLD_LOG) != 1:
        raise RuntimeError("update the candidate marker for this kernel build")
    new_kernel = directory / "candidate.bin"
    replacement = original.replace(OLD_LOG, NEW_LOG)
    new_kernel.write_bytes(replacement)
    length = len(replacement)
    sha = hashlib.sha256(replacement).hexdigest()
    image = fixture(directory, "blank", [(1, 0x0c, b"boot"), (2, 0x0c, b"sibling")])
    with image.open("r+b") as stream:
        stream.seek(446)
        stream.write(b"\x80")
    disk = _prepare_x86_disk(image, old_kernel, directory, version="old")
    sets = DiskSets(disk)
    sets.mkdir("/bin")
    sets.copy_in(ROOT / "programs/msh/target/x86_64-unknown-none/release/msh", "/bin/msh")
    sets.write("fallback", old_kernel, "old-fallback")
    sets.copy_in(new_kernel, "/new.bin")
    bad = directory / "bad.bin"
    bad.write_bytes(replacement[:-1] + bytes([replacement[-1] ^ 1]))
    sets.copy_in(bad, "/bad.bin")
    unchanged = outside_p1(disk)
    initial = digest(disk)
    old_state = dict(sequence=0, active=0, fallback=1, candidate=3)
    dependencies = dependency_bytes(sets, directory)
    mount = "/usb/port11_1"
    stage = f"kernel usb-stage {mount} /new.bin {length} {sha}"
    publish = f"kernel usb-publish {mount} {length} {sha}"
    shell(directory, {USB_PORT: disk}, timeout, [
        (stage.replace("port11_1", "port11_2"), b"target does not uniquely match"),
        (stage.replace("new.bin", "bad.bin"), b"length or SHA-256 mismatch"),
        (stage.replace(str(length), str(length + 1), 1), b"length or SHA-256 mismatch"),
    ], usb_boot=USB_PORT)
    if digest(disk) != initial:
        raise RuntimeError("rejected updates changed disk")
    print("PASS: wrong partition, corrupt source and incorrect length rejected without writes", flush=True)

    clone = directory / "clone.img"
    shutil.copyfile(disk, clone)
    shell(directory, {USB_PORT: disk, 3: clone}, timeout, [
        (stage.replace("port11_1", "port3_1"), b"target does not uniquely match"),
    ], usb_boot=USB_PORT)
    if digest(disk) != initial or digest(clone) != initial:
        raise RuntimeError("ambiguous clone changed either image")
    print("PASS: simultaneously attached clone rejected without writes", flush=True)

    shell(directory, {USB_PORT: disk}, timeout, [(stage, b"USB kernel staged")], usb_boot=USB_PORT)
    if sets.exists(STATE_PATH):
        raise RuntimeError("staging published a selector")
    recovery = directory / "saved.st8"
    sets.copy_out(BACKUP, recovery)
    if recovery.read_bytes() != encode_state(**old_state):
        raise RuntimeError("wrong recovery selector saved for an absent selector")
    info, installed = sets.read("a", None)
    if info["sha256"] != sha or info["size"] != length or installed != replacement:
        raise RuntimeError("candidate set differs from the exact source")
    boot(disk, directory, "stop after staging", "current old", OLD_LOG, timeout)

    # Model damaged staged bytes. A valid readback is required on a second
    # invocation, not just at the original stage call.
    damaged = directory / "damaged.img"
    shutil.copyfile(disk, damaged)
    damaged_sets = DiskSets(damaged)
    damaged_sets.copy_in(bad, "/MantOS/kernel/a/kernel.sys")
    before = digest(damaged)
    shell(directory, {USB_PORT: damaged}, timeout, [(publish, b"length or SHA-256 mismatch")], usb_boot=USB_PORT)
    if digest(damaged) != before:
        raise RuntimeError("failed publication changed disk")
    boot(damaged, directory, "interrupted staging recovery", "current old", OLD_LOG, timeout)

    shell(directory, {USB_PORT: disk}, timeout, [(publish, b"USB kernel published")], usb_boot=USB_PORT)
    published = dict(sequence=1, active=3, fallback=0, candidate=4, trial=1)
    if sets.read_state() != published:
        raise RuntimeError("wrong selector was published")
    boot(disk, directory, "fresh VM boots exact candidate", "current installed", NEW_LOG, timeout)

    torn = bytearray(encode_state(**published))
    torn[32] ^= 1  # model a selector whose checksum does not survive publication
    record = directory / "torn.st8"
    record.write_bytes(torn)
    damaged_sets.copy_in(record, STATE_PATH)
    boot(damaged, directory, "simulated torn selector uses default", "current old", OLD_LOG, timeout)
    damaged_sets.copy_in(recovery, STATE_PATH)
    boot(damaged, directory, "restore invalid selector offline", "current old", OLD_LOG, timeout)

    # Roll back the first installation, then install a valid, deliberately
    # hanging kernel through the same MantOS commands with an existing selector.
    sets.copy_in(recovery, STATE_PATH)
    boot(disk, directory, "restore published selector offline", "current old", OLD_LOG, timeout)
    verify_unchanged(disk, directory, unchanged, dependencies)
    verify_unchanged(damaged, directory, unchanged, dependencies)
    disk = clone
    sets = DiskSets(disk)
    sets.copy_in(recovery, STATE_PATH)
    candidate = replacement
    end_offset = int.from_bytes(candidate[8:16], "little")
    if candidate[:5] != b"\xe9\x0b\0\0\0" or end_offset + 8 != len(candidate):
        raise RuntimeError("unexpected kernel entry header")
    hanging = candidate[:16] + b"\xeb\xfe" + candidate[18:]
    bad.write_bytes(hanging)
    sets.copy_in(bad, "/hang.bin")
    hanging_sha = hashlib.sha256(hanging).hexdigest()
    shell(directory, {USB_PORT: disk}, timeout, [
        (stage.replace("new.bin", "hang.bin").replace(sha, hanging_sha), b"USB kernel staged"),
        (publish.replace(sha, hanging_sha), b"USB kernel published"),
    ], usb_boot=USB_PORT)

    # A checksum-valid kernel that hangs is different from an invalid image.
    for attempt in (1, 2):
        boot(disk, directory, f"checksum-valid hang on fresh VM {attempt}",
             "current installed", None, timeout)
        if sets.read_state() != dict(published, trial=STABLE):
            raise RuntimeError("the hanging BIOS boot unexpectedly changed state")
    sets.copy_in(recovery, STATE_PATH)
    boot(disk, directory, "offline selector restore", "current old", OLD_LOG, timeout)
    verify_unchanged(disk, directory, unchanged, dependencies)
    print("PASS: MBR, boot gap, sibling partition, bootloader and old sets unchanged", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=float, default=45)
    args = parser.parse_args()
    subprocess.run(["make", "bootkernel", "kernel64_image", "msh_image"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="mantos-pc-usb-recovery-") as temporary:
        exercise(Path(temporary), args.timeout)


if __name__ == "__main__":
    main()
