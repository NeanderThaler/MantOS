#!/usr/bin/env python3
"""Run the kernel self-test on QEMU's BCM2835 (raspi1ap).

The image checks itself; this adds a dead timer and a processor fault. See
check_native_log.py for how QEMU enters the image. Passing is not hardware evidence.
"""

import argparse
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time

from check_native_log import PASSED, RETURN, ROOT, WATCHDOG_SECONDS, Machine, device_tree
from check_probe import read_symbols

TIMER_STAGE = 1
UNDEFINED = struct.pack("<I", 0xE7F000F0)  # udf #0
UNDEFINED_FAULT = 1


def build():
    output = subprocess.run([sys.executable, ROOT / "kernel/arm/rust/build.py", "--selftest"],
                            check=True, stdout=subprocess.PIPE, text=True).stdout
    print(output.splitlines()[-1])
    return Path(re.search(r"^Trial image: (.*?) \(", output, re.M)[1])


def patched(image, directory, address, instruction):
    """A copy that starts one function with other instructions."""
    raw = bytearray(image.read_bytes())
    raw[address - 0x8000:address - 0x8000 + len(instruction)] = instruction
    copy = directory / "patched.bin"
    copy.write_bytes(raw)
    shutil.copy(image.with_suffix(".elf"), copy.with_suffix(".elf"))
    return copy


def check_result(qemu, image, tree, directory, expected, show=False):
    serial = directory / "serial.txt"
    machine = Machine(qemu, image, tree, None, directory, result="SELFTEST_RESULT",
                      serial=f"file:{serial}")
    if expected == PASSED:
        check_duration(machine)
    result, light, reset_at, _ = machine.finish(60)
    if show:
        print(serial.read_text())
    assert result == expected, f"result {result:#x}, expected {expected:#x}"
    if result == PASSED:
        assert light == {(True, True)}, light
        assert "parent wait ok" in serial.read_text(), "no program text on the serial port"
    target = 60 if result == PASSED else 60 + 30 * result
    assert target - 1.5 <= reset_at <= target, f"resets after {reset_at:.1f} s, not {target}"


def check_duration(machine):
    """Programs must finish within one watchdog period, which QEMU does not model."""
    deadline = time.monotonic() + 60
    while not machine.word(machine.result):
        assert time.monotonic() < deadline, "no result: the image is stuck"
        time.sleep(0.05)
    seconds = machine.word(machine.symbol("SELFTEST_PROGRAM_MICROS")) / 1e6
    print(f"programs took {seconds:.1f} s on a processor with 3.9 million instructions per second")
    assert seconds < WATCHDOG_SECONDS, "the watchdog would have reset the board"


def check_fault(qemu, image, tree, directory, address, fault):
    """The fault is recorded, and nothing refreshes the watchdog afterwards."""
    machine = Machine(qemu, image, tree, None, directory, result="SELFTEST_RESULT")
    try:
        deadline = time.monotonic() + 20
        while not (kind := machine.word(fault)):
            assert time.monotonic() < deadline, "no fault recorded"
            time.sleep(0.05)
        assert (kind, machine.word(fault + 4)) == (UNDEFINED_FAULT, address)
        time.sleep(1)
        assert machine.word(machine.result) == machine.word(machine.last_feed) == 0
    finally:
        machine.process.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--show", action="store_true", help="print what the programs wrote")
    parser.add_argument("--dtb", type=Path, help="device tree captured from the board")
    args = parser.parse_args()
    tree = args.dtb.read_bytes() if args.dtb else device_tree()
    image = build()
    symbols = read_symbols(image.with_suffix(".elf"))
    timer, thread = symbols["start_timer"], symbols["thread_main"]
    cases = {
        "threads, protected memory and the PC's programs":
            lambda path: check_result(args.qemu, image, tree, path, PASSED, args.show),
        "a dead timer is reported":
            lambda path: check_result(args.qemu, patched(image, path, timer, RETURN), tree, path,
                                      TIMER_STAGE),
        "a fault is recorded and stops the board":
            lambda path: check_fault(args.qemu, patched(image, path, thread, UNDEFINED), tree, path,
                                     thread, symbols["KERNEL_FAULT"]),
    }
    failures = 0
    for name, check in cases.items():
        with tempfile.TemporaryDirectory(prefix="mantos-selftest-") as directory:
            try:
                check(Path(directory))
                print(f"ok    {name}")
            except Exception as exc:
                failures += 1
                print(f"FAIL  {name}: {type(exc).__name__}: {exc}")
    print(f"{len(cases) - failures}/{len(cases)} emulated scenarios passed; not hardware evidence")
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())