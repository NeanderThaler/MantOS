#!/usr/bin/env python3
"""Verify numbered PC USB volumes using disposable images (no host devices)."""

import argparse
import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kernel_set import DiskSets
from pc_boot_qemu_test import ROOT, tool, type_command, wait_for_serial


SECTORS = 72 * 1024


def fixture(directory, name, entries):
    disk = directory / (name + ".img")
    mbr = bytearray(512)
    mbr[510:] = b"\x55\xaa"
    for index, (slot, kind, contents) in enumerate(entries):
        start = 2048 + index * SECTORS
        struct.pack_into("<B3xB3xII", mbr, 446 + 16 * (slot - 1), 0, kind, start, SECTORS)
        if contents is None:
            continue  # unsupported entry or FAT32 entry with a bad boot sector
        part = directory / "part.img"
        with part.open("wb") as image:
            image.truncate(SECTORS * 512)
        subprocess.run(["mkfs.fat", "-F", "32", "-s", "1", part], check=True)
        if contents:
            source = directory / "fixture.txt"
            source.write_bytes(contents + b"\n")
            subprocess.run([tool("mcopy"), "-i", part, source, "::/fixture.txt"], check=True)
        with disk.open("r+b" if disk.exists() else "w+b") as image, part.open("rb") as volume:
            image.seek(start * 512)
            shutil.copyfileobj(volume, image)
    with disk.open("r+b" if disk.exists() else "w+b") as image:
        image.write(mbr)
        image.truncate((2048 + len(entries) * SECTORS) * 512)
    return disk


