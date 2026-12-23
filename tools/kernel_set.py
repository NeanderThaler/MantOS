#!/usr/bin/env python3
"""Install and verify PC kernel sets in the first FAT32 partition.

The disk is the only file changed by this tool. Tests must pass a copy. mtools
is used for directory and long-name handling; no mount or root access is needed.
"""

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile


class KernelSetError(Exception):
    pass


def _temporary(prefix):
    root = Path(__file__).resolve().parents[1] / "target"
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(prefix=prefix, dir=root)


def _tool(name, explicit=None):
    if explicit:
        return explicit
    found = shutil.which(name)
    if found:
        return found
    cached = Path.home() / ".cache/mantos-qa/root/usr/bin" / name
    if cached.exists():
        return str(cached)
    raise KernelSetError(f"{name} was not found on PATH")


def partition_offset(disk):
    with Path(disk).open("rb") as source:
        mbr = source.read(512)
    if len(mbr) != 512 or mbr[510:] != b"\x55\xaa":
        raise KernelSetError("disk has no valid MBR")
    for index in range(4):
        entry = mbr[446 + index * 16:462 + index * 16]
        if entry[4] in (0x0B, 0x0C):
            start, count = struct.unpack_from("<II", entry, 8)
            if start == 0 or count == 0 or (start + count) * 512 > Path(disk).stat().st_size:
                raise KernelSetError("FAT32 partition lies outside the disk")
            return start * 512
    raise KernelSetError("disk has no FAT32 partition")


def parse_list(data):
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as error:
        raise KernelSetError("set.yml is not UTF-8") from error
    values = {}
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    for raw in lines:
        line = raw.strip(" \t\r")
        if not line or line.startswith("#") or ":" not in line:
            raise KernelSetError("invalid set.yml line")
        key, value = line.split(":", 1)
        key = key.strip()
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
            value = value[1:-1]
        if key in values:
            raise KernelSetError(f"duplicate set.yml key: {key}")
        values[key] = value
    if set(values) != {"version", "kernel", "size", "sha256"}:
        raise KernelSetError("set.yml must contain exactly version, kernel, size and sha256")
    version = values["version"]
    if not version or len(version) > 40 or any(ord(c) < 32 or ord(c) > 126 for c in version):
        raise KernelSetError("version must contain 1..40 printable ASCII characters")
    if values["kernel"] != "kernel.sys":
        raise KernelSetError("kernel must be kernel.sys")
    size = values["size"]
    if not size or any(c < "0" or c > "9" for c in size):
        raise KernelSetError("size must be a positive decimal integer")
    if not 0 < int(size) <= 0xFFFFFFFF:
        raise KernelSetError("size must fit in 32 bits")
    if not re.fullmatch(r"[0-9a-fA-F]{64}", values["sha256"]):
        raise KernelSetError("sha256 must contain 64 hexadecimal digits")
    return {
        "version": version,
        "kernel": values["kernel"],
        "size": int(size),
        "sha256": values["sha256"].lower(),
    }


