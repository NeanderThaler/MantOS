#!/usr/bin/env python3
"""Run the ping program against QEMU's user-network gateway."""

import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import time

from kernel_set import DiskSets
from conformance import _install_stage1, _install_stage2

import dns_qemu_test as dns


def type_ping_command(process, text):
    # The guest's German layout maps the physical slash key to '-'.
    for index, part in enumerate(text.split("-")):
        if index:
            process.stdin.write(b"sendkey slash 30\n")
            process.stdin.flush()
            time.sleep(0.04)
        if part:
            dns.type_command(process, part)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--disk", required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--program", required=True)
    parser.add_argument("--mcopy", required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--run-dir", default="target/ping-qemu")
    args = parser.parse_args()

    run_dir = Path.cwd() / args.run_dir
    run_dir.mkdir(parents=True, exist_ok=True)
    disk = run_dir / "disk.img"
    shutil.copyfile(args.disk, disk)
    if not Path(args.kernel).stat().st_size:
        raise ValueError("invalid kernel size")
    sets = DiskSets(disk, args.mcopy)
    _install_stage1(disk, run_dir)
    _install_stage2(run_dir, sets)
    sets.install(args.kernel, "ping-test")
    subprocess.run(
        [args.mcopy, "-o", "-i", f"{disk}@@1048576", args.program, "::/bin/ping"],
        check=True,
    )

    serial = run_dir / "serial.log"
    if serial.exists():
        serial.unlink()
    process = subprocess.Popen(
        [
            args.qemu,
            "-display", "none",
            "-monitor", "stdio",
            "-no-shutdown",
            "-serial", f"file:{serial}",
            "-drive", f"file={disk},format=raw,snapshot=on",
            "-netdev", "user,id=net0",
            "-device", "e1000,netdev=net0",
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        dns.wait_serial(
            serial, process, lambda data: b"DHCP: lease acquired" in data or b"DHCP: fallback address" in data,
            "the network address", 90,
        )
        dns.wait_serial(serial, process, lambda data: b"K> " in data, "the boot shell", 30)
        dns.type_command(process, "msh\n")
        dns.wait_serial(serial, process, lambda data: b"msh> " in data, "the shell", 30)
        start = serial.stat().st_size
        type_ping_command(process, "/bin/ping -c 3 10.0.2.2\n")
        output = dns.wait_serial(
            serial, process, lambda data: data[start:].count(b"msh> ") >= 1,
            "the ping summary", 30,
        )[start:]
        print(output.decode("utf-8", "replace"))
        for number in (1, 2, 3):
            if f"Reply from 10.0.2.2: number {number}".encode() not in output:
                raise RuntimeError(f"missing reply number {number}")
        if b"Summary: 3 sent, 3 received, 0% lost" not in output:
            raise RuntimeError("missing successful ping summary")
        print("PING QEMU CASE PASSED")
    finally:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        error = process.stderr.read().decode("utf-8", "replace")
        if error:
            print(error, file=sys.stderr)


if __name__ == "__main__":
    main()
