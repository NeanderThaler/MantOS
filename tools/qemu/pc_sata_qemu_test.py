#!/usr/bin/env python3
"""Boot from a disposable USB disk with a separate foreign AHCI disk."""

import argparse
import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from make_disk import DEFAULT_SIZE, make_disk
from pc_boot_qemu_test import ROOT, PARTITION, mcopy, tool, type_command, wait_for_serial


CONTENTS = b"foreign SATA fixture, no MantOS files\n"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def foreign_disk(directory):
    disk = directory / "foreign.img"
    mbr = bytearray(512)
    # Use p3 to verify that the requested slot is honored.
    struct.pack_into("<B3xB3xII", mbr, 446 + 2 * 16, 0, 0x0C,
                     PARTITION // 512, (DEFAULT_SIZE - PARTITION) // 512)
    mbr[510:] = b"\x55\xaa"
    with disk.open("wb") as stream:
        stream.write(mbr)
        stream.truncate(DEFAULT_SIZE)
    subprocess.run(["mkfs.fat", "--offset=2048", "-F", "32", "-s", "1", disk], check=True)
    source = directory / "fixture.txt"
    source.write_bytes(CONTENTS)
    mcopy(disk, source, "::/fixture.txt")
    return disk


def exercise(boot, foreign, directory, timeout):
    expected = digest(foreign)
    serial = directory / "sata.serial"
    command = [
        "qemu-system-x86_64", "-machine", "pc,accel=tcg", "-m", "256M",
        "-display", "none", "-monitor", "stdio", "-net", "none", "-usb",
        "-serial", f"file:{serial}",
        "-drive", f"file={boot},if=none,format=raw,id=boot",
        "-device", "usb-storage,drive=boot,bootindex=1",
        "-device", "ich9-ahci,id=sata",
        "-drive", f"file={foreign},if=none,format=raw,id=foreign,cache=directsync",
        "-device", "ide-hd,drive=foreign,bus=sata.0",
    ]
    process = subprocess.Popen(command, cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)

    def shell(text, outcome):
        start = serial.stat().st_size
        type_command(process, text + "\n")
        result = wait_for_serial(serial, process, lambda data: b"msh> " in data[start:],
                                 f"prompt after {text}", timeout)[start:]
        if outcome not in result:
            raise RuntimeError(f"{text}: expected {outcome!r}; got {result!r}")

    try:
        wait_for_serial(serial, process, lambda data: b"K> " in data, "boot", timeout)
        type_command(process, "msh\n")
        wait_for_serial(serial, process, lambda data: b"msh> " in data, "msh", timeout)
        shell("cat /sata/fixture.txt", b"Could not read file")
        shell("cat /fixture.txt", b"Could not read file")
        if digest(foreign) != expected:
            raise RuntimeError("foreign disk changed during boot")
        print("PASS: foreign disk not mounted or changed at boot", flush=True)

        shell("sata mount 0 p1", b"no supported FAT32 volume")
        shell("sata mount 0 p3", b"SATA mounted at /sata (read-only)")
        shell("cat /sata/fixture.txt", CONTENTS.rstrip())
        shell("cp /sata/fixture.txt /sata/denied.txt", b"could not create file")
        shell("sata unmount", b"SATA unmounted")
        if digest(foreign) != expected:
            raise RuntimeError("foreign disk changed during read-only mount")
        print("PASS: exact partition selection, read-only access, and unchanged image", flush=True)

        shell("sata mount 0 --rw", b"SATA mounted at /sata (read-write)")
        shell("sata mount 0", b"/sata is already in use")
        shell("cp /sata/fixture.txt /sata/saved.txt", b"msh> ")
        shell("cat /sata/saved.txt", CONTENTS.rstrip())
        shell("sata unmount", b"SATA unmounted")
        shell("cat /sata/saved.txt", b"Could not read file")
        shell("sata mount 0 p3", b"SATA mounted at /sata (read-only)")
        shell("cat /sata/saved.txt", CONTENTS.rstrip())
        shell("sata unmount", b"SATA unmounted")
    except Exception:
        if serial.is_file():
            print(serial.read_text(errors="replace")[-6000:])
        raise
    finally:
        if process.poll() is None:
            process.stdin.write(b"quit\n")
            process.stdin.flush()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        process.stdin.close()

    contents = subprocess.check_output([tool("mtype"), "-i", f"{foreign}@@{PARTITION}", "::/saved.txt"])
    if contents != CONTENTS:
        raise RuntimeError(f"unexpected bytes on disk: {contents!r}")
    print("PASS: explicit read-write copy survives unmount/remount and QEMU exit")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=float, default=40)
    parser.add_argument("--disk", type=Path, help="copy an already prepared MantOS image")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="mantos-sata-") as temporary:
        directory = Path(temporary)
        boot = directory / "boot.img"
        if args.disk is None:
            make_disk(ROOT, boot, ROOT / "kernel/x64/kernel64.bin", "1", DEFAULT_SIZE)
        else:
            shutil.copyfile(args.disk, boot)
        exercise(boot, foreign_disk(directory), directory, args.timeout)


if __name__ == "__main__":
    main()