class DiskSets:
    def __init__(self, disk, mcopy=None, mmd=None):
        self.disk = Path(disk)
        self.offset = partition_offset(self.disk)
        self.image = f"{self.disk}@@{self.offset}"
        self.mcopy = _tool("mcopy", mcopy)
        self.mmd = _tool("mmd", mmd)
        self.mdir = _tool("mdir")

    def _run(self, command, **kwargs):
        return subprocess.run(command, check=False, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, **kwargs)

    def exists(self, path):
        result = self._run([self.mdir, "-i", self.image, f"::{path}"])
        return result.returncode == 0

    def mkdir(self, path):
        if self.exists(path):
            return
        result = self._run([self.mmd, "-i", self.image, f"::{path}"])
        if result.returncode != 0 and not self.exists(path):
            raise KernelSetError(f"cannot create {path}: {result.stderr.decode('utf-8', 'replace')}")

    def copy_in(self, source, path):
        result = self._run([self.mcopy, "-o", "-i", self.image, str(source), f"::{path}"])
        if result.returncode != 0:
            raise KernelSetError(f"cannot write {path}: {result.stderr.decode('utf-8', 'replace')}")

    def copy_out(self, path, destination):
        result = self._run([self.mcopy, "-o", "-i", self.image, f"::{path}", str(destination)])
        if result.returncode != 0:
            raise KernelSetError(f"cannot read {path}: {result.stderr.decode('utf-8', 'replace')}")

    def read(self, folder, directory):
        with _temporary("mantos-kernel-set-") as temporary:
            root = Path(temporary)
            self.copy_out(f"/MantOS/kernel/{folder}/set.yml", root / "set.yml")
            self.copy_out(f"/MantOS/kernel/{folder}/kernel.sys", root / "kernel.sys")
            info = parse_list((root / "set.yml").read_bytes())
            kernel = (root / "kernel.sys").read_bytes()
            if len(kernel) != info["size"]:
                raise KernelSetError(f"{folder}: size does not match set.yml")
            if hashlib.sha256(kernel).hexdigest() != info["sha256"]:
                raise KernelSetError(f"{folder}: checksum does not match set.yml")
            return info, kernel

    def write(self, folder, kernel, version):
        kernel = Path(kernel)
        data = kernel.read_bytes()
        if not data:
            raise KernelSetError("kernel is empty")
        info = {
            "version": version,
            "kernel": "kernel.sys",
            "size": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
        }
        parse_list((f"version: {version}\nkernel: kernel.sys\nsize: {len(data)}\n"
                    f"sha256: {info['sha256']}\n").encode())
        self.mkdir("/MantOS")
        self.mkdir("/MantOS/kernel")
        self.mkdir(f"/MantOS/kernel/{folder}")
        self.copy_in(kernel, f"/MantOS/kernel/{folder}/kernel.sys")
        with _temporary("mantos-kernel-list-") as temporary:
            listing = Path(temporary) / "set.yml"
            listing.write_text(f"version: {version}\nkernel: kernel.sys\nsize: {len(data)}\n"
                               f"sha256: {info['sha256']}\n", encoding="utf-8")
            self.copy_in(listing, f"/MantOS/kernel/{folder}/set.yml")
        return info

    def install(self, kernel, version):
        try:
            _, old_kernel = self.read("current", None)
        except (KernelSetError, OSError, subprocess.SubprocessError):
            old_kernel = None
        if old_kernel is not None:
            self.mkdir("/MantOS/kernel/fallback")
            with _temporary("mantos-kernel-fallback-") as temporary:
                root = Path(temporary)
                self.copy_out("/MantOS/kernel/current/kernel.sys", root / "kernel.sys")
                self.copy_out("/MantOS/kernel/current/set.yml", root / "set.yml")
                self.copy_in(root / "kernel.sys", "/MantOS/kernel/fallback/kernel.sys")
                self.copy_in(root / "set.yml", "/MantOS/kernel/fallback/set.yml")
        return self.write("current", kernel, version)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("install", "write", "check"))
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--kernel", type=Path)
    parser.add_argument("--set", default="current")
    parser.add_argument("--version", default="1")
    parser.add_argument("--mcopy")
    parser.add_argument("--mmd")
    args = parser.parse_args(argv)
    if len(args.version) > 40:
        parser.error("version is longer than 40 characters")
    try:
        sets = DiskSets(args.disk, args.mcopy, args.mmd)
        if args.command == "check":
            info, _ = sets.read(args.set, None)
            print(f"{args.set}: version={info['version']} size={info['size']} sha256={info['sha256']}")
        else:
            if args.kernel is None:
                parser.error("--kernel is required")
            if args.command == "install":
                info = sets.install(args.kernel, args.version)
            else:
                info = sets.write(args.set, args.kernel, args.version)
            print(f"{args.set}: version={info['version']} size={info['size']} sha256={info['sha256']}")
    except (KernelSetError, OSError, subprocess.SubprocessError) as error:
        print(f"kernel_set: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
