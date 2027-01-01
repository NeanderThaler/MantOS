#!/usr/bin/env python3
"""Test an offline slot-a bootstrap and stage a synthetic payload into slot b."""

import argparse
import hashlib
from pathlib import Path
import struct
import subprocess
import tempfile

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _install_stage1, _install_stage2
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kernel_set import DiskSets, STATE_PATH, encode_state
from pc_boot_qemu_test import ROOT, FatImage, tool
from pc_usb_kernel_recovery_qemu_test import OLD_LOG, boot
from pc_usb_qemu_test import SECTORS, exercise, fixture


LBA = 2048
P1 = 2 * 1024 * 1024 * 1024 // 512
BASE_HIGH = 9029
OLD_FILES = ("/BOOT2.SYS", "/KERNEL.SYS", "/MantOS/kernel/current/kernel.sys",
             "/MantOS/kernel/current/set.yml")


def hash_bytes(data):
    return hashlib.sha256(data).hexdigest()


def fat_usage(disk):
    fat = FatImage(disk)
    assert fat.spc == 1
    total = struct.unpack_from("<I", fat.bpb, 32)[0]
    overhead = (fat.data_start - LBA * 512) // 512
    with disk.open("rb") as stream:
        stream.seek(fat.fat_start)
        entries = stream.read(fat.fat_size * 512)
    used = sum(1 for (entry,) in struct.iter_unpack("<I", entries[8:(total - overhead + 2) * 4])
               if entry & 0x0fffffff)
    highest = next(i for i in range(total - overhead + 1, 1, -1)
                   if struct.unpack_from("<I", entries, i * 4)[0] & 0x0fffffff)
    return (overhead + highest - 1) * 512, highest - 1 - used


def unchanged_regions(disk):
    with disk.open("rb") as stream:
        first = stream.read(LBA * 512)
        stream.seek((LBA + P1) * 512)
        return hash_bytes(first), hashlib.file_digest(stream, "sha256").hexdigest()


def read_files(sets, directory, paths):
    results = {}
    for path in paths:
        dest = directory / "readback"
        sets.copy_out(path, dest)
        results[path] = dest.read_bytes()
        dest.unlink()
    return results