def exercise(directory, devices, timeout, commands, *, usb_boot=None, ide_boot=None, read_only=(),
             reload_command=None, before_reload=()):
    serial = directory / "usb.serial"
    serial.unlink(missing_ok=True)
    qemu = [
        "qemu-system-x86_64", "-machine", "pc,accel=tcg", "-m", "256M", "-display", "none",
        "-monitor", "stdio", "-net", "none", "-serial", f"file:{serial}",
        "-device", "qemu-xhci,id=x,p2=15,p3=0",
    ]
    if ide_boot is not None:
        qemu += ["-drive", f"file={ide_boot},if=ide,format=raw,snapshot=on", "-boot", "c"]
    for port, path in devices.items():
        bootindex = ",bootindex=1" if port == usb_boot else ""
        protection = ",readonly=on" if port in read_only else ""
        qemu += ["-drive", f"file={path},if=none,format=raw,id=d{port},cache=writeback{protection}",
                 "-device", f"usb-storage,drive=d{port},bus=x.0,port={port}{bootindex}"]
    process = subprocess.Popen(qemu, cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
    try:
        wait_for_serial(serial, process, lambda data: b"K> " in data, "boot", timeout)
        type_command(process, "msh\n")
        wait_for_serial(serial, process, lambda data: b"msh> " in data, "msh", timeout)
        def check(text, *expected):
            start = serial.stat().st_size
            type_command(process, text + "\n")
            data = wait_for_serial(serial, process, lambda data: b"msh> " in data[start:],
                                   f"prompt after {text}", timeout)[start:]
            # Only match the command's output, not its input echo.
            output = data.split(b"\n", 1)[-1]
            for line in expected:
                if line not in output:
                    raise RuntimeError(f"{text}: expected {line!r}; got {data!r}")
        if reload_command is not None:
            for command in before_reload:
                check(*command)
            start = serial.stat().st_size
            type_command(process, reload_command + "\n")
            wait_for_serial(serial, process, lambda data: (
                b"boot: reloading the kernel" in data[start:]
                and b"boot: kernel set=(started by reload)" in data[start:]
                and b"K> " in data[start:]
            ), "kernel reload and new kernel shell", timeout)
            start = serial.stat().st_size
            type_command(process, "msh\n")
            wait_for_serial(serial, process, lambda data: b"msh> " in data[start:], "reloaded msh", timeout)
        for command in commands:
            check(*command)
    except Exception:
        if serial.exists():
            print(serial.read_text(errors="replace")[-8000:], flush=True)
        raise
    finally:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        process.stdin.close()


def digest(path):
    with path.open("rb") as disk:
        return hashlib.file_digest(disk, "sha256").digest()


def outside_p1(path):
    with path.open("rb") as disk:
        # Include the MBR, legacy boot sectors and all bytes at/after p2.
        before = hashlib.sha256(disk.read(2048 * 512)).digest()
        disk.seek((2048 + SECTORS) * 512)
        return before, hashlib.file_digest(disk, "sha256").digest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=float, default=45)
    args = parser.parse_args()
    subprocess.run(["make", "bootkernel", "kernel64_image", "msh_image"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="mantos-pc-usb-") as temporary:
        directory = Path(temporary)
        raw = fixture(directory, "blank", [(1, 0x0c, b"first from eleven"), (2, 0x0b, b"second from eleven")])
        with raw.open("r+b") as image:
            image.seek(446)
            image.write(b"\x80")
        boot = _prepare_x86_disk(raw, ROOT / "kernel/x64/kernel64.bin", directory)
        sets = DiskSets(boot)
        sets.mkdir("/bin")
        sets.copy_in(ROOT / "programs/msh/target/x86_64-unknown-none/release/msh", "/bin/msh")
        sets.mkdir("/MantOS/conf")
        assert not sets.exists("/MantOS/conf/usb.yml")

        sparse = fixture(directory, "sparse", [(1, 0x0c, None), (3, 0x0c, b"third from three")])
        devices = {3: sparse, 11: boot}
        unchanged = (outside_p1(boot), digest(sparse))
        replace = "cp /usb/port3_3/fixture.txt /usb/port11_1/fixture.txt"
        exercise(directory, devices, args.timeout, [
            ("ls /usb", b"port11_1", b"port11_2", b"port3_3"),
            ("cat /usb/port11_1/fixture.txt", b"first from eleven"),
            ("cat /usb/port3_3/fixture.txt", b"third from three"),
            ("cat /USB/PORT11_2/fixture.txt", b"second from eleven"),
            ("cat /usb/port3_1/fixture.txt", b"Could not read file"),
            ("cat /usb/port3_2/fixture.txt", b"Could not read file"),
            (replace, b"msh> "),
            ("cat /usb/port11_1/fixture.txt", b"third from three"),
            ("cat /usb/port11_2/fixture.txt", b"second from eleven"),
        ], usb_boot=11)
        if (outside_p1(boot), digest(sparse)) != unchanged:
            raise RuntimeError("replacement changed data outside the target partition")

        after = (digest(boot), digest(sparse))
        exercise(directory, devices, args.timeout, [
            ("cat /fixture.txt", b"third from three"),
            ("cat /usb/port11_1/fixture.txt", b"third from three"),
            ("cat /usb/port11_2/fixture.txt", b"second from eleven"),
        ], usb_boot=11)
        if (digest(boot), digest(sparse)) != after:
            raise RuntimeError("read-back changed a USB image")
        print("PASS: without usb.yml, boot-partition replacement survived a fresh VM mount; MBR, sibling and other disk unchanged")

        single = fixture(directory, "single", [(2, 0x0c, b"legacy volume")])
        settings = directory / "usb.yml"
        settings.write_text("driver: on\nwrite: off\n", encoding="ascii")
        sets.copy_in(settings, "/MantOS/conf/usb.yml")
        exercise(directory, {11: single}, args.timeout, [
            ("cat /usb/fixture.txt", b"legacy volume"),
            ("cp /usb/fixture.txt /usb/saved.txt", b"msh> "),
            ("cat /usb/saved.txt", b"legacy volume"),
        ], ide_boot=boot)
        saved = subprocess.check_output([tool("mtype"), "-i", f"{single}@@{2048 * 512}", "::/saved.txt"])
        if saved != b"legacy volume\n":
            raise RuntimeError(f"legacy write did not persist: {saved!r}")
        print("PASS: flat /usb write persisted despite obsolete write: off")

        protected = digest(single)
        exercise(directory, {11: single}, args.timeout, [
            ("cat /usb/fixture.txt", b"legacy volume"),
            ("cp /usb/fixture.txt /usb/denied.txt", b"could not create file"),
            ("cat /usb/denied.txt", b"Could not read file"),
        ], ide_boot=boot, read_only=(11,))
        if digest(single) != protected:
            raise RuntimeError("write-protected USB image changed")
        print("PASS: write-protected USB media returned an error and stayed unchanged")

if __name__ == "__main__":
    main()
