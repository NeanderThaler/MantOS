#!/usr/bin/env python3
"""Prove that the old BIOS handoff cannot authorize persistent USB staging after reload."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kernel_set import DiskSets
from pc_boot_qemu_test import ROOT
from pc_usb_qemu_test import digest, exercise, fixture


def run(directory, timeout):
    kernel = ROOT / "kernel/x64/kernel64.bin"
    payload = f"{kernel.stat().st_size} {hashlib.sha256(kernel.read_bytes()).hexdigest()}"
    raw = fixture(directory, "blank", [(1, 0x0c, b"bios"), (2, 0x0c, b"sibling")])
    with raw.open("r+b") as stream:
        stream.seek(446)
        stream.write(b"\x80")
    boot = _prepare_x86_disk(raw, kernel, directory)
    sets = DiskSets(boot)
    sets.mkdir("/bin")
    sets.copy_in(ROOT / "programs/msh/target/x86_64-unknown-none/release/msh", "/bin/msh")
    sets.copy_in(kernel, "/reload.bin")
    reload = f"kernel reload /reload.bin {payload.split()[1]}"
    clone = directory / "clone.img"
    shutil.copyfile(boot, clone)
    baseline = digest(boot)
    for label, before, devices, port in (
        ("pristine snapshot, right partition", (), {11: boot}, "port11_1"),
        ("modified snapshot, right partition", (("rm /fixture.txt", b"msh> "),), {11: boot}, "port11_1"),
        ("wrong sibling", (), {11: boot}, "port11_2"),
        ("indistinguishable clone", (), {11: boot, 3: clone}, "port3_1"),
    ):
        commands = [(f"kernel usb-stage /usb/{port} /reload.bin {payload}",
                     b"not a supported BIOS USB boot")]
        if before:
            commands.insert(0, ("cat /fixture.txt", b"Could not read file"))
            commands.insert(1, ("cat /usb/port11_1/fixture.txt", b"bios"))
        exercise(directory, devices, timeout, commands, usb_boot=11,
                 reload_command=reload, before_reload=before)
        if digest(boot) != baseline or digest(clone) != baseline:
            raise RuntimeError(f"{label}: refused update changed a physical image")
        print(f"PASS: {label}: staging refused, full disk images unchanged", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=float, default=70)
    args = parser.parse_args()
    subprocess.run(["make", "bootkernel", "kernel64_image", "msh_image"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="mantos-usb-reload-") as directory:
        run(Path(directory), args.timeout)


if __name__ == "__main__":
    main()
