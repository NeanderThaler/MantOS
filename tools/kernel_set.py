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


STATE_PATH = "/MantOS/kernel/boot.st8"
FOLDERS = ("current", "fallback", "next", "a", "b", "c", "d")
STABLE, STAGED, RUNNING, ROLLED_BACK = 1, 2, 3, 4


def _checksum(data):
    value = 0x21666996
    for byte in data:
        value = ((value ^ byte) * 0x01000193) & 0xFFFFFFFF
    return value


def encode_state(sequence, active, fallback, candidate, trial=STABLE):
    sector = bytearray(512)
    sector[:8] = b"MNTKST1\0"
    sector[8:12] = bytes((trial, active, fallback, candidate))
    sector[16:24] = sequence.to_bytes(8, "little")
    sector[32:36] = _checksum(sector[:32]).to_bytes(4, "little")
    sector[510:] = b"\x55\xaa"
    return bytes(sector)


def decode_state(data):
    if len(data) != 512 or data[:8] != b"MNTKST1\0" or data[510:] != b"\x55\xaa":
        raise KernelSetError("invalid boot state")
    if _checksum(data[:32]) != int.from_bytes(data[32:36], "little"):
        raise KernelSetError("boot state checksum mismatch")
    trial, active, fallback, candidate = data[8:12]
    if trial not in (STABLE, STAGED, RUNNING, ROLLED_BACK) or len({active, fallback, candidate}) != 3:
        raise KernelSetError("invalid boot state slots")
    if max(active, fallback, candidate) >= len(FOLDERS) or active == 2 or fallback == 2 or candidate < 3:
        raise KernelSetError("invalid boot state slot")
    return {
        "sequence": int.from_bytes(data[16:24], "little"),
        "active": active,
        "fallback": fallback,
        "candidate": candidate,
        "trial": trial,
    }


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

    def write_state(self, state):
        with _temporary("mantos-kernel-state-") as temporary:
            path = Path(temporary) / "boot.st8"
            path.write_bytes(encode_state(**state))
            self.copy_in(path, STATE_PATH)

    def read_state(self):
        with _temporary("mantos-kernel-state-") as temporary:
            path = Path(temporary) / "boot.st8"
            self.copy_out(STATE_PATH, path)
            return decode_state(path.read_bytes())

    def stage_next(self, kernel, version):
        if self.exists(STATE_PATH):
            state = self.read_state()
        else:
            state = {
                "sequence": 0, "active": 0, "fallback": 1, "candidate": 3,
                "trial": STABLE,
            }
        if state["trial"] != STABLE:
            raise KernelSetError("another kernel trial is in progress")
        candidate = next((slot for slot in range(3, len(FOLDERS))
                          if slot not in (state["active"], state["fallback"])), None)
        if candidate is None:
            raise KernelSetError("no free kernel slot")
        info = self.write("next", kernel, version)
        for name in ("kernel.sys", "set.yml"):
            with _temporary("mantos-kernel-slot-") as temporary:
                root = Path(temporary)
                self.copy_out(f"/MantOS/kernel/next/{name}", root / name)
                self.mkdir(f"/MantOS/kernel/{FOLDERS[candidate]}")
                self.copy_in(root / name, f"/MantOS/kernel/{FOLDERS[candidate]}/{name}")
        staged = dict(state)
        staged.update(sequence=state["sequence"] + 1, candidate=candidate, trial=STAGED)
        self.write_state(staged)
        return info

    def install(self, kernel, version):
        """Writes a new `current`. The kernel that started last becomes `fallback`."""
        state = None
        if self.exists(STATE_PATH):
            try:
                state = self.read_state()
            except KernelSetError:
                pass
        active = FOLDERS[state["active"]] if state else "current"
        try:
            self.read(active, None)
        except (KernelSetError, OSError, subprocess.SubprocessError):
            active = None
        if active not in (None, "fallback"):
            self.mkdir("/MantOS/kernel/fallback")
            with _temporary("mantos-kernel-fallback-") as temporary:
                for name in ("kernel.sys", "set.yml"):
                    self.copy_out(f"/MantOS/kernel/{active}/{name}", Path(temporary) / name)
                    self.copy_in(Path(temporary) / name, f"/MantOS/kernel/fallback/{name}")
        info = self.write("current", kernel, version)
        if self.exists(STATE_PATH):
            # An update from within MantOS uses other folders.
            sequence = state["sequence"] + 1 if state else 1
            self.write_state({"sequence": sequence, "active": 0, "fallback": 1,
                              "candidate": 3, "trial": STABLE})
        return info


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
            elif args.set == "next":
                info = sets.stage_next(args.kernel, args.version)
            else:
                info = sets.write(args.set, args.kernel, args.version)
            print(f"{args.set}: version={info['version']} size={info['size']} sha256={info['sha256']}")
    except (KernelSetError, OSError, subprocess.SubprocessError) as error:
        print(f"kernel_set: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