def setup(directory, payload, updater, msh):
    # Prepare stage 1 on a small image; transplant its entire pre-partition gap
    # to a sparse 2 GiB p1 fixture, changing only the fixture's partition table.
    small = fixture(directory, "small", [(1, 0x0c, b"boot"), (2, 0x0c, b"sibling")])
    _install_stage1(small, directory)
    disk = directory / "bootstrap.img"
    with small.open("rb") as source, disk.open("wb") as target:
        gap = bytearray(source.read(LBA * 512))
        gap[446] = 0x80
        struct.pack_into("<I", gap, 446 + 12, P1)
        struct.pack_into("<I", gap, 462 + 8, LBA + P1)
        target.write(gap)
        target.seek((LBA + P1) * 512)
        source.seek((LBA + SECTORS) * 512)
        target.write(source.read())
    subprocess.run(["mkfs.fat", "--offset=2048", "-F", "32", "-s", "1", disk, str(P1 // 2)], check=True)
    subprocess.run([tool("mcopy"), "-i", f"{disk}@@{(LBA + P1) * 512}", payload, "::/stage.bin"], check=True)
    sets = DiskSets(disk)
    _install_stage2(directory, sets)
    sets.write("current", updater, "previous")
    sets.mkdir("/bin")
    # An existing shell file is replaced in the bootstrap, as on the real disk.
    placeholder = directory / "oldmsh"
    placeholder.write_bytes(bytes(169408))
    sets.copy_in(placeholder, "/bin/msh")
    span, free = fat_usage(disk)
    overhead = FatImage(disk).data_start - LBA * 512
    missing = (overhead + (BASE_HIGH - 1) * 512 - span) // 512
    assert missing > 0 and free == 0
    placeholder.write_bytes(bytes(missing * 512))
    sets.copy_in(placeholder, "/basepad")
    return disk, sets, placeholder


def run(directory, timeout):
    updater = ROOT / "kernel/x64/kernel64.bin"
    msh = ROOT / "programs/msh/target/x86_64-unknown-none/release/msh"
    # Format-valid, deliberately not executable: this test never publishes b.
    data = bytearray(439872)
    data[:5] = b"\xe9\x0b\0\0\0"
    struct.pack_into("<Q", data, 8, len(data) - 8)
    data[-8:] = b"MNTOSEND"
    payload = directory / "candidate.bin"
    payload.write_bytes(data)
    digest = hash_bytes(data)
    disk, sets, scratch = setup(directory, payload, updater, msh)
    outside = unchanged_regions(disk)
    original = read_files(sets, directory, (*OLD_FILES, "/bin/msh"))
    assert fat_usage(disk) == (37677056, 0) and not sets.exists(STATE_PATH)
    for name in ("a", "b", "boot.prev"):
        assert not sets.exists(f"/MantOS/kernel/{name}")
    sets.write("a", updater, "bootstrap")
    sets.copy_in(msh, "/bin/msh")
    # Force an allocated end-marker after the temporary reservation, then remove
    # the reservation so the next BIOS snapshot includes free staging clusters.
    scratch.write_bytes(bytes(870 * 512))
    sets.copy_in(scratch, "/reserve")
    scratch.write_bytes(b"retain the BIOS prefix\n")
    sets.copy_in(scratch, "/keep")
    selector = dict(sequence=1, active=3, fallback=0, candidate=4)
    sets.write_state(selector)
    delete = [tool("mdel"), "-i", sets.image]
    subprocess.run([*delete, "::/reserve"], check=True)
    assert sets.read_state() == dict(selector, trial=1)
    assert sets.read("a", None)[1] == updater.read_bytes()
    assert read_files(sets, directory, ("/bin/msh",))["/bin/msh"] == msh.read_bytes()
    before_span, before_free = fat_usage(disk)
    print(f"Prepared BIOS prefix: {before_span} bytes with {before_free} free 512-byte clusters", flush=True)
    exercise(directory, {11: disk}, timeout, [
        ("cp /usb/port11_2/stage.bin /stage.bin", b"msh> "),
        (f"kernel usb-stage /usb/port11_1 /stage.bin {len(data)} {digest}", b"USB kernel staged"),
    ], usb_boot=11)
    log = (directory / "usb.serial").read_bytes()
    assert b"boot: current bootstrap" in log and b"boot: kernel set=slot a" in log
    after_span, after_free = fat_usage(disk)
    assert before_span == after_span and before_free > after_free
    assert sets.read("b", None)[1] == data
    records = read_files(sets, directory, (STATE_PATH, "/MantOS/kernel/boot.prev"))
    assert all(value == encode_state(**selector) for value in records.values())
    print(f"PASS: bootstrap span {before_span} bytes; {before_free} free clusters", flush=True)
    print(f"PASS: staged span {after_span} bytes; used {before_free - after_free} clusters "
          f"({(before_free - after_free) * 512} bytes including overhead)", flush=True)
    assert read_files(sets, directory, OLD_FILES) == {p: original[p] for p in OLD_FILES}
    assert unchanged_regions(disk) == outside
    subprocess.run([*delete, f"::{STATE_PATH}"], check=True)
    assert not sets.exists(STATE_PATH)
    scratch.write_bytes(original["/bin/msh"])
    sets.copy_in(scratch, "/bin/msh")
    assert read_files(sets, directory, tuple(original)) == original
    assert unchanged_regions(disk) == outside
    boot(disk, directory, "rollback to selector absent", "current previous", OLD_LOG, timeout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=float, default=150)
    args = parser.parse_args()
    subprocess.run(["make", "bootkernel", "kernel64_image", "msh_image"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="mantos-usb-bootstrap-") as temp:
        run(Path(temp), args.timeout)


if __name__ == "__main__":
    main()
