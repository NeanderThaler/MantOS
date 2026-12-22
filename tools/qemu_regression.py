#!/usr/bin/env python3
"""Check in QEMU that MantOS survives a faulting program and a warm reset.

Usage: python3 tools/qemu_regression.py --disk mantoshdd.img --kernel kernel64/kernel64.bin

The disk needs current /bin/parent and /bin/worker programs. It is copied first
and never modified.
"""

import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance import PROMPT, _prepare_x86_disk, _stop_process, _wait_serial

# The default keyboard layout is German, where Shift+7 types a slash.
KEYS = {"/": "shift-7", " ": "spc", "\n": "ret"}


def _monitor(process, command):
    process.stdin.write(command.encode("ascii") + b"\n")
    process.stdin.flush()


def _type(process, text):
    for character in text:
        _monitor(process, f"sendkey {KEYS.get(character, character)} 50")
        time.sleep(0.1)


def run(disk, kernel, qemu, timeout, run_dir):
    prompt = PROMPT.encode()
    serial = run_dir / "serial.log"
    copy = _prepare_x86_disk(disk, kernel, run_dir)
    process = subprocess.Popen(
        [qemu, "-display", "none", "-monitor", "stdio", "-no-shutdown",
         "-serial", f"file:{serial}", "-drive", f"file={copy},format=raw",
         "-netdev", "user,id=net0,restrict=on", "-device", "e1000,netdev=net0"],
        stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)

    def wait(start, needle, description):
        data = _wait_serial(serial, process, time.monotonic() + timeout,
                            lambda data: needle in data[start:], description)
        return data[start:]

    try:
        wait(0, prompt, "the first prompt")
        time.sleep(1)
        start = serial.stat().st_size
        _type(process, "run /bin/parent\n")
        output = wait(start, b"process exited\n" + prompt, "the prompt after /bin/parent")
        if b"parent wait ok" not in output or b"stopped: page fault" not in output:
            raise RuntimeError(f"fault isolation failed:\n{output.decode('utf-8', 'replace')}")
        print("PASS: a faulting process ends without stopping its parent or the kernel")

        start = serial.stat().st_size
        _monitor(process, "system_reset")
        output = wait(start, prompt, "the prompt after a warm reset")
        if output.count(b"boot: memory checkpoint") != 1:
            raise RuntimeError("the kernel restarted more than once after a warm reset")
        print("PASS: the kernel boots again after a warm reset")
        _monitor(process, "quit")
        process.wait(timeout=5)
    finally:
        _stop_process(process)
        process.stdin.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--kernel", required=True, type=Path)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--timeout", type=float, default=60, help="seconds per step")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="mantos-regression-") as directory:
        try:
            run(args.disk, args.kernel, args.qemu, args.timeout, Path(directory))
        except (OSError, RuntimeError, TimeoutError, ValueError, subprocess.TimeoutExpired) as error:
            print(f"FAIL: {error}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
