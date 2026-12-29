"""Run a startup probe or a real compiler on a disposable PC disk snapshot."""

import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import time

from dns_qemu_test import wait_serial
from ping_qemu_test import type_ping_command
from qemu_regression import _stop_process


def check_output(output, program):
    lines = output.decode(errors="replace").splitlines()
    expected = r"rustc \d+\.\d+\.\d+.*" if program == "rustc" else "compiler startup probe ok"
    if not any(re.fullmatch(expected, line) for line in lines) or any(
        line.startswith("Program ended with status ") for line in lines
    ):
        raise RuntimeError(f"{program} --version failed: {output!r}")


def command(process, serial, text):
    start = serial.stat().st_size
    for index, part in enumerate((text + "\n").split("@")):
        if index:
            process.stdin.write(b"sendkey alt_r-q 40\n")
            process.stdin.flush()
            time.sleep(0.08)
        type_ping_command(process, part)
    output = wait_serial(serial, process, lambda data: b"msh> " in data[start:],
                         "return to shell", 180)[start:]
    print(output.decode(errors="replace"), flush=True)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--name", choices=("probe", "rustc"), required=True)
    parser.add_argument("--core", action="store_true", help="compile, link and run the core example")
    parser.add_argument("--alloc", action="store_true", help="compile and run the arena-backed Vec example")
    args = parser.parse_args()
    if (args.core or args.alloc) and args.name != "rustc":
        parser.error("--core and --alloc require --name rustc")
    with tempfile.TemporaryDirectory() as directory:
        serial = Path(directory) / "serial.log"
        process = subprocess.Popen([
            "qemu-system-x86_64", "-m", "512M", "-display", "none", "-monitor", "stdio",
            "-no-shutdown", "-nic", "none", "-serial", f"file:{serial}",
            "-drive", f"file={args.disk},format=raw,snapshot=on",
        ], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        try:
            wait_serial(serial, process, lambda data: b"K> " in data, "boot")
            type_ping_command(process, "msh\n")
            wait_serial(serial, process, lambda data: b"msh> " in data, "shell")
            check_output(command(process, serial, f"/bin/{args.name} --version"), args.name)
            for enabled, response, source, result, status in (
                (args.core, "args", "hello", "answer", 42),
                (args.alloc, "vecargs", "vec", "vector", 73),
            ):
                if not enabled:
                    continue
                for text in (f"/bin/rustc @/{response}", f"/bin/ld /{source}.o /{result}"):
                    output = command(process, serial, text)
                    if b"Program ended with status" in output or b"error:" in output:
                        raise RuntimeError(f"failed: {text}")
                output = command(process, serial, f"/{result}")
                if f"Program ended with status {status}".encode() not in output.splitlines():
                    raise RuntimeError(f"compiled program did not return {status}")
        finally:
            _stop_process(process)


if __name__ == "__main__":
    main()
