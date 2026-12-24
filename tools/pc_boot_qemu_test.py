#!/usr/bin/env python3
"""Exercise PC kernel-set boot cases on disposable disk copies."""

import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from conformance import _install_stage1, _install_stage2
from kernel_set import DiskSets

ROOT = Path(__file__).resolve().parents[1]
def tool(name):
    cached = Path.home() / ".cache/mantos-qa/root/usr/bin" / name
    return str(cached) if cached.exists() else name


def run(command, **kwargs):
    check = kwargs.pop("check", True)
    return subprocess.run(command, check=check, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, **kwargs)


def mcopy(disk, source, destination):
    run([tool("mcopy"), "-o", "-i", f"{disk}@@{1048576}", str(source), destination])


def remove_kernel_folders(disk):
    for folder in ("current", "fallback"):
        for name in ("kernel.sys", "set.yml"):
            run([tool("mdel"), "-i", f"{disk}@@{1048576}",
                 f"::/MantOS/kernel/{folder}/{name}"], check=False)
        run([tool("mrd"), "-i", f"{disk}@@{1048576}",
             f"::/MantOS/kernel/{folder}"], check=False)
    run([tool("mrd"), "-i", f"{disk}@@{1048576}", "::/MantOS/kernel"], check=False)
    run([tool("mrd"), "-i", f"{disk}@@{1048576}", "::/MantOS"], check=False)


def prepare(base, kernel, directory, scenario):
    disk = directory / f"{scenario}.img"
    shutil.copyfile(base, disk)
    if scenario == "clustered":
        run(["mkfs.fat", "--offset=2048", "-F", "32", "-s", "8", str(disk)])
    _install_stage1(disk, directory)
    sets = DiskSets(disk)
    _install_stage2(directory, sets, prekernel=scenario != "clustered")
    if scenario == "clustered":
        for index in range(16):
            source = directory / f"keep{index}"
            source.write_bytes(bytes([index]))
            mcopy(disk, source, f"::/keep{index}")
        for name, clusters in (("fillA", 3), ("fillB", 3)):
            source = directory / name
            source.write_bytes(bytes(clusters * 8 * 512))
            mcopy(disk, source, f"::/{name}")
        run([tool("mdel"), "-i", f"{disk}@@1048576", "::/fillA"])
        mcopy(disk, ROOT / "kernel.sys", "::/KERNEL.SYS")
        sets.write("current", kernel, "clustered")
        return disk
    if scenario == "missing":
        remove_kernel_folders(disk)
        legacy = directory / "legacy.bin"
        legacy.write_bytes(kernel.read_bytes().ljust(512 * 1024, b"\0"))
        with disk.open("r+b") as output:
            output.seek(512)
            output.write(legacy.read_bytes())
        return disk
    if scenario == "large":
        large = directory / "large.bin"
        large.write_bytes(kernel.read_bytes().ljust(700000, b"\0"))
        sets.write("current", large, "large")
        return disk
    sets.write("fallback", kernel, "fallback")
    sets.write("current", kernel, "current")
    if scenario == "damaged":
        with tempfile.TemporaryDirectory(dir=directory) as temporary:
            changed = Path(temporary) / "kernel.sys"
            sets.copy_out("/MantOS/kernel/current/kernel.sys", changed)
            data = bytearray(changed.read_bytes())
            data[len(data) // 2] ^= 1
            changed.write_bytes(data)
            sets.copy_in(changed, "/MantOS/kernel/current/kernel.sys")
    return disk


def boot(disk, directory, scenario, timeout, artifact_dir=None):
    serial = directory / f"{scenario}.serial"
    process = None
    failed = True
    try:
        process = subprocess.Popen([
            "qemu-system-x86_64", "-machine", "pc,accel=tcg", "-m", "128M",
            "-display", "none", "-monitor", "stdio", "-no-shutdown",
            "-boot", "order=c,menu=off", "-net", "none",
            "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,if=ide",
        ], cwd=ROOT, stdin=subprocess.PIPE)
        expected = {
            "current": b"boot: kernel set=current",
            "damaged": b"boot: kernel set=fallback",
            "missing": b"boot: kernel set=legacy",
            "large": b"boot: kernel set=current",
            "clustered": b"boot: kernel set=current",
        }[scenario]
        deadline = time.monotonic() + timeout
        data = b""
        while time.monotonic() < deadline:
            if serial.exists():
                data = serial.read_bytes()
                if expected in data and b"boot: memory checkpoint" in data:
                    time.sleep(0.5)
                    data = serial.read_bytes()
                    print(f"PASS {scenario}: {data.decode('utf-8', 'replace')}")
                    failed = False
                    return data
            if process.poll() is not None:
                raise RuntimeError(f"QEMU exited before {expected!r}: {data!r}")
            time.sleep(0.1)
        raise TimeoutError(f"{scenario}: missing {expected!r}: {data!r}")
    finally:
        if failed and artifact_dir is not None and process is not None:
            artifact_dir.mkdir(parents=True, exist_ok=True)
            try:
                process.stdin.write(f"screendump {artifact_dir / (scenario + '.ppm')}\n".encode())
                process.stdin.flush()
                time.sleep(1)
                if serial.exists():
                    shutil.copy(serial, artifact_dir / (scenario + ".serial"))
            except (OSError, ValueError):
                pass
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--scenario", choices=("current", "damaged", "missing", "large", "clustered"),
                        action="append")
    parser.add_argument("--timeout", type=float, default=30)
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()
    scenarios = args.scenario or ["current", "damaged", "missing", "large", "clustered"]
    with tempfile.TemporaryDirectory(prefix="pc-boot-qemu-", dir=ROOT / "target") as temporary:
        directory = Path(temporary)
        for scenario in scenarios:
            disk = prepare(args.disk, args.kernel, directory, scenario)
            boot(disk, directory, scenario, args.timeout, args.artifacts)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
