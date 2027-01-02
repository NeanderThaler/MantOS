#!/usr/bin/env python3
"""Create a complete MantOS PC disk without mounting or root access."""

import argparse
import glob
import json
import os
from pathlib import Path, PurePosixPath
import re
import struct
import subprocess
import sys
import tempfile

from conformance import _prepare_x86_disk
from kernel_set import DiskSets, KernelSetError

SECTOR = 512
PARTITION_START = 2048
DEFAULT_SIZE = 64 * 1024 * 1024


def run(command):
    subprocess.run(command, check=True)


def manifest_files(root, manifest):
    for item in manifest["files"]:
        pattern = root / item["source"]
        sources = sorted(Path(name) for name in glob.glob(str(pattern)))
        if not sources:
            raise ValueError(f"no input matches {item['source']}")
        for source in sources:
            name = source.name if item["destination"].endswith(("/wallpapers", "/bin")) else None
            destination = item["destination"] + ("/" + name if name else "")
            yield source, destination


def load_manifest(root):
    manifest = json.loads((root / "tools/pc_disk_manifest.json").read_text(encoding="utf-8"))
    targets = set(re.findall(r"^([A-Za-z0-9_-]+)_image\s*:", (root / "Makefile").read_text(), re.M))
    expected = {name for name in targets if (root / "programs" / name).is_dir()}
    listed = {item["name"] for item in manifest["programs"]}
    missing = sorted(expected - listed)
    if missing:
        raise ValueError("programs missing from pc_disk_manifest.json: " + ", ".join(missing))
    return manifest


def build_inputs(root):
    manifest = load_manifest(root)
    targets = ["bootkernel", "kernel64_image"]
    targets += [item["target"] for item in manifest["programs"]]
    subprocess.run(["make", *targets], cwd=root, check=True)


def wifi_firmware():
    """The files of the module wifi. They are not part of MantOS, so the owner names them."""
    folder = os.environ.get("MANTOS_QCA_FIRMWARE")
    if not folder:
        print("MANTOS_QCA_FIRMWARE is not set: no Wi-Fi firmware is added to the disk")
        return []
    return [(Path(folder) / name, f"/MantOS/firmware/qca9377/{name}")
            for name in ("firmware.bin", "board.bin")]


def disk_inputs(root):
    manifest = load_manifest(root)
    programs = []
    for item in manifest["programs"]:
        matches = list((root / "programs" / item["name"] / "target/x86_64-unknown-none/release").glob("*"))
        matches = [path for path in matches if path.is_file() and path.stat().st_size > 1024
                   and path.suffix not in (".d", ".rlib", ".rmeta")]
        if len(matches) != 1:
            raise ValueError(f"expected one built executable for {item['name']}, found {len(matches)}")
        programs.append((matches[0], "/bin/" + item["output"]))
    inputs = programs + list(manifest_files(root, manifest)) + wifi_firmware()
    for source, _ in inputs:
        if not source.is_file():
            raise ValueError(f"missing input: {source}")
    return inputs


def install_inputs(disk, inputs, preserve_config=False):
    sets = DiskSets(disk)
    folders = {str(folder) for _, name in inputs for folder in PurePosixPath(name).parents}
    for folder in sorted(folders - {"/"}):
        sets.mkdir(folder)
    for source, destination in inputs:
        if preserve_config and destination.startswith("/MantOS/conf/") and sets.exists(destination):
            continue
        sets.copy_in(source, destination)


def update_disk(root, output, kernel, version):
    inputs = disk_inputs(root)
    with tempfile.TemporaryDirectory(prefix="update-disk-", dir=output.parent) as temporary:
        prepared = _prepare_x86_disk(output, kernel, Path(temporary), version, "updated.img")
        install_inputs(prepared, inputs, preserve_config=True)
        os.replace(prepared, output)
    print(f"updated {output} from the disk manifest")


def make_disk(root, output, kernel, version, size, force=False):
    if output.exists() and not force:
        raise ValueError(f"refusing to replace existing image {output}; use --update or --force")
    build_inputs(root)
    if size < (PARTITION_START + 65525) * SECTOR or size % SECTOR:
        raise ValueError("disk must be sector-aligned and large enough for FAT32")
    inputs = disk_inputs(root)
    if not kernel.is_file() or not kernel.stat().st_size:
        raise ValueError(f"missing or empty kernel: {kernel}")

    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="make-disk-", dir=output.parent) as temporary:
        temporary = Path(temporary)
        candidate = temporary / "disk.img"
        with candidate.open("wb") as stream:
            stream.truncate(size)
        mbr = bytearray(SECTOR)
        struct.pack_into("<B3xB3xII", mbr, 446, 0x80, 0x0C,
                         PARTITION_START, size // SECTOR - PARTITION_START)
        mbr[510:] = b"\x55\xaa"
        with candidate.open("r+b") as stream:
            stream.write(mbr)
        run(["mkfs.fat", "--offset=2048", "-F", "32", "-s", "1", "-i", "4D414E53", str(candidate)])
        prepared = _prepare_x86_disk(candidate, kernel, temporary, version, "prepared.img")
        install_inputs(prepared, inputs)
        os.replace(prepared, output)
    print(f"created {output} ({size} bytes, FAT32 at sector {PARTITION_START})")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--output", type=Path, default=Path("target/mantoshdd.img"))
    parser.add_argument("--kernel", type=Path, default=Path("kernel/x64/kernel64.bin"))
    parser.add_argument("--version", default="1")
    parser.add_argument("--size", type=int, default=DEFAULT_SIZE)
    parser.add_argument("--update", action="store_true", help="update an existing image, preserving its configuration")
    parser.add_argument("--force", action="store_true", help="replace an existing image with a new one")
    parser.add_argument("--check-manifest", action="store_true", help="check that every program target is listed")
    args = parser.parse_args()
    if args.update and args.force:
        parser.error("--update and --force are mutually exclusive")
    root = args.root.resolve()
    try:
        if args.check_manifest:
            manifest = load_manifest(root)
            print(f"manifest: {len(manifest['programs'])} programs listed")
        elif args.update:
            build_inputs(root)
            update_disk(root, args.output, args.kernel, args.version)
        else:
            make_disk(root, args.output, args.kernel, args.version, args.size, args.force)
    except (OSError, ValueError, KeyError, KernelSetError, subprocess.CalledProcessError) as error:
        print(f"make_disk: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
